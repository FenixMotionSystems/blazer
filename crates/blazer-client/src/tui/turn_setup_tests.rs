//! What arming a turn costs in HTTP clients and in waiting.
//!
//! On 2026-12-02 one Enter in server mode wrote 333 `rustls_platform_verifier:
//! Loaded 113 CA root certificates` lines in ~4 s and then reported
//! `setup_ms=3888`. The cause was not the model call: it was the turn start
//! asking the server for the tool mode of **every provider it publishes**, one
//! blocking round trip each, with a brand-new `reqwest::Client` per request —
//! and a new client means re-reading the system's CA store.
//!
//! These tests drive the real thing (`App::start_pending_turn`) against a fake
//! server, so a regression that puts that fan-out back on the thread that draws
//! the screen shows up here instead of in somebody's log.

use super::*;

/// One request the fake server saw.
#[derive(Default)]
struct Seen {
    backend: std::sync::atomic::AtomicUsize,
    metadata: std::sync::atomic::AtomicUsize,
}

/// A server that publishes `providers` providers, answers `/api/backend`, and
/// makes `/api/backend/model-metadata` take `metadata_delay_ms` — the shape of
/// a real server on a LAN, where the per-provider question is cheap but there
/// are hundreds of them.
async fn fake_server(providers: usize, metadata_delay_ms: u64) -> (String, Arc<Seen>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let seen = Arc::new(Seen::default());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let counter = Arc::clone(&seen);
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                return;
            };
            let seen = Arc::clone(&counter);
            tokio::spawn(async move {
                let mut buf = vec![0u8; 8192];
                let read = sock.read(&mut buf).await.unwrap_or(0);
                let head = String::from_utf8_lossy(&buf[..read]).to_string();
                let path = head
                    .lines()
                    .next()
                    .and_then(|line| line.split_whitespace().nth(1))
                    .unwrap_or_default()
                    .to_string();
                let body = if path.starts_with("/api/backend/model-metadata") {
                    seen.metadata
                        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    if metadata_delay_ms > 0 {
                        tokio::time::sleep(std::time::Duration::from_millis(metadata_delay_ms))
                            .await;
                    }
                    r#"{"toolMode":"native"}"#.to_string()
                } else if path.starts_with("/api/backend") {
                    seen.backend
                        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    backend_payload(providers)
                } else if path.starts_with("/api/mcp/tools") {
                    r#"{"servers":[]}"#.to_string()
                } else {
                    "{}".to_string()
                };
                let reply = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = sock.write_all(reply.as_bytes()).await;
            });
        }
    });
    (format!("http://{addr}"), seen)
}

/// `/api/backend` as the server writes it: `providers` providers, the first one
/// active, every provider with one model.
///
/// `pub(super)`: the cancellation tests drive a server-mode turn too, and the
/// payload has to be one shape in this binary, not two that drift.
pub(super) fn backend_payload(providers: usize) -> String {
    let list: Vec<serde_json::Value> = (0..providers)
        .map(|index| {
            serde_json::json!({
                "id": format!("p{index}"),
                "label": format!("Provider {index}"),
                "provider": "openai_compat",
                "baseUrl": format!("http://p{index}.invalid/v1"),
                "activeModel": format!("m{index}"),
                "models": [format!("m{index}")],
                "contextSize": 128000,
                "modelContextSizes": {},
                "modelOutputTokens": {},
                "modelReasoningEfforts": {},
                "visionSupported": false,
                "configured": true,
                "contextIsDefault": false,
            })
        })
        .collect();
    serde_json::json!({
        "activeProviderId": "p0",
        "activeProviderLabel": "Provider 0",
        "activeModel": "m0",
        "activeToolMode": "native",
        "providers": list,
        "localSlots": [],
    })
    .to_string()
}

/// An `App` in server mode, pointed at a fake server, with the server state the
/// loop would already have cached — plus one turn staged, ready to be armed.
fn app_with_a_staged_turn(base: &str) -> App {
    let mut app = App::default();
    app.connection_snapshot.mode = Some("server".to_string());
    app.connection_snapshot.server_url = Some(base.to_string());
    // Never the real credential store: this machine's own key must not travel
    // into a test server, and the auth lookup is not what is being measured.
    app.connection_snapshot.auth_namespace = Some("turn-setup-tests".to_string());
    let state: ServerBackendStateView =
        serde_json::from_str(&backend_payload(1)).expect("the payload the server writes");
    app.update_server_backend_cache(state);
    let session_id = app
        .active_session_id
        .clone()
        .expect("a default App has one session");
    app.pending_turns.push(PendingTurn {
        kind: SubmitKind::Typed,
        user_input: "hola".to_string(),
        pending_images: Vec::new(),
        pending_citations: Vec::new(),
        connection_mode: "server".to_string(),
        session_id,
    });
    app
}

