//! What is left in an account, asked through the one routine every surface
//! shares.
//!
//! `blazer_common::balance::for_provider` takes a provider as configured
//! (its id, its address and the keys to ask with) and answers one
//! [`AccountState`]: what is left, that the provider does not say, that there
//! is no key to ask with, or why it could not be asked. The TUI asks its own
//! providers with it in direct mode, the server asks its own and publishes the
//! answer, and the TUI in server mode reads that answer. So the rules that
//! matter live here, once, with a fake provider in front:
//!
//! * a provider with no balance endpoint is never called at all;
//! * nothing is called without a key, and no key ever comes back in an answer,
//!   an error or a `Debug`.

use blazer_common::balance::{self, AccountState, ProviderAccount};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// A provider that answers a canned body per path and remembers what it was
/// asked.
struct FakeProvider {
    base: String,
    seen: Arc<Mutex<Vec<String>>>,
}

impl FakeProvider {
    async fn start(routes: Vec<(&'static str, u16, &'static str)>) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let recorder = Arc::clone(&seen);
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                let recorder = Arc::clone(&recorder);
                let routes = routes.clone();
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
                    recorder.lock().unwrap().push(path.clone());
                    let (status, body) = routes
                        .iter()
                        .find(|(prefix, _, _)| path.starts_with(prefix))
                        .map(|(_, status, body)| (*status, *body))
                        .unwrap_or((404, r#"{"error":"no such path"}"#));
                    let _ = socket
                        .write_all(
                            format!(
                                "HTTP/1.1 {status} Whatever\r\ncontent-type: application/json\r\n\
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
        Self {
            base: format!("http://{addr}"),
            seen,
        }
    }

    fn seen(&self) -> Vec<String> {
        self.seen.lock().unwrap().clone()
    }
}

fn provider(id: &str, base_url: &str, key: Option<&str>) -> ProviderAccount {
    ProviderAccount {
        id: id.to_string(),
        base_url: base_url.to_string(),
        key: key.map(str::to_string),
        admin_key: None,
    }
}

/// The whole point of the common routine: OpenRouter's credits answer becomes
/// what is left, and the key's own cap travels in the note when it has one.
#[tokio::test]
async fn an_openrouter_provider_says_what_is_left_and_the_keys_cap() {
    let fake = FakeProvider::start(vec![
        (
            "/api/v1/credits",
            200,
            r#"{"data":{"total_credits":25.0,"total_usage":10.25}}"#,
        ),
        (
            "/api/v1/key",
            200,
            r#"{"data":{"label":"mía","limit":10.0,"usage":2.5,"limit_remaining":7.5}}"#,
        ),
    ])
    .await;
    let state = balance::for_provider(&provider("openrouter", &fake.base, Some("sk-or-secret"))).await;
    match state {
        AccountState::Left { balance } => {
            assert_eq!(balance.remaining_usd, Some(14.75));
            assert_eq!(balance.used_usd, Some(10.25));
            assert!(balance.note.contains("7.50"), "{}", balance.note);
        }
        other => panic!("expected what is left, got {other:?}"),
    }
    let seen = fake.seen();
    assert!(
        seen.iter().any(|path| path == "/api/v1/credits"),
        "{seen:?}"
    );
}

/// A key with no cap of its own (`limit: null`, which is what a plain
/// pay-as-you-go key answers) adds nothing to the note: an invented cap would
/// read as money that is not there.
#[tokio::test]
async fn a_key_without_a_cap_of_its_own_adds_nothing() {
    let fake = FakeProvider::start(vec![
        (
            "/api/v1/credits",
            200,
            r#"{"data":{"total_credits":5.0,"total_usage":1.0}}"#,
        ),
        (
            "/api/v1/key",
            200,
            r#"{"data":{"label":"mía","limit":null,"usage":9.9,"limit_remaining":null}}"#,
        ),
    ])
    .await;
    let AccountState::Left { balance } =
        balance::for_provider(&provider("openrouter", &fake.base, Some("k"))).await
    else {
        panic!("expected what is left");
    };
    assert_eq!(balance.remaining_usd, Some(4.0));
    assert!(!balance.note.contains("cap"), "{}", balance.note);
}

/// The decision, in one test: a provider Blazer knows that publishes no balance
/// says «no lo dice», and is never called to find out. Mistral publishes none
/// (checked against its API reference, 2026-12-11).
#[tokio::test]
async fn a_provider_that_publishes_no_balance_is_not_called_at_all() {
    let fake = FakeProvider::start(vec![]).await;
    assert_eq!(
        balance::for_provider(&provider("mistral", &fake.base, Some("k"))).await,
        AccountState::NotPublished
    );
    assert!(
        fake.seen().is_empty(),
        "nothing may go out: {:?}",
        fake.seen()
    );
}

/// An endpoint with no key is a provider nobody can ask, and that is a
/// different fact from «no lo dice».
#[tokio::test]
async fn asking_without_a_key_says_so_and_calls_nobody() {
    let fake = FakeProvider::start(vec![]).await;
    assert_eq!(
        balance::for_provider(&provider("openrouter", &fake.base, None)).await,
        AccountState::NoKey
    );
    assert!(fake.seen().is_empty());
}

/// fal's balance is only readable with its admin key, which is not the key that
/// generates images; without it the routine says which key is missing instead
/// of sending the wrong one.
#[tokio::test]
async fn fals_balance_needs_its_admin_key() {
    let fake = FakeProvider::start(vec![(
        "/v1/account/billing",
        200,
        r#"{"credits":{"current_balance":9.98,"currency":"USD"}}"#,
    )])
    .await;
    let ordinary = provider("fal", &fake.base, Some("fal-ordinary"));
    assert_eq!(
        balance::for_provider(&ordinary).await,
        AccountState::NeedsAdminKey
    );
    assert!(fake.seen().is_empty(), "the ordinary key is not sent");

    let mut admin = ordinary;
    admin.admin_key = Some("fal-admin-secret".to_string());
    let AccountState::Left { balance } = balance::for_provider(&admin).await else {
        panic!("expected what is left");
    };
    assert_eq!(balance.remaining_usd, Some(9.98));
    assert_eq!(fake.seen(), vec!["/v1/account/billing?expand=credits"]);
}

/// A provider that answers an error is a reason, not a zero — and the reason
/// never repeats the key it was asked with.
#[tokio::test]
async fn a_failed_ask_becomes_a_reason_without_the_key() {
    let fake = FakeProvider::start(vec![("/api/v1/credits", 500, r#"{"error":"boom"}"#)]).await;
    let state = balance::for_provider(&provider("openrouter", &fake.base, Some("sk-or-secret"))).await;
    let AccountState::Failed { why } = state else {
        panic!("expected a reason, got {state:?}");
    };
    assert!(why.contains("500"), "{why}");
    assert!(!why.contains("sk-or-secret"), "{why}");
}

/// A LiteLLM proxy is asked at its own address, without the OpenAI-style `/v1`
/// the chat calls use.
#[tokio::test]
async fn a_litellm_proxy_is_asked_without_the_v1() {
    let fake = FakeProvider::start(vec![(
        "/user/info",
        200,
        r#"{"user_info":{"max_budget":20.0,"spend":0.15}}"#,
    )])
    .await;
    let base = format!("{}/v1", fake.base);
    let AccountState::Left { balance } =
        balance::for_provider(&provider("primalabs", &base, Some("k"))).await
    else {
        panic!("expected what is left");
    };
    assert_eq!(fake.seen(), vec!["/user/info"]);
    assert!(balance.remaining_usd.unwrap() > 19.8);
}

/// The address a provider is configured with is the one its **chat** API lives
/// at, and that one carries the `/v1` — `https://api.deepseek.com/v1`,
/// `https://openrouter.ai/api/v1`. The balance endpoint sits at the root beside
/// it, so the configured suffix comes off first: asking `/v1/user/balance` is a
/// 404 a person would read as «my provider broke».
#[tokio::test]
async fn a_configured_v1_is_taken_off_before_the_balance_is_asked() {
    let deepseek = FakeProvider::start(vec![(
        "/user/balance",
        200,
        r#"{"is_available":true,"balance_infos":[{"currency":"USD","total_balance":"8.40"}]}"#,
    )])
    .await;
    let base = format!("{}/v1", deepseek.base);
    let AccountState::Left { balance } =
        balance::for_provider(&provider("deepseek", &base, Some("k"))).await
    else {
        panic!("expected what is left");
    };
    assert_eq!(balance.remaining_usd, Some(8.40));
    assert_eq!(deepseek.seen(), vec!["/user/balance"]);

    let openrouter = FakeProvider::start(vec![(
        "/api/v1/credits",
        200,
        r#"{"data":{"total_credits":25.0,"total_usage":10.25}}"#,
    )])
    .await;
    let base = format!("{}/api/v1", openrouter.base);
    let AccountState::Left { balance } =
        balance::for_provider(&provider("openrouter", &base, Some("k"))).await
    else {
        panic!("expected what is left");
    };
    assert_eq!(balance.remaining_usd, Some(14.75));
    assert!(
        openrouter
            .seen()
            .iter()
            .all(|path| path == "/api/v1/credits" || path == "/api/v1/key"),
        "{:?}",
        openrouter.seen()
    );
}

/// Nothing that holds a key may print it: `{:?}` of a provider is what ends up
/// in a log line the day something goes wrong.
#[test]
fn the_debug_of_a_provider_never_prints_its_keys() {
    let mut account = provider("openrouter", "https://openrouter.ai", Some("sk-or-secret"));
    account.admin_key = Some("fal-admin-secret".to_string());
    let printed = format!("{account:?}");
    assert!(!printed.contains("sk-or-secret"), "{printed}");
    assert!(!printed.contains("fal-admin-secret"), "{printed}");
    assert!(printed.contains("openrouter"), "{printed}");
}
