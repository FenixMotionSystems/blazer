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
mod workspace;

/// If BLAZER_RUNNER_TOKEN is set, every non-health request must carry
/// `Authorization: Bearer <token>`. Unset = open (back-compat until blazer-server
/// is wired to send it). The runner runs untrusted code, so this is the only
/// app-level boundary besides the docker network.
async fn require_token(expected: Option<String>, req: Request, next: Next) -> Result<Response, StatusCode> {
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
    tracing_subscriber::fmt().with_env_filter("blazer_runner=info").init();
    let root = std::env::var("BLAZER_WORKSPACES_DIR").unwrap_or_else(|_| "/workspaces".into());
    std::fs::create_dir_all(&root)?;
    let state = workspace::Store::new(root.into());

    let token = std::env::var("BLAZER_RUNNER_TOKEN").ok().filter(|t| !t.is_empty());
    if token.is_none() {
        tracing::warn!("BLAZER_RUNNER_TOKEN unset — runner accepts unauthenticated requests");
    }
    let protected = Router::new()
        .route("/workspaces", get(api::list_workspaces).post(api::create_workspace))
        .route("/workspace/:id", axum::routing::delete(api::delete_workspace))
        .route("/clone", axum::routing::post(api::clone_repo))
        .route("/exec", axum::routing::post(api::exec))
        .layer(middleware::from_fn(move |req, next| {
            require_token(token.clone(), req, next)
        }))
        .with_state(state);

    // /health stays open so container healthchecks work without the token.
    let app = Router::new().route("/health", get(health)).merge(protected);

    let port: u16 = std::env::var("BLAZER_RUNNER_PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(5100);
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
