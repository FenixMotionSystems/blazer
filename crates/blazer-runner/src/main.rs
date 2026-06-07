use axum::{routing::get, Json, Router};
use std::net::SocketAddr;

mod api;
mod clone;
mod exec;
mod workspace;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt().with_env_filter("blazer_runner=info").init();
    let root = std::env::var("BLAZER_WORKSPACES_DIR").unwrap_or_else(|_| "/workspaces".into());
    std::fs::create_dir_all(&root)?;
    let state = workspace::Store::new(root.into());

    let app = Router::new()
        .route("/health", get(health))
        .route("/workspaces", get(api::list_workspaces).post(api::create_workspace))
        .route("/workspace/:id", axum::routing::delete(api::delete_workspace))
        .route("/clone", axum::routing::post(api::clone_repo))
        .route("/exec", axum::routing::post(api::exec))
        .with_state(state);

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
