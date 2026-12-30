use axum::{
    extract::{DefaultBodyLimit, Request},
    http::StatusCode,
    middleware::{self, Next},
    response::Response,
    routing::get,
    Json, Router,
};
use std::net::SocketAddr;

mod api;
mod cgroup;
mod clone;
mod egress;
mod exec;
mod profiles;
mod recipes;
mod rlimits;
mod snippets;
mod watchdog;
mod workspace;

/// What the runner does at startup about authentication.
#[derive(Debug, PartialEq, Eq)]
enum StartupAuth {
    /// The token is set: every non-health request must carry it.
    Token,
    /// No token, and the operator said so on purpose.
    OpenOnPurpose,
}

/// If BLAZER_RUNNER_TOKEN is set, every non-health request must carry
/// `Authorization: Bearer <token>`. Without one the runner **refuses to
/// start**: this process executes model-authored commands, so the token is the
/// only application-level boundary in front of that besides the docker
/// network, and a missing secret must not be what opens the door.
///
/// `BLAZER_RUNNER_ALLOW_NO_TOKEN=1` is the one way to say "open, on purpose" —
/// a laptop trying the runner out, never a deployment.
///
/// Comparison goes through `blazer_common::runner_auth` so the server and the
/// runner cannot drift on what the secret *is* — see that module for the
/// asymmetry that used to exist.
fn token_policy(token: Option<&str>, allow_no_token: bool) -> anyhow::Result<StartupAuth> {
    match token {
        Some(_) => Ok(StartupAuth::Token),
        None if allow_no_token => Ok(StartupAuth::OpenOnPurpose),
        None => anyhow::bail!(
            "BLAZER_RUNNER_TOKEN is empty or missing — refusing to start an \
             unauthenticated runner. Set the same token on the server and the runner; \
             to run without one anyway (a laptop trying it out), set \
             BLAZER_RUNNER_ALLOW_NO_TOKEN=1."
        ),
    }
}
async fn require_token(
    expected: Option<String>,
    req: Request,
    next: Next,
) -> Result<Response, StatusCode> {
    if let Some(exp) = expected {
        let ok = req
            .headers()
            .get(axum::http::header::AUTHORIZATION)
            .and_then(|h| h.to_str().ok())
            .and_then(blazer_common::runner_auth::bearer_from_header)
            .map(|presented| blazer_common::runner_auth::tokens_match(&exp, presented))
            .unwrap_or(false);
        if !ok {
            return Err(StatusCode::UNAUTHORIZED);
        }
    }
    Ok(next.run(req).await)
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter("blazer_runner=info")
        .init();
    // The same binary is also the way out of the sandbox's network and the two
    // tools that go with it (see `egress`).
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("egress") => return egress::serve().await,
        Some("dial") => return egress::dial(&args[1..]).await,
        Some("egress-check") => return egress::check_closed(&args[1..]).await,
        _ => {}
    }
    let root = std::env::var("BLAZER_WORKSPACES_DIR").unwrap_or_else(|_| "/workspaces".into());
    std::fs::create_dir_all(&root)?;
    let state = workspace::Store::new(root.into());

    // Garbage-collect idle ephemeral workspaces so compile/throwaway workspaces
    // can't accumulate and fill the volume. Persistent workspaces are never reaped.
    spawn_reaper(state.clone());

    // The last line of defence against the kernel's OOM killer: when the machine
    // is short of memory it kills the biggest command in the jail, and only a
    // command the jail registered — never this process, the server or anything
    // else on the machine (lote 80).
    watchdog::spawn();

    let token = blazer_common::runner_auth::token_from_env();
    let allow_no_token = std::env::var("BLAZER_RUNNER_ALLOW_NO_TOKEN")
        .map(|v| matches!(v.trim(), "1" | "true" | "yes"))
        .unwrap_or(false);
    // Refusing to start is the point: a runner that silently came up open would
    // be indistinguishable from a working one.
    let auth = token_policy(token.as_deref(), allow_no_token)?;
    if auth == StartupAuth::OpenOnPurpose {
        // `error`, not `warn`: an operator scanning for problems should not
        // have to know that a warning here means "anything on this network can
        // run code".
        tracing::error!(
            "BLAZER_RUNNER_TOKEN is empty or unset and BLAZER_RUNNER_ALLOW_NO_TOKEN is set — \
             every request is accepted without authentication. Anything able to reach this \
             port can execute commands in a workspace. Unset BLAZER_RUNNER_ALLOW_NO_TOKEN and \
             set the token on the server and the runner."
        );
    }
    let app = build_app(state, token);

    let port: u16 = std::env::var("BLAZER_RUNNER_PORT")
        .ok()
        .and_then(|p| p.parse().ok())
        .unwrap_or(5100);
    let addr = SocketAddr::from(([0, 0, 0, 0], port));
    tracing::info!(%addr, "blazer-runner listening");
    let listener = tokio::net::TcpListener::bind(addr).await?;
    axum::serve(listener, app).await?;
    Ok(())
}

