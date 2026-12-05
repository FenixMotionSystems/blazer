//! A stop has to reach the model, not only the screen.
//!
//! Esc, a steer and a rejected tool all end a turn in `abandon_active_turn`,
//! which sends `HostMessage::Cancel` and lets go of the agent. That is the
//! TUI's side of the stop. On llama.cpp what frees the slot is the connection
//! closing (`P18`, 29-11: a "cancelled" steer left the generation running to
//! completion), so the interesting assertion is the provider's: did the socket
//! I was writing into go away?
//!
//! These tests drive `App::start_pending_turn` — the turn the person really
//! starts, with the real agent and the real provider client — against
//! `blazer_common::fake_llama::FakeLlama`, which counts the answer streams it
//! holds open and records the ones whose socket closed. Two surfaces, because
//! they reach the model by different roads: direct mode talks to the provider,
//! server mode talks to the relay, and both have to hang up.

use super::*;
use crate::tui::test_env::HomeGuard;
use blazer_common::fake_llama::{Answer, FakeLlama};
use std::time::Duration;

/// Long enough for an agent build, and short enough to fail a broken test.
const PATIENCE: Duration = Duration::from_secs(30);

/// One typed turn on the app's own session, staged the way `handle_submit`
/// leaves it for `start_pending_turn`.
fn stage_a_turn(app: &mut App, mode: &str) {
    let session_id = app
        .active_session_id
        .clone()
        .expect("a default App has one session");
    app.pending_turns.push(PendingTurn {
        kind: SubmitKind::Typed,
        user_input: "hola".into(),
        pending_images: Vec::new(),
        pending_citations: Vec::new(),
        connection_mode: mode.to_string(),
        session_id,
    });
}

/// The `ServerBackendStateView` a server publishes, from the payload the
/// turn-setup tests already keep in step with the wire.
fn server_state() -> ServerBackendStateView {
    serde_json::from_str(&super::turn_setup_tests::backend_payload(1))
        .expect("the payload the server writes")
}

/// Start the staged turn and drive its build to the point where the agent runs.
///
/// `start_pending_turn` only hands the agent build to a blocking worker and
/// returns; the event loop arms the turn on one of its next passes, through
/// `finish_pending_build`. Both halves are bounded here, so a build that never
/// answers fails in seconds instead of holding the test binary — and with it the
/// build lock the whole worktree shares.
async fn arm_the_turn(app: &mut App) {
    tokio::time::timeout(PATIENCE, app.start_pending_turn())
        .await
        .expect("starting the turn must not hang");
    let arming = async {
        while app.has_pending_build() {
            app.finish_pending_build().await;
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(PATIENCE, arming)
        .await
        .expect("the agent build must land");
    // Per session, not `is_agent_busy`: that one reads the app's status, which
    // `handle_submit` sets and this entry point does not.
    assert!(
        app.active_session()
            .map(|session| session.is_agent_running)
            .unwrap_or(false),
        "the turn must be running: {:?}",
        app.status
    );
}

/// Stop the turn while the model is answering, and assert the model saw the
/// connection go away.
async fn stop_and_expect_the_disconnect(app: &mut App, fake: &FakeLlama, surface: &str) {
    assert!(
        fake.wait_for_a_stream(PATIENCE).await,
        "{surface}: the turn never reached the model"
    );
    // Off the first token, so this is a stop mid-answer and not a request
    // that had not been sent.
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert_eq!(
        fake.closed(),
        0,
        "{surface}: nothing closed while it answers"
    );

    app.abandon_active_turn();

    assert!(
        fake.wait_for_closed(1, PATIENCE).await,
        "{surface}: the model must see the disconnect, not just the token: \
         open={}, closed={}",
        fake.open_streams(),
        fake.closed()
    );
    assert_eq!(fake.open_streams(), 0, "{surface}: the slot is free");
}

/// Direct mode: the TUI holds the provider's socket itself.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stop_in_direct_mode_closes_the_connection_to_the_model() {
    let _home = HomeGuard::new();
    // Step one of the resolution ladder is the environment, and this process
    // shares it with every other test. Held here, cleared here.
    let _env = crate::tui::test_env::env_llm_lock();
    std::env::remove_var("CODEX_LLM_ENDPOINT");
    std::env::remove_var("CODEX_LLM_MODEL");
    std::env::remove_var("CODEX_LLM_API_KEY");

    let fake = FakeLlama::start().await;
    let mut app = App::default();
    app.connection_snapshot.mode = Some("direct".into());
    app.connection_snapshot.base_url = Some(fake.base_url());
    app.connection_snapshot.model = Some("fake-llama".into());
    app.connection_snapshot.api_key = Some("cancel-tests-key".into());
    app.connection_snapshot.auth_namespace = Some("cancel-tests".into());
    stage_a_turn(&mut app, "direct");

    arm_the_turn(&mut app).await;

    stop_and_expect_the_disconnect(&mut app, &fake, "direct mode").await;
}

/// Server mode: the socket the TUI holds is the one to the relay, which hangs
/// up on the provider in turn (the relay's own half is tested in
/// `blazer-server`: `a_surface_hanging_up_closes_the_connection_to_the_provider`).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stop_in_server_mode_closes_the_connection_to_the_relay() {
    let _home = HomeGuard::new();

    let fake = FakeLlama::start_with(
        Answer::Tokens,
        vec![
            (
                "/api/backend/model-metadata".to_string(),
                r#"{"toolMode":"native"}"#.to_string(),
            ),
            (
                "/api/backend".to_string(),
                super::turn_setup_tests::backend_payload(1),
            ),
            (
                "/api/mcp/tools".to_string(),
                r#"{"servers":[]}"#.to_string(),
            ),
        ],
    )
    .await;
    // `base_url()` is the `/v1` endpoint the provider appends to; the TUI's
    // `server_url` is the server itself.
    let server_url = fake
        .base_url()
        .trim_end_matches("/v1")
        .trim_end_matches('/')
        .to_string();

    let mut app = App::default();
    app.connection_snapshot.mode = Some("server".into());
    app.connection_snapshot.server_url = Some(server_url);
    app.connection_snapshot.auth_namespace = Some("cancel-tests".into());
    app.update_server_backend_cache(server_state());
    stage_a_turn(&mut app, "server");

    arm_the_turn(&mut app).await;

    stop_and_expect_the_disconnect(&mut app, &fake, "server mode").await;

    // What the relay was asked for: one answer, in this conversation. A turn
    // that named no conversation would cancel whatever ran beside it instead
    // of itself (lote 63).
    let bodies = fake.bodies();
    assert_eq!(bodies.len(), 1, "one answer was asked for");
    assert!(
        bodies[0]["blazer_session_id"].is_string(),
        "a server-mode turn names its conversation: {}",
        bodies[0]
    );
}
