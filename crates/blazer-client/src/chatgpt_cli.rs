//! `blazer chatgpt …` — the subscription when the login happened elsewhere.
//!
//! On the official path («Sign in with ChatGPT», plan usage) the callback must
//! be `http://127.0.0.1:<port>/auth/callback`, and `127.0.0.1` names the
//! machine that runs the **browser**. A server has no browser, so the sign-in
//! happens on the laptop and the credential travels: that is OpenAI's own
//! «Self-hosted VMs» case, and this is the copy, done over the authenticated
//! channel the TUI already uses instead of `scp` plus a hand-edited `auth.json`.
//!
//! What travels is the tokens and the issued `client_id`. What does not travel
//! is the machine: the server stamps its own `ext_agent_host_id` before storing
//! anything, so the account sees two machines and each renewal speaks for
//! itself. The tokens are renewable there because they carry the id OpenAI
//! issued — a Codex token pushed this way would be refused by the server, and
//! rightly: it cannot be renewed with the official client id.

use anyhow::Result;

use crate::cli::ChatgptCommand;

/// What the server's import endpoint accepts. Mirrors
/// `blazer_server::chatgpt_auth::ImportedCredential`; no host id and no path
/// name, because the server decides both.
#[derive(Debug, serde::Serialize)]
pub struct ImportPayload {
    pub access: String,
    pub refresh: Option<String>,
    pub expires: Option<u64>,
    pub account_id: Option<String>,
    pub client_id: Option<String>,
}

pub async fn run_cli(command: ChatgptCommand) -> Result<i32> {
    match command {
        ChatgptCommand::PushLogin { server, lang } => push_login(server, lang).await,
    }
}

/// The `[connection]` a CLI run has to use, out of `client.toml`.
///
/// The same file the TUI writes, read here instead of through `App` so a
/// headless push does not have to build an interface it will never show.
fn configured_connection() -> (Option<String>, Option<String>) {
    let Ok(path) = crate::tui::config_paths::find_client_config_path().ok_or(()) else {
        return (None, None);
    };
    let Ok(content) = std::fs::read_to_string(path) else {
        return (None, None);
    };
    let parsed: toml::Value = match content.parse() {
        Ok(value) => value,
        Err(_) => return (None, None),
    };
    let connection = parsed.get("connection");
    let server = connection
        .and_then(|table| table.get("server_url"))
        .and_then(toml::Value::as_str)
        .map(str::trim)
        .filter(|url| !url.is_empty())
        .map(str::to_string);
    let namespace = connection
        .and_then(|table| table.get("auth_namespace"))
        .and_then(toml::Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    (server, namespace)
}

/// Why a push cannot happen. An enum and not a sentence: the CLI speaks both
/// languages, and a message written where the check happens is a message in
/// one of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PushRefusal {
    /// The account linked here is the Codex path's.
    CodexPath,
    /// The slot holds something that is not an OAuth token.
    NotAnOAuthToken,
    /// Official, but without the id OpenAI issued: no renewal is possible.
    NoIssuedClientId,
    /// Official, but with nothing to renew from.
    NoRefreshToken,
}

impl PushRefusal {
    fn message(self, lang: crate::connector_check::Lang) -> &'static str {
        use crate::connector_check::Lang;
        match (self, lang) {
            (Self::CodexPath, Lang::Es) => {
                "La cuenta vinculada aquí es de la vía Codex; push-login copia la vía oficial."
            }
            (Self::CodexPath, Lang::En) => {
                "The account linked here is on the Codex path; push-login copies the official one."
            }
            (Self::NotAnOAuthToken, Lang::Es) => "La credencial guardada no es un token OAuth.",
            (Self::NotAnOAuthToken, Lang::En) => "The stored credential is not an OAuth token.",
            (Self::NoIssuedClientId, Lang::Es) => {
                "La credencial no lleva el identificador de cliente que emitió OpenAI, así que el servidor no podría renovarla."
            }
            (Self::NoIssuedClientId, Lang::En) => {
                "The credential carries no client id issued by OpenAI, so the server could not renew it."
            }
            (Self::NoRefreshToken, Lang::Es) => {
                "La credencial no lleva token de renovación: el servidor se quedaría sin sesión en una hora."
            }
            (Self::NoRefreshToken, Lang::En) => {
                "The credential carries no refresh token: the server would be logged out within an hour."
            }
        }
    }
}