async fn health() -> Json<serde_json::Value> {
    Json(serde_json::json!({
        "status": "ok",
        "bwrap": blazer_common::sandbox::bubblewrap_supported(),
        // What the server's piece catalog asks a piece about itself, and what
        // its row paints (lote 204). Without them the row had a version column
        // nothing ever filled: `pieces::probe` reads `version` and `api` from
        // this answer and this answer had neither.
        "version": env!("CARGO_PKG_VERSION"),
        "api": RUNNER_API,
    }))
}

/// The generation of this surface's own HTTP API, the number a consumer that
/// speaks an older one refuses on. There has only ever been one.
pub const RUNNER_API: u64 = 1;

/// Builds the full router. Split out from `main` so route registration
/// (which panics at build time on malformed path syntax) is unit-testable
/// without binding a socket.
fn build_app(state: workspace::Store, token: Option<String>) -> Router {
    let protected = Router::new()
        .route(
            "/workspaces",
            get(api::list_workspaces).post(api::create_workspace),
        )
        .route(
            "/workspace/{id}",
            axum::routing::delete(api::delete_workspace),
        )
        .route(
            "/workspace/{id}/persist",
            axum::routing::post(api::persist_workspace),
        )
        .route(
            "/workspace/{id}/profile",
            axum::routing::post(api::set_workspace_profile),
        )
        .route(
            "/workspace/{id}/put-file",
            // The body is one attachment base64-encoded, so it is bigger than
            // the file the server's upload already took. Axum's 2 MB default
            // was the only cap here and refused a 3.8 MB wav (08-12); this one
            // is the upload's own number, in base64.
            axum::routing::post(api::put_file).layer(DefaultBodyLimit::max(
                blazer_common::attachment_limits::PUT_FILE_BODY_LIMIT,
            )),
        )
        .route(
            "/workspace/{id}/file",
            axum::routing::get(api::get_file).delete(api::delete_file),
        )
        .route(
            "/workspace/{id}/doc",
            axum::routing::get(api::get_workspace_doc),
        )
        .route(
            "/workspaces/consolidation",
            axum::routing::get(api::consolidation_suggestions),
        )
        .route("/profiles", get(api::list_profiles))
        .route("/recipes", get(api::list_recipes))
        .route("/clone", axum::routing::post(api::clone_repo))
        .route("/exec", axum::routing::post(api::exec))
        .route("/snippet/exec", axum::routing::post(snippets::exec))
        .route("/snippet/stdin", axum::routing::post(snippets::stdin))
        .route("/snippet/stop", axum::routing::post(snippets::stop))
        .route("/snippet/langs", get(snippets::langs))
        .layer(middleware::from_fn(move |req, next| {
            require_token(token.clone(), req, next)
        }))
        .with_state(state);

    // /health stays open so container healthchecks work without the token.
    Router::new().route("/health", get(health)).merge(protected)
}

