//! `GET /api/accounts` — what is left in each of this server's provider
//! accounts.
//!
//! The keys that pay for the web chat, the coder and every TUI in server mode
//! live here, so the balances they buy are read here and published here. A TUI
//! in server mode asks this endpoint instead of asking the providers itself: it
//! holds no key for them, and that is the point of server mode.
//!
//! **These are the provider accounts, not the people's.** `/api/auth/*` is who
//! may sign in; this is the credit behind each provider. They are the server's
//! own, the same for every signed-in reader, and the answer never carries a key.
//!
//! Asked **when someone opens the screen**, once per opening, and never in the
//! background: a balance is a request to somebody else's service. A provider
//! that publishes no balance is [`AccountState::NotPublished`] — «no lo dice» —
//! and is not called at all; one the server holds no key for is not its account
//! to show and is left out.

use axum::{extract::State, response::IntoResponse, Json};
use blazer_common::balance::{self, AccountRow, AccountsAnswer, ProviderAccount};
use serde_json::json;
use std::sync::Arc;

use crate::config::LlmConfig;
use crate::AppState;

/// Which of this server's providers are worth asking: the ones that are on and
/// that a key can pay for.
///
/// `stored` is where a key pasted at runtime lives (`auth`'s store in
/// production, a closure in the tests, so a test never reads the person's real
/// credentials). A provider with no key at all is not an account this server
/// has: showing it would offer a figure nobody can spend.
fn accounts_to_ask(
    providers: impl IntoIterator<Item = (String, LlmConfig)>,
    stored: impl Fn(&str) -> Option<String>,
    fal_admin_key: Option<String>,
) -> Vec<ProviderAccount> {
    let mut accounts: Vec<ProviderAccount> = Vec::new();
    for (id, config) in providers {
        if !config.is_enabled() {
            continue;
        }
        let runtime = stored(&id).filter(|key| !key.trim().is_empty());
        let Some(key) = runtime.or_else(|| config.resolved_api_key()) else {
            continue;
        };
        // The admin key is fal's alone: it reads the balance and pays for
        // nothing, so it is not handed to any other provider.
        let admin_key = (balance::kind_for(&id, &config.base_url) == Some(balance::BalanceKind::Fal))
            .then(|| fal_admin_key.clone())
            .flatten();
        accounts.push(ProviderAccount {
            id,
            base_url: config.base_url,
            key: Some(key),
            admin_key,
        });
    }
    accounts
}

/// Ask every configured provider, all at once: a provider that is slow to
/// answer must not hold up the ones behind it, and each ask carries its own
/// timeout.
async fn ask_all(accounts: Vec<ProviderAccount>) -> Vec<AccountRow> {
    let asks = accounts.into_iter().map(|account| async move {
        let provider = account.id.clone();
        AccountRow {
            provider,
            state: balance::for_provider(&account).await,
        }
    });
    futures::future::join_all(asks).await
}