/// The official-path credential this machine has, as the payload a server
/// imports. Refuses anything else, and says why.
///
/// Split from the request so the rule is testable without a server: an official
/// credential without the issued `client_id` is a login the other machine could
/// never renew, and pushing it would look like success for an hour.
pub fn payload_from_credential(
    credential: &blazer_common::auth::StoredCredential,
) -> std::result::Result<ImportPayload, PushRefusal> {
    use blazer_common::chatgpt_oauth as oauth;

    if oauth::credential_signin(credential) != oauth::SignInMethod::Official {
        return Err(PushRefusal::CodexPath);
    }
    let tokens = oauth::StoredTokens::from_credential(credential)
        .ok_or(PushRefusal::NotAnOAuthToken)?;
    let issued = tokens
        .client_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty() && *id != oauth::DYNAMIC_CLIENT_ID)
        .ok_or(PushRefusal::NoIssuedClientId)?;
    if tokens
        .refresh_token
        .as_deref()
        .map(str::trim)
        .filter(|token| !token.is_empty())
        .is_none()
    {
        return Err(PushRefusal::NoRefreshToken);
    }
    Ok(ImportPayload {
        access: tokens.access_token,
        refresh: tokens.refresh_token,
        expires: tokens.expires_at.and_then(|at| u64::try_from(at).ok()),
        account_id: tokens.account_id,
        client_id: Some(issued.to_string()),
    })
}

fn say(lang: crate::connector_check::Lang, es: &str, en: &str) {
    match lang {
        crate::connector_check::Lang::Es => println!("{es}"),
        crate::connector_check::Lang::En => println!("{en}"),
    }
}