#[cfg(test)]
mod auth_tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request as HttpRequest;
    use tower::ServiceExt;

    fn app_with(token: Option<&str>) -> Router {
        let dir = tempfile::TempDir::new().unwrap();
        let store = workspace::Store::new(dir.path().to_path_buf());
        // The tempdir must outlive the router for the store to stay usable;
        // leaking it is fine for a test process.
        std::mem::forget(dir);
        build_app(store, token.map(str::to_string))
    }

    async fn status_of(app: Router, path: &str, auth: Option<&str>) -> StatusCode {
        let mut req = HttpRequest::builder().uri(path);
        if let Some(value) = auth {
            req = req.header(axum::http::header::AUTHORIZATION, value);
        }
        app.oneshot(req.body(Body::empty()).unwrap())
            .await
            .unwrap()
            .status()
    }

    /// Container healthchecks must work without the secret, or the runner is
    /// reported unhealthy the moment authentication is switched on.
    #[tokio::test]
    async fn health_is_reachable_without_a_token() {
        let status = status_of(app_with(Some("s3cret")), "/health", None).await;
        assert_eq!(status, StatusCode::OK);
    }

    /// Lote 204: the server's piece catalog reads `version` and `api` out of
    /// `/health`, and this answer had neither, so the row's version column was
    /// empty for the one piece that has a health endpoint.
    #[tokio::test]
    async fn health_says_which_version_and_api_it_is() {
        let app = app_with(Some("s3cret"));
        let response = app
            .oneshot(
                HttpRequest::builder()
                    .uri("/health")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let bytes = axum::body::to_bytes(response.into_body(), 64 * 1024)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).expect("a JSON answer");
        assert_eq!(body["api"], serde_json::json!(RUNNER_API));
        assert_eq!(
            body["version"].as_str(),
            Some(env!("CARGO_PKG_VERSION")),
            "the version a piece row paints: {body}"
        );
    }

    /// The guarded surface is the one that executes commands and moves files.
    #[tokio::test]
    async fn protected_routes_reject_a_missing_or_wrong_token() {
        for auth in [
            None,
            Some("Bearer wrong"),
            Some("Basic s3cret"),
            Some("s3cret"),
        ] {
            let status = status_of(app_with(Some("s3cret")), "/profiles", auth).await;
            assert_eq!(
                status,
                StatusCode::UNAUTHORIZED,
                "auth {auth:?} should not have been accepted"
            );
        }
    }

    #[tokio::test]
    async fn protected_routes_accept_the_right_token() {
        let status = status_of(app_with(Some("s3cret")), "/profiles", Some("Bearer s3cret")).await;
        assert_ne!(status, StatusCode::UNAUTHORIZED);
    }

    /// A token that differs only by surrounding whitespace is the same token.
    ///
    /// Note where this can actually happen: a header value cannot contain a
    /// newline (hyper rejects it outright), so the trailing-newline hazard from
    /// compose files and docker secrets lives on the **configuration** side and
    /// is handled by `runner_auth::token_from_env`. On the wire only spaces are
    /// possible, and those are what this covers.
    #[tokio::test]
    async fn surrounding_whitespace_does_not_change_the_secret() {
        let status = status_of(
            app_with(Some("s3cret")),
            "/profiles",
            Some("Bearer s3cret "),
        )
        .await;
        assert_ne!(status, StatusCode::UNAUTHORIZED);
    }

    /// Documents the open default explicitly, so flipping it is a deliberate
    /// change to this test rather than an accident.
    #[tokio::test]
    async fn no_token_configured_leaves_the_runner_open() {
        let status = status_of(app_with(None), "/profiles", None).await;
        assert_ne!(status, StatusCode::UNAUTHORIZED);
    }
}

#[cfg(test)]
mod build_app_tests {
    use super::*;

    #[test]
    fn build_app_registers_routes_without_panicking() {
        let store =
            workspace::Store::new(std::env::temp_dir().join("blazer-runner-build-app-test"));
        let _app = build_app(store, None);
    }
}

