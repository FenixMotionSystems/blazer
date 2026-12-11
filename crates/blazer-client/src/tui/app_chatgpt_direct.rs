//! Linking a ChatGPT account from the TUI in **direct** mode.
//!
//! Two paths live here, and which one runs is a decision, not a branch of luck
//! (lote 86):
//!
//! * **`official`** — «Sign in with ChatGPT» with plan usage, dynamic
//!   registration and a loopback listener on any free port. It is the path
//!   OpenAI's own guide describes for open-source projects, and the one a fresh
//!   installation starts on (lot 197, decision 9).
//! * **`codex`** — the flow Blazer has used until now: Codex's client id and its
//!   fixed `localhost:1455` callback. It stays behind
//!   `[chatgpt] signin = "codex"` for the machines that already hold a Codex
//!   credential, and because a path that cannot be selected is a path that
//!   cannot be fixed when the other one breaks.
//!
//! In direct mode the TUI and the browser are the same machine, so a loopback
//! redirect works on both paths — and it is the better flow: nothing to read off
//! a screen and retype. Server mode has no browser, which is why it does not use
//! either (see `chatgpt_auth.rs`).
//!
//! The credential is stored in the `tui` namespace, not `server`. They are
//! different accounts on different machines and must not overwrite each other.
//! Within a namespace, a credential of one path is never handed to the other:
//! the two cannot renew each other's tokens.

use super::*;
use blazer_common::chatgpt_oauth::{self as oauth, SignInMethod};

/// Where a locally-linked account lives. Deliberately not `server`.
const NAMESPACE: &str = "tui";
const PROVIDER_ID: &str = "chatgpt";

/// How long to wait at the callback before giving up.
///
/// Long enough to find a password and a second factor; short enough that a
/// forgotten tab does not leave a socket bound to 1455 all afternoon, which
/// would make the next attempt fail for a reason nobody would guess.
const CALLBACK_TIMEOUT_SECS: u64 = 300;

/// A one-shot loopback listener for the redirect.
///
/// Bound to `127.0.0.1` and never `0.0.0.0`: this port receives an
/// authorization code, and binding it to every interface would offer that to
/// the network.
async fn wait_for_callback(
    listener: tokio::net::TcpListener,
    lang: &unic_langid::LanguageIdentifier,
) -> Result<String, String> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let accept = listener.accept();
    let (mut socket, _) = tokio::time::timeout(
        std::time::Duration::from_secs(CALLBACK_TIMEOUT_SECS),
        accept,
    )
    .await
    .map_err(|_| i18n::t_simple(lang, "chatgpt-direct-callback-timeout").to_string())?
    .map_err(|error| error.to_string())?;

    let mut buf = vec![0u8; 8192];
    let read = socket
        .read(&mut buf)
        .await
        .map_err(|error| error.to_string())?;
    let request = String::from_utf8_lossy(&buf[..read]).to_string();

    let query = query_from_request_line(&request).map(str::to_string);

    // Answer before returning, so the person is not left staring at a browser
    // error while the terminal quietly succeeded.
    let body = format!(
        "<html><body style=\"font-family:system-ui;padding:40px\">\
                <h2>{}</h2><p>{}</p>\
                </body></html>",
        i18n::t_simple(lang, "chatgpt-direct-callback-title"),
        i18n::t_simple(lang, "chatgpt-direct-callback-body"),
    );
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        body.len(),
        body
    );
    let _ = socket.write_all(response.as_bytes()).await;
    let _ = socket.shutdown().await;

    query.ok_or_else(|| i18n::t_simple(lang, "chatgpt-direct-callback-no-code").to_string())
}

/// The query string out of an HTTP request line.
///
/// `GET /auth/callback?code=…&state=… HTTP/1.1` → `code=…&state=…`.
/// Anything else — a path with no query, a health probe, a browser asking for
/// a favicon — yields nothing rather than an empty string, so the caller can
/// tell "no code arrived" from "a code arrived and was empty".
fn query_from_request_line(request: &str) -> Option<&str> {
    request
        .lines()
        .next()?
        .split_whitespace()
        .nth(1)?
        .split_once('?')
        .map(|(_, query)| query)
        .filter(|query| !query.is_empty())
}