async fn push_login(server: Option<String>, lang: Option<String>) -> Result<i32> {
    use crate::connector_check::Lang;

    let lang = lang
        .as_deref()
        .and_then(Lang::parse)
        .unwrap_or_else(Lang::from_env);
    let (configured_server, namespace) = configured_connection();
    let server = server
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .or(configured_server);

    let Some(server) = server else {
        match lang {
            Lang::Es => eprintln!(
                "No sé a qué servidor copiarla: pásame una dirección (`blazer chatgpt push-login https://…`) o configura `[connection] server_url` en client.toml."
            ),
            Lang::En => eprintln!(
                "No server to copy it to: pass an address (`blazer chatgpt push-login https://…`) or set `[connection] server_url` in client.toml."
            ),
        }
        return Ok(2);
    };

    let credential = blazer_common::auth::AuthStore::load()
        .ok()
        .and_then(|store| store.get_oauth_token("tui", "chatgpt").cloned());
    let Some(credential) = credential else {
        match lang {
            Lang::Es => eprintln!(
                "No hay ninguna cuenta de ChatGPT vinculada en este portátil. Vincúlala desde la TUI (`/provider`, la fila de la cuenta de ChatGPT) y reinténtalo."
            ),
            Lang::En => eprintln!(
                "No ChatGPT account is linked on this laptop. Link it from the TUI (`/provider`, the ChatGPT account row) and try again."
            ),
        }
        return Ok(1);
    };
    let payload = match payload_from_credential(&credential) {
        Ok(payload) => payload,
        Err(refusal) => {
            eprintln!("{}", refusal.message(lang));
            return Ok(1);
        }
    };

    let Some(token) = crate::server_agent::token(namespace.as_deref()) else {
        match lang {
            Lang::Es => eprintln!(
                "No tengo la clave de este servidor. Entra una vez con `/server login` (o pon BLAZER_API_TOKEN) y vuelve a intentarlo."
            ),
            Lang::En => eprintln!(
                "This server's key is missing. Log in once with `/server login` (or set BLAZER_API_TOKEN) and try again."
            ),
        }
        return Ok(1);
    };

    let base = crate::server_agent::http_base(&server);
    let url = format!("{base}/api/auth/chatgpt/import");
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(30))
        .build()?;
    let response = blazer_common::access::apply_headers(client.post(&url))
        .bearer_auth(token)
        .json(&payload)
        .send()
        .await;

    let response = match response {
        Ok(response) => response,
        Err(error) => {
            match lang {
                Lang::Es => eprintln!("No se pudo hablar con {url}: {error}"),
                Lang::En => eprintln!("Could not reach {url}: {error}"),
            }
            return Ok(1);
        }
    };
    let status = response.status();
    let body: serde_json::Value = response.json().await.unwrap_or(serde_json::Value::Null);
    let state = body
        .get("state")
        .and_then(|value| value.as_str())
        .unwrap_or_default();
    if status.is_success() && state == "linked" {
        say(
            lang,
            &format!("Cuenta copiada a {base}. Ese servidor ya puede gastar tu plan; renovará por su cuenta."),
            &format!("Account copied to {base}. That server can spend your plan now and will renew on its own."),
        );
        return Ok(0);
    }
    let detail = body
        .get("message")
        .and_then(|value| value.as_str())
        .unwrap_or_default();
    match lang {
        Lang::Es => eprintln!("El servidor no aceptó la credencial (HTTP {status}): {detail}"),
        Lang::En => eprintln!("The server refused the credential (HTTP {status}): {detail}"),
    }
    Ok(1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use blazer_common::auth::StoredCredential;
    use blazer_common::chatgpt_oauth::{SignInMethod, StoredTokens};

    fn credential(signin: Option<SignInMethod>, client_id: Option<&str>) -> StoredCredential {
        StoredTokens {
            access_token: "at".into(),
            refresh_token: Some("rt".into()),
            expires_at: Some(9_000_000_000),
            account_id: Some("acct-1".into()),
            signin,
            client_id: client_id.map(str::to_string),
            host_id: None,
        }
        .to_credential()
    }

    #[test]
    fn a_codex_credential_is_not_pushed_to_the_official_endpoint() {
        // The server would store it as official and then fail to renew it at
        // the first hour. Refusing here is the only place the person still has
        // the terminal in front of them.
        assert_eq!(
            payload_from_credential(&credential(None, None)).unwrap_err(),
            PushRefusal::CodexPath
        );
    }

    #[test]
    fn an_official_credential_travels_with_its_issued_client_id() {
        let payload =
            payload_from_credential(&credential(Some(SignInMethod::Official), Some("oaiapp_1")))
                .expect("a renewable official credential");
        assert_eq!(payload.access, "at");
        assert_eq!(payload.refresh.as_deref(), Some("rt"));
        assert_eq!(payload.client_id.as_deref(), Some("oaiapp_1"));
        assert_eq!(payload.account_id.as_deref(), Some("acct-1"));
        // The machine id is the server's business: it must not travel.
        assert!(!serde_json::to_string(&payload).unwrap().contains("host_id"));
    }

    #[test]
    fn an_official_credential_without_the_issued_id_is_refused() {
        for client_id in [None, Some("dynamic_agent_client")] {
            assert_eq!(
                payload_from_credential(&credential(Some(SignInMethod::Official), client_id))
                    .unwrap_err(),
                PushRefusal::NoIssuedClientId
            );
        }
        // And the message exists in both languages, because the CLI speaks both.
        assert!(PushRefusal::NoIssuedClientId
            .message(crate::connector_check::Lang::En)
            .contains("client id"));
    }
}