#[cfg(test)]
mod put_file_tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request as HttpRequest;
    use base64::Engine;
    use tower::ServiceExt;

    /// 08-12: a 3.8 MB wav pulled into the workspace with
    /// `workspace_put_attachment` came back as «413 Payload Too Large». The
    /// body is the file base64-encoded inside a JSON envelope (~5.1 MB), and
    /// axum's own default is 2 MB — a cap nothing in the attachment path knew
    /// about, since the server takes files up to 128 MB.
    #[tokio::test]
    async fn a_body_past_axums_two_megabyte_default_reaches_attachments() {
        let dir = tempfile::TempDir::new().unwrap();
        let store = workspace::Store::new(dir.path().to_path_buf());
        let ws = store
            .create(None, workspace::Kind::Ephemeral, None)
            .unwrap();
        let manifest = store.manifest(&ws.id).unwrap();
        let app = build_app(store, None);

        let audio = vec![0x5au8; 3_800_000];
        let body = serde_json::json!({
            "workspace_id": ws.id,
            "file_name": "reunion.wav",
            "content_b64": base64::engine::general_purpose::STANDARD.encode(&audio),
        })
        .to_string();
        assert!(
            body.len() > 2 * 1024 * 1024,
            "the case is the one over axum's default: {} bytes",
            body.len()
        );

        let response = app
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri(format!("/workspace/{}/put-file", ws.id))
                    .header(axum::http::header::CONTENT_TYPE, "application/json")
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(
            response.status(),
            StatusCode::OK,
            "a 3.8 MB attachment must land in attachments/, not be refused"
        );
        let written = std::fs::read(manifest.attachments_dir.join("reunion.wav")).unwrap();
        assert_eq!(written, audio);
    }

    /// When a body IS over the cap, the answer has to name the size and the
    /// limit: «413» on its own told nobody anything (08-12).
    #[tokio::test]
    async fn a_body_over_the_cap_is_refused_with_its_size_and_the_limit() {
        let limit = 1024;
        let error = api::read_put_file_body(Body::from(vec![b'x'; 4096]), limit)
            .await
            .expect_err("a body over the cap cannot be read");
        assert!(error.contains("4096"), "the size sent is in the message: {error}");
        assert!(error.contains("1024"), "the limit is in the message: {error}");
    }
}

/// One week. An ephemeral workspace holds the only copy of what the agent built
/// — sources, binaries, intermediate artifacts — and 24 hours turned out to be
/// far too short to come back to a session and inspect what actually ran.
/// Persistent workspaces are never reaped regardless; `BLAZER_RUNNER_MAX_WORKSPACE_MB`
/// still caps disk independently of age.
const DEFAULT_EPHEMERAL_TTL_SECS: i64 = 7 * 24 * 3600;
const REAPER_INTERVAL_SECS: u64 = 30 * 60;

/// Read a positive i64 from env, falling back to `default` on unset/invalid.
fn env_i64(key: &str, default: i64) -> i64 {
    std::env::var(key)
        .ok()
        .and_then(|v| v.parse::<i64>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(default)
}

/// Background task: periodically reap idle ephemeral workspaces (idle TTL) and,
/// if `BLAZER_RUNNER_MAX_WORKSPACE_MB` is set, any ephemeral workspace over that
/// on-disk size. Tunable via `BLAZER_RUNNER_EPHEMERAL_TTL_SECS`.
fn spawn_reaper(store: workspace::Store) {
    let ttl = env_i64(
        "BLAZER_RUNNER_EPHEMERAL_TTL_SECS",
        DEFAULT_EPHEMERAL_TTL_SECS,
    );
    let max_mb = std::env::var("BLAZER_RUNNER_MAX_WORKSPACE_MB")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|&n| n > 0);
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(std::time::Duration::from_secs(REAPER_INTERVAL_SECS));
        loop {
            tick.tick().await;
            let store = store.clone();
            match tokio::task::spawn_blocking(move || store.reap(ttl, max_mb)).await {
                Ok(Ok(reaped)) if !reaped.is_empty() => {
                    tracing::info!(
                        count = reaped.len(),
                        ?reaped,
                        "reaped idle ephemeral workspaces"
                    );
                }
                Ok(Err(e)) => tracing::warn!("workspace reap failed: {e}"),
                _ => {}
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Con token, el runner exige el token. No hay bandera que lo desarme.
    #[test]
    fn a_configured_token_is_always_required() {
        assert_eq!(
            token_policy(Some("s3cret"), false).unwrap(),
            StartupAuth::Token
        );
        assert_eq!(
            token_policy(Some("s3cret"), true).unwrap(),
            StartupAuth::Token
        );
    }

    /// Sin token no arranca: el valor por defecto es negarse.
    #[test]
    fn without_a_token_the_runner_refuses_to_start() {
        let error = token_policy(None, false).expect_err("a missing token must be fatal");
        let text = error.to_string();
        assert!(text.contains("BLAZER_RUNNER_TOKEN"), "{text}");
        assert!(text.contains("BLAZER_RUNNER_ALLOW_NO_TOKEN"), "{text}");
    }

    /// Solo la variable que lo dice a propósito deja el runner abierto.
    #[test]
    fn an_explicit_allow_no_token_is_the_only_way_to_start_open() {
        assert_eq!(
            token_policy(None, true).unwrap(),
            StartupAuth::OpenOnPurpose
        );
    }
}