impl App {
    /// The sign-in path this machine uses.
    ///
    /// `[chatgpt] signin` wins when it is there; otherwise the stored
    /// credential decides, and only when nothing is stored does the built-in
    /// default apply (today `official`: `chatgpt_oauth::DEFAULT_SIGN_IN`). That
    /// order is the whole contract: nobody's working session changes on update,
    /// and nobody has to edit a file to keep it working.
    pub(super) fn chatgpt_sign_in() -> SignInMethod {
        let configured = find_client_config_path()
            .and_then(|path| std::fs::read_to_string(path).ok())
            .and_then(|content| toml::from_str::<BlazerClientToml>(&content).ok())
            .and_then(|config| Self::chatgpt_sign_in_in(&config));
        let (codex, official) = Self::stored_chatgpt_paths();
        oauth::resolve_sign_in(configured, codex, official)
    }

    /// `[chatgpt] signin` out of an already-parsed config. Pure, so the rule is
    /// testable without a file on disk.
    pub(super) fn chatgpt_sign_in_in(config: &BlazerClientToml) -> Option<SignInMethod> {
        config
            .chatgpt
            .as_ref()?
            .signin
            .as_deref()
            .and_then(SignInMethod::parse)
    }

    /// Which paths have a credential stored, as `(codex, official)` — the
    /// question `resolve_sign_in` answers. One slot holds one credential, so at
    /// most one is true; the pair exists because the rule is about which
    /// credential can renew, not about counting.
    fn stored_chatgpt_paths() -> (bool, bool) {
        oauth::stored_paths(NAMESPACE)
    }

    fn stored_chatgpt_credential_any() -> Option<blazer_common::auth::StoredCredential> {
        blazer_common::auth::AuthStore::load()
            .ok()
            .and_then(|store| store.get_oauth_token(NAMESPACE, PROVIDER_ID).cloned())
    }

    /// The stored tokens, but only when they belong to `method`.
    ///
    /// Every reader goes through here: handing a Codex token to the official
    /// path (or the other way round) is a request that works until the first
    /// renewal, which the other path's client id cannot do.
    pub(super) fn stored_chatgpt_credential(method: SignInMethod) -> Option<oauth::StoredTokens> {
        let credential = Self::stored_chatgpt_credential_any()?;
        if oauth::credential_signin(&credential) != method {
            return None;
        }
        oauth::StoredTokens::from_credential(&credential)
    }

    /// Whether this machine holds a linked ChatGPT account **on the path it is
    /// using**.
    ///
    /// Reads the store rather than caching in `App`: linking happens in a
    /// blocking call inside the same frame that asks, so a cached flag would be
    /// stale exactly when it is consulted. `false` on a store that will not
    /// open — an unreadable store cannot authenticate anything, so offering to
    /// link is the useful answer.
    pub(super) fn chatgpt_account_linked() -> bool {
        Self::stored_chatgpt_credential(Self::chatgpt_sign_in()).is_some()
    }

    /// Whether this machine's ChatGPT account is linked **and its bearer is
    /// dead**: a token that is past its expiry, or close enough that it should
    /// have been renewed and was not.
    ///
    /// This is the state a request goes out in when the renewal did not come
    /// back (`apply_chatgpt_subscription_for` sends the stored token when it
    /// cannot renew), so it is the state in which the provider's 401 means «la
    /// sesión ha caducado» and not «falta la clave». Read from the store, not
    /// cached, for the same reason as `chatgpt_account_linked`.
    pub(super) fn chatgpt_session_expired() -> bool {
        let now = chrono::Utc::now().timestamp();
        Self::stored_chatgpt_credential(Self::chatgpt_sign_in())
            .is_some_and(|stored| stored.needs_refresh(now))
    }

    /// The ChatGPT link in direct mode: pick the path, then browser, loopback,
    /// done. It is reached from `/provider`, by picking the ChatGPT entry.
    pub(super) fn link_chatgpt_direct(&mut self) -> String {
        match Self::chatgpt_sign_in() {
            SignInMethod::Official => self.link_chatgpt_official(),
            SignInMethod::Codex => self.link_chatgpt_codex(),
        }
    }

