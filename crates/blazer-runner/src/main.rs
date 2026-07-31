use axum::{
    extract::Request,
    http::StatusCode,
    middleware::{self, Next},
    response::Response,
    routing::get,
    Json, Router,
};
use std::net::SocketAddr;

mod api;
mod clone;
mod exec;
mod profiles;
mod recipes;
mod workspace;

/// If BLAZER_RUNNER_TOKEN is set, every non-health request must carry
/// `Authorization: Bearer <token>`. Unset = open (back-compat until blazer-server
/// is wired to send it). The runner runs untrusted code, so this is the only
/// app-level boundary besides the docker network.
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
            .and_then(|h| h.strip_prefix("Bearer "))
            .map(|t| t == exp)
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
    let root = std::env::var("BLAZER_WORKSPACES_DIR").unwrap_or_else(|_| "/workspaces".into());
    std::fs::create_dir_all(&root)?;
    let state = workspace::Store::new(root.into());

    // Garbage-collect idle ephemeral workspaces so compile/throwaway workspaces
    // can't accumulate and fill the volume. Persistent workspaces are never reaped.
    spawn_reaper(state.clone());

    let token = std::env::var("BLAZER_RUNNER_TOKEN")
        .ok()
        .filter(|t| !t.is_empty());
    if token.is_none() {
        tracing::warn!("BLAZER_RUNNER_TOKEN unset — runner accepts unauthenticated requests");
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
    }))
}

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
            "/workspace/{id}/put-file",
            axum::routing::post(api::put_file),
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
        .layer(middleware::from_fn(move |req, next| {
            require_token(token.clone(), req, next)
        }))
        .with_state(state);

    // /health stays open so container healthchecks work without the token.
    Router::new().route("/health", get(health)).merge(protected)
}

#[cfg(test)]
mod build_app_tests {
    use super::*;

    #[test]
    fn build_app_registers_routes_without_panicking() {
        let store = workspace::Store::new(std::env::temp_dir().join("blazer-runner-build-app-test"));
        let _app = build_app(store, None);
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