pub(crate) async fn accounts_handler(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let namespaces = state.config.auth_namespaces();
    let stored = |id: &str| blazer_common::auth::resolve_provider_api_key(&namespaces, id);
    let accounts = accounts_to_ask(
        state.config.normalized_provider_configs(),
        stored,
        balance::fal_admin_key(&namespaces),
    );
    let rows = ask_all(accounts).await;
    Json(json!(AccountsAnswer { accounts: rows }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn config(base_url: &str, key: Option<&str>) -> LlmConfig {
        LlmConfig {
            base_url: base_url.to_string(),
            api_key: key.map(str::to_string),
            ..LlmConfig::default()
        }
    }

    /// A provider that answers one canned body and remembers what it was asked.
    async fn fake_provider(body: &'static str) -> (String, Arc<std::sync::Mutex<Vec<String>>>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorder = Arc::clone(&seen);
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                let recorder = Arc::clone(&recorder);
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 8192];
                    let Ok(read) = socket.read(&mut buf).await else {
                        return;
                    };
                    let head = String::from_utf8_lossy(&buf[..read]).to_string();
                    let path = head
                        .lines()
                        .next()
                        .and_then(|line| line.split_whitespace().nth(1))
                        .unwrap_or("")
                        .to_string();
                    recorder.lock().unwrap().push(path);
                    let _ = socket
                        .write_all(
                            format!(
                                "HTTP/1.1 200 Whatever\r\ncontent-type: application/json\r\n\
                                 content-length: {}\r\nconnection: close\r\n\r\n{body}",
                                body.len()
                            )
                            .as_bytes(),
                        )
                        .await;
                    let _ = socket.shutdown().await;
                });
            }
        });
        (format!("http://{addr}"), seen)
    }

    /// The list is «the providers this server can pay with»: off providers and
    /// providers with no key are not accounts it has, and a key pasted at
    /// runtime is one of its own even when the config file never held it.
    #[test]
    fn only_the_providers_this_server_can_pay_for_are_asked() {
        let mut off = config("https://api.deepseek.com", Some("sk-deepseek"));
        off.enabled = Some(false);
        let accounts = accounts_to_ask(
            vec![
                (
                    "openrouter".to_string(),
                    config("https://openrouter.ai/api/v1", None),
                ),
                (
                    "primalabs".to_string(),
                    config("https://api.primalabs.ai/v1", Some("sk-proxy")),
                ),
                ("deepseek".to_string(), off),
                ("local".to_string(), config("http://127.0.0.1:8080", None)),
            ],
            |id| (id == "openrouter").then(|| "sk-or-runtime".to_string()),
            Some("fal-admin-secret".to_string()),
        );
        let ids: Vec<&str> = accounts.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(ids, vec!["openrouter", "primalabs"]);
        assert!(
            accounts.iter().all(|a| a.admin_key.is_none()),
            "fal's admin key goes to fal and to nobody else"
        );
        let printed = format!("{accounts:?}");
        assert!(!printed.contains("sk-or-runtime"), "{printed}");
    }

    /// fal's balance is only readable with the admin key, and that key is
    /// attached when the provider is fal — not before.
    #[test]
    fn fals_admin_key_is_attached_to_fal_alone() {
        let accounts = accounts_to_ask(
            vec![
                ("fal".to_string(), config("https://api.fal.ai", Some("fal-key"))),
                (
                    "openrouter".to_string(),
                    config("https://openrouter.ai/api/v1", Some("sk-or")),
                ),
            ],
            |_| None,
            Some("fal-admin-secret".to_string()),
        );
        assert_eq!(accounts[0].admin_key.as_deref(), Some("fal-admin-secret"));
        assert!(accounts[1].admin_key.is_none());
    }

    /// The answer is what the providers said, in the shared wire shape, and it
    /// carries no key.
    #[tokio::test]
    async fn the_answer_holds_what_each_provider_says_and_no_key() {
        let (openrouter, _) = fake_provider(
            r#"{"data":{"total_credits":25.0,"total_usage":10.25}}"#,
        )
        .await;
        let (deepseek, seen_deepseek) = fake_provider(
            r#"{"is_available":true,"balance_infos":[{"currency":"USD","total_balance":"8.40"}]}"#,
        )
        .await;
        let accounts = vec![
            ProviderAccount {
                id: "openrouter".to_string(),
                base_url: openrouter,
                key: Some("sk-or-secret".to_string()),
                admin_key: None,
            },
            ProviderAccount {
                id: "deepseek".to_string(),
                base_url: deepseek,
                key: Some("sk-deepseek-secret".to_string()),
                admin_key: None,
            },
            ProviderAccount {
                id: "mistral".to_string(),
                base_url: "https://api.mistral.ai/v1".to_string(),
                key: Some("sk-mistral-secret".to_string()),
                admin_key: None,
            },
        ];
        let rows = ask_all(accounts).await;
        let answer = json!(AccountsAnswer { accounts: rows });
        let printed = answer.to_string();
        assert!(!printed.contains("secret"), "{printed}");
        let rows = answer["accounts"].as_array().unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0]["provider"], "openrouter");
        assert_eq!(rows[0]["state"], "left");
        assert!((rows[0]["remaining_usd"].as_f64().unwrap() - 14.75).abs() < 1e-9);
        assert_eq!(rows[1]["state"], "left");
        assert!((rows[1]["remaining_usd"].as_f64().unwrap() - 8.40).abs() < 1e-9);
        assert_eq!(
            rows[2],
            json!({"provider": "mistral", "state": "not_published"}),
            "a provider that publishes nothing is «no lo dice», and nobody calls it"
        );
        assert!(seen_deepseek.lock().unwrap().contains(&"/user/balance".to_string()));
    }

    /// A provider that answers an error is a reason a person can read, not a
    /// zero they would trust.
    #[tokio::test]
    async fn a_failed_answer_is_a_reason_and_not_a_balance() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut buf = vec![0u8; 8192];
                let _ = socket.read(&mut buf).await;
                let _ = socket
                    .write_all(
                        b"HTTP/1.1 402 Payment Required\r\ncontent-type: application/json\r\n\
                          content-length: 2\r\nconnection: close\r\n\r\n{}",
                    )
                    .await;
                let _ = socket.shutdown().await;
            }
        });
        let rows = ask_all(vec![ProviderAccount {
            id: "deepseek".to_string(),
            base_url: format!("http://{addr}"),
            key: Some("sk-secret".to_string()),
            admin_key: None,
        }])
        .await;
        let answer = json!(AccountsAnswer { accounts: rows });
        let row = &answer["accounts"][0];
        assert_eq!(row["state"], "failed");
        let why = row["why"].as_str().unwrap();
        assert!(why.contains("402"), "{why}");
        assert!(!why.contains("sk-secret"), "{why}");
        // Nothing of the balance shape leaked into a failure.
        let raw: Value = answer.clone();
        assert!(raw["accounts"][0].get("remaining_usd").is_none(), "{raw}");
    }
}