    /// The Codex path, unchanged: its client id, its fixed 1455 callback.
    fn link_chatgpt_codex(&mut self) -> String {
        // The flow runs in a blocking block that must not capture `self`, so
        // the language is taken out first.
        let lang = self.lang.clone();
        let pkce = oauth::generate_pkce();
        // The state is CSRF protection, not decoration: without checking it,
        // any page the browser visits could hand us a code for someone else's
        // account and we would store it as this user's.
        let expected_state = oauth::generate_pkce().code_challenge;
        let url = oauth::build_authorize_url(oauth::DEFAULT_ISSUER, &pkce, &expected_state);
        // Keep a manual escape hatch even when the desktop opener is missing.
        // The callback URL is single-use, so copying this before attempting to
        // open it is more useful than reporting it after the listener is gone.
        let url_copied = try_copy_to_clipboard(&url);

        tokio::task::block_in_place(|| {
            tokio::runtime::Handle::current().block_on(async move {
                // Bind BEFORE opening the browser. The other order races: a fast
                // redirect can arrive at a port nobody is listening on yet, and
                // the user sees a connection error for a login that worked.
                let listener = match tokio::net::TcpListener::bind((
                    std::net::Ipv4Addr::LOCALHOST,
                    oauth::CALLBACK_PORT,
                ))
                .await
                {
                    Ok(listener) => listener,
                    Err(error) => {
                        return i18n::t(
                            &lang,
                            "chatgpt-direct-bind-failed",
                            &[
                                ("port", &oauth::CALLBACK_PORT),
                                ("error", &error.to_string()),
                            ],
                        )
                        .to_string()
                    }
                };

                if !open_external(&url) {
                    return if url_copied {
                        i18n::t(
                            &lang,
                            "chatgpt-direct-open-failed-copied",
                            &[("port", &oauth::CALLBACK_PORT)],
                        )
                        .to_string()
                    } else {
                        format!(
                            "{}\n{url}",
                            i18n::t_simple(&lang, "chatgpt-direct-open-failed")
                        )
                    };
                }

                let query = match wait_for_callback(listener, &lang).await {
                    Ok(query) => query,
                    Err(error) => {
                        return i18n::t(&lang, "chatgpt-direct-cancelled", &[("error", &error)])
                            .to_string()
                    }
                };

                let (code, state) = match oauth::parse_callback_query(&query) {
                    Ok(pair) => pair,
                    Err(error) => {
                        return i18n::t(
                            &lang,
                            "chatgpt-direct-callback-invalid",
                            &[("error", &error.to_string())],
                        )
                        .to_string()
                    }
                };
                if state != expected_state {
                    return i18n::t_simple(&lang, "chatgpt-direct-state-mismatch").to_string();
                }

                let client = reqwest::Client::new();
                let form = oauth::exchange_code_form(&code, &pkce);
                let response = match client
                    .post(oauth::token_endpoint(oauth::DEFAULT_ISSUER))
                    .form(&form)
                    .send()
                    .await
                {
                    Ok(response) => response,
                    Err(error) => {
                        return i18n::t(
                            &lang,
                            "chatgpt-direct-exchange-failed",
                            &[("error", &error.to_string())],
                        )
                        .to_string()
                    }
                };
                if !response.status().is_success() {
                    let status = response.status().as_u16();
                    let body = response.text().await.unwrap_or_default();
                    return i18n::t(
                        &lang,
                        "chatgpt-direct-rejected",
                        &[("status", &status), ("body", &body)],
                    )
                    .to_string();
                }
                let tokens = match response.json::<oauth::TokenResponse>().await {
                    Ok(parsed) => {
                        oauth::StoredTokens::from_response(parsed, chrono::Utc::now().timestamp())
                    }
                    Err(error) => {
                        return i18n::t(
                            &lang,
                            "chatgpt-direct-token-unreadable",
                            &[("error", &error.to_string())],
                        )
                        .to_string()
                    }
                };

                let mut store = match blazer_common::auth::AuthStore::load() {
                    Ok(store) => store,
                    Err(error) => {
                        return i18n::t(
                            &lang,
                            "chatgpt-direct-store-open-failed",
                            &[("error", &error.to_string())],
                        )
                        .to_string()
                    }
                };
                store.set_oauth_token(NAMESPACE, PROVIDER_ID, tokens.to_credential());
                match store.save() {
                    Ok(_) => i18n::t_simple(&lang, "chatgpt-direct-linked").to_string(),
                    Err(error) => {
                        i18n::t(
                            &lang,
                            "chatgpt-direct-save-failed",
                            &[("error", &error.to_string())],
                        )
                        .to_string()
                    }
                }
            })
        })
    }