/// Arming a turn must not wait for one answer per provider. The fake server
/// takes 200 ms per `model-metadata` call and publishes 20 providers: waiting
/// for all of them is four seconds of frozen screen, and that is exactly what
/// the person reported.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn arming_a_turn_waits_for_no_provider_it_may_never_use() {
    let (base, _seen) = fake_server(20, 200).await;
    let mut app = app_with_a_staged_turn(&base);
    let state: ServerBackendStateView = serde_json::from_str(&backend_payload(20)).unwrap();
    app.update_server_backend_cache(state);

    let started = Instant::now();
    app.start_pending_turn().await;
    let elapsed = started.elapsed();

    assert!(
        elapsed < std::time::Duration::from_secs(2),
        "arming a turn waited {elapsed:?}: the tool mode of 20 providers was asked \
         one blocking round trip at a time, on the thread that draws the screen"
    );
}

/// The number of HTTP clients a turn builds must not depend on how many
/// providers the server publishes. A `reqwest::Client` carries the TLS
/// connector, so building one re-reads the system CA store (~12 ms): one per
/// provider is one CA reload per provider.
///
/// The counter is process-wide, so the comparison is between two turns taken
/// back to back in the same test rather than against an absolute zero.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_turn_builds_no_more_http_clients_for_thirty_providers_than_for_three() {
    let (small_base, _) = fake_server(3, 0).await;
    let (large_base, _) = fake_server(30, 0).await;

    let mut small = app_with_a_staged_turn(&small_base);
    let state: ServerBackendStateView = serde_json::from_str(&backend_payload(3)).unwrap();
    small.update_server_backend_cache(state);
    let before_small = blazer_common::llm::http_clients_built();
    small.start_pending_turn().await;
    let for_three = blazer_common::llm::http_clients_built() - before_small;

    let mut large = app_with_a_staged_turn(&large_base);
    let state: ServerBackendStateView = serde_json::from_str(&backend_payload(30)).unwrap();
    large.update_server_backend_cache(state);
    let before_large = blazer_common::llm::http_clients_built();
    large.start_pending_turn().await;
    let for_thirty = blazer_common::llm::http_clients_built() - before_large;

    assert!(
        for_thirty <= for_three + 2,
        "a turn grew from {for_three} HTTP clients with 3 providers to {for_thirty} with 30: \
         something in the turn start still builds one per provider"
    );
    // The catalogue itself must still carry every provider: moving the question
    // off the drawing thread is not the same as dropping it.
    assert_eq!(
        large.server_provider_catalog_snapshot().len(),
        30,
        "every provider the server publishes must still reach the child-agent catalogue"
    );
}

/// The tool modes the cached answers do not cover are asked for once, in the
/// background — not dropped, and not asked again on the next turn.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_missing_tool_modes_are_asked_for_once_in_the_background() {
    let (base, seen) = fake_server(5, 0).await;
    let mut app = app_with_a_staged_turn(&base);
    let state: ServerBackendStateView = serde_json::from_str(&backend_payload(5)).unwrap();
    app.update_server_backend_cache(state);

    let catalog = app.server_provider_catalog_snapshot();
    assert_eq!(catalog.len(), 5);
    // Four, not five: the server's own active pair is answered by the
    // `activeToolMode` it already published, so nobody asks about it.
    let queued = app.server_tool_mode_inflight.len();
    assert_eq!(
        queued, 4,
        "the pairs the cache did not know must be on their way"
    );

    // The answers land in the inbox and the cache, without a second question.
    for _ in 0..200 {
        if app.poll_server_tool_modes() && app.server_tool_mode_inflight.is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(
        app.server_tool_mode_inflight.is_empty(),
        "the background answers must land"
    );
    assert_eq!(
        seen.metadata
            .load(std::sync::atomic::Ordering::Relaxed),
        4,
        "one question per unknown pair, and no more"
    );

    // A second turn knows all five already: no new questions.
    app.server_provider_catalog_snapshot();
    assert!(app.server_tool_mode_inflight.is_empty());
}