    /// The official path: dynamic registration, a free port, and the client id
    /// the issuer hands back stamped on the credential.
    ///
    /// The first login presents [`oauth::DYNAMIC_CLIENT_ID`] and OpenAI
    /// registers the app during the flow; every later login and every renewal
    /// names the id it issued. The id arrives in the callback, which is why it
    /// is read from there and not from anything we sent.
    fn link_chatgpt_official(&mut self) -> String {
        let lang = self.lang.clone();
        let host_id = oauth::agent_host_id();
        let pkce = oauth::generate_pkce();
        // `state` is CSRF protection; `nonce` is what makes an intercepted
        // `id_token` useless. Different values for different jobs.
        let expected_state = oauth::generate_pkce().code_challenge;
        let nonce = oauth::generate_pkce().code_verifier;
        // A re-login of an already registered client uses the issued id. Only a
        // first login, or one after the store was emptied, registers again.
        let initial_client_id = Self::stored_chatgpt_credential(SignInMethod::Official)
            .and_then(|tokens| tokens.client_id)
            .map(|id| id.trim().to_string())
            .filter(|id| !id.is_empty() && id != oauth::DYNAMIC_CLIENT_ID)
            .unwrap_or_else(|| oauth::DYNAMIC_CLIENT_ID.to_string());

        tokio::task::block_in_place(|| {
            tokio::runtime::Handle::current().block_on(async move {
                // Port 0: the OS hands out a free one. On this path the port is
                // the only part of the redirect allowed to vary, so binding it
                // here is also what builds the redirect URI.
                let listener = match tokio::net::TcpListener::bind((
                    std::net::Ipv4Addr::LOCALHOST,
                    0,
                ))
                .await
                {
                    Ok(listener) => listener,
                    Err(error) => {
                        return i18n::t(
                            &lang,
                            "chatgpt-official-bind-failed",
                            &[("error", &error.to_string())],
                        )
                        .to_string()
                    }
                };
                let port = match listener.local_addr() {
                    Ok(addr) => addr.port(),
                    Err(error) => {
                        return i18n::t(
                            &lang,
                            "chatgpt-official-bind-failed",
                            &[("error", &error.to_string())],
                        )
                        .to_string()
                    }
                };
                let redirect = oauth::official_redirect_uri(port);
                let url = oauth::official_authorize_url(
                    oauth::DEFAULT_ISSUER,
                    &initial_client_id,
                    &redirect,
                    &pkce,
                    &expected_state,
                    &nonce,
                    &host_id,
                );
                // Same escape hatch as the Codex path: the callback is
                // single-use, so the URL is copied before opening it.
                let url_copied = try_copy_to_clipboard(&url);

                if !open_external(&url) {
                    return if url_copied {
                        i18n::t(
                            &lang,
                            "chatgpt-direct-open-failed-copied",
                            &[("port", &port)],
                        )
                        .to_string()
                    } else {
                        format!(
                            "{}\n{url}",
                            i18n::t_simple(&lang, "chatgpt-direct-open-failed")
                        )
                    };
                }

                let query = match wait_for_callback(listener, &lang).await {
                    Ok(query) => query,
                    Err(error) => {
                        return i18n::t(&lang, "chatgpt-direct-cancelled", &[("error", &error)])
                            .to_string()
                    }
                };

                let callback = match oauth::parse_official_callback(&query) {
                    Ok(callback) => callback,
                    Err(error) => {
                        return i18n::t(
                            &lang,
                            "chatgpt-direct-callback-invalid",
                            &[("error", &error.to_string())],
                        )
                        .to_string()
                    }
                };
                if callback.state != expected_state {
                    return i18n::t_simple(&lang, "chatgpt-direct-state-mismatch").to_string();
                }

                // What OpenAI issued beats what we sent: on a first login they
                // differ, and the issued one is the only one that can renew.
                let client_id = callback
                    .client_id
                    .clone()
                    .filter(|id| !id.trim().is_empty())
                    .unwrap_or(initial_client_id);

                let http = reqwest::Client::new();
                let tokens = match oauth::official_exchange_code(
                    &http,
                    oauth::DEFAULT_ISSUER,
                    &callback.code,
                    &redirect,
                    &client_id,
                    &pkce,
                    &host_id,
                    chrono::Utc::now().timestamp(),
                )
                .await
                {
                    Ok(tokens) => tokens,
                    Err(error) => {
                        return i18n::t(
                            &lang,
                            "chatgpt-direct-exchange-failed",
                            &[("error", &error.to_string())],
                        )
                        .to_string()
                    }
                };

                let mut store = match blazer_common::auth::AuthStore::load() {
                    Ok(store) => store,
                    Err(error) => {
                        return i18n::t(
                            &lang,
                            "chatgpt-direct-store-open-failed",
                            &[("error", &error.to_string())],
                        )
                        .to_string()
                    }
                };
                store.set_oauth_token(NAMESPACE, PROVIDER_ID, tokens.to_credential());
                match store.save() {
                    Ok(_) => i18n::t_simple(&lang, "chatgpt-official-linked").to_string(),
                    Err(error) => i18n::t(
                        &lang,
                        "chatgpt-direct-save-failed",
                        &[("error", &error.to_string())],
                    )
                    .to_string(),
                }
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_query_comes_out_of_the_request_line() {
        let request =
            "GET /auth/callback?code=abc&state=xyz HTTP/1.1\r\nHost: localhost:1455\r\n\r\n";
        assert_eq!(query_from_request_line(request), Some("code=abc&state=xyz"));
    }

    #[test]
    fn a_request_without_a_query_is_not_a_callback() {
        // Browsers ask for /favicon.ico on their own. Treating that as an empty
        // code would report a failed login for a request that was never one.
        assert_eq!(
            query_from_request_line("GET /favicon.ico HTTP/1.1\r\n"),
            None
        );
        assert_eq!(
            query_from_request_line("GET /auth/callback? HTTP/1.1\r\n"),
            None
        );
        assert_eq!(query_from_request_line(""), None);
        assert_eq!(query_from_request_line("garbage"), None);
    }

    #[test]
    fn the_config_table_chooses_the_path() {
        let official: BlazerClientToml =
            toml::from_str("[chatgpt]\nsignin = \"official\"\n").unwrap();
        assert_eq!(
            App::chatgpt_sign_in_in(&official),
            Some(SignInMethod::Official)
        );
        let codex: BlazerClientToml =
            toml::from_str("[chatgpt]\nsignin = \"codex\"\n").unwrap();
        assert_eq!(App::chatgpt_sign_in_in(&codex), Some(SignInMethod::Codex));
    }

    #[test]
    fn a_missing_table_lets_the_credential_decide() {
        // Absent is not a third value: it is "ask the store". That is what
        // keeps an existing Codex session on the path it can renew without
        // anybody editing a file (lote 86).
        assert_eq!(
            App::chatgpt_sign_in_in(&BlazerClientToml::default()),
            None
        );
        // A typo is treated the same way rather than guessing.
        let typo: BlazerClientToml = toml::from_str("[chatgpt]\nsignin = \"oficial\"\n").unwrap();
        assert_eq!(App::chatgpt_sign_in_in(&typo), None);
    }

    #[test]
    fn the_credential_does_not_land_in_the_servers_slot() {
        // A locally linked account and the server's are different accounts on
        // different machines; sharing a namespace would let one overwrite the
        // other silently.
        assert_ne!(NAMESPACE, "server");
    }
}