/// Lote 163: a conversation that kept a provider somebody switched off is
/// refused with the one bilingual sentence — not with the service's 401/403,
/// which talks about a key that is fine, and not by quietly moving to another
/// provider.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_session_on_a_switched_off_provider_is_refused_with_the_sentence() {
    use crate::tui::test_env::{HomeGuard, ProvidersFileGuard};

    let _home = HomeGuard::new();
    // Step one of the resolution ladder is the environment, and this process
    // shares it with every other test.
    let _env = crate::tui::test_env::env_llm_lock();
    std::env::remove_var("CODEX_LLM_ENDPOINT");
    std::env::remove_var("CODEX_LLM_MODEL");
    std::env::remove_var("CODEX_LLM_API_KEY");

    // The endpoint answers nothing at all: a turn that reached it would hang,
    // so `bodies() == 0` is proof the request never left.
    let fake = blazer_common::fake_llama::FakeLlama::start_with(
        blazer_common::fake_llama::Answer::Prefill,
        Vec::new(),
    )
    .await;
    let _providers = ProvidersFileGuard::with(
        r#"{"providers": [{"id": "lapsed", "label": "Lapsed", "baseUrl": "http://lapsed.test/v1",
            "models": ["m1"], "defaultModel": "m1", "enabled": false}]}"#,
    );

    let mut app = App::default();
    app.connection_snapshot.mode = Some("direct".into());
    app.connection_snapshot.provider = Some("lapsed".into());
    app.connection_snapshot.base_url = Some(fake.base_url());
    app.connection_snapshot.model = Some("m1".into());
    app.connection_snapshot.api_key = Some("una-clave-que-esta-bien".into());
    app.connection_snapshot.auth_namespace = Some("lote163".into());
    // The conversation kept it: exactly the session that has to be told.
    let session = app
        .active_session_mut()
        .expect("a default App has one session");
    session.provider_id = Some("lapsed".into());
    session.model = Some("m1".into());
    session.input = "hola".into();
    session.input_cursor = 4;

    app.handle_submit().await;

    let AppStatus::Error(message) = &app.status else {
        panic!("the send has to fail out loud: {:?}", app.status);
    };
    assert!(message.contains("Proveedor desactivado"), "{message}");
    assert!(message.contains("Provider disabled"), "{message}");
    assert!(message.contains("lapsed"), "it names the provider: {message}");
    assert!(
        fake.bodies().is_empty(),
        "nothing may reach the provider: the sentence is not a 401"
    );
    assert!(app.pending_turns.is_empty(), "no turn is staged");
    assert_eq!(
        app.active_session().map(|session| session.input.as_str()),
        Some("hola"),
        "the text stays in the box: a refused send is not a lost message"
    );
    let notices: String = app
        .active_session()
        .map(|session| {
            session
                .messages
                .iter()
                .map(|message| message.content.as_str())
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default();
    assert!(
        notices.contains("Proveedor desactivado"),
        "the transcript keeps it: {notices}"
    );
}

/// The server-mode half of the same rule (lote 163): the server refuses a
/// switched-off provider with this same sentence, and the person reads it
/// before the relay is even asked — the state this process holds already says
/// the provider is off.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_server_session_on_a_switched_off_provider_is_refused_with_the_sentence() {
    use crate::tui::test_env::HomeGuard;

    let _home = HomeGuard::new();
    let fake = blazer_common::fake_llama::FakeLlama::start_with(
        blazer_common::fake_llama::Answer::Prefill,
        Vec::new(),
    )
    .await;
    let server_url = fake
        .base_url()
        .trim_end_matches("/v1")
        .trim_end_matches('/')
        .to_string();

    let mut app = App::default();
    app.connection_snapshot.mode = Some("server".into());
    app.connection_snapshot.server_url = Some(server_url);
    app.connection_snapshot.auth_namespace = Some("lote163-server".into());
    app.update_server_backend_cache(
        serde_json::from_value(serde_json::json!({
            "activeProviderId": "p0",
            "activeProviderLabel": "Provider 0",
            "activeModel": "m0",
            "providers": [
                {"id": "p0", "label": "Provider 0", "provider": "openai_compat",
                 "baseUrl": "http://p0.invalid/v1", "activeModel": "m0", "models": ["m0"],
                 "configured": true, "enabled": false}
            ]
        }))
        .expect("the payload the server writes"),
    );
    let session = app
        .active_session_mut()
        .expect("a default App has one session");
    session.provider_id = Some("p0".into());
    session.model = Some("m0".into());
    session.input = "hola".into();
    session.input_cursor = 4;

    app.handle_submit().await;

    let AppStatus::Error(message) = &app.status else {
        panic!("the send has to fail out loud: {:?}", app.status);
    };
    assert!(
        message.contains("Proveedor desactivado") && message.contains("Provider disabled"),
        "{message}"
    );
    assert!(message.contains("p0"), "it names the provider: {message}");
    assert!(
        fake.bodies().is_empty(),
        "the relay is not asked for an answer it would refuse"
    );
}
