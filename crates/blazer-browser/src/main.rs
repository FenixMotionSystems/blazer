//! Opens web pages for a server that has no browser of its own.
//!
//! `POST /render {"urls": [...]}` starts a Chromium, reads the pages and closes
//! it. Nothing is kept from one request to the next: no cookies, no window and,
//! between requests, no memory. It runs in a container with no way out except
//! the egress proxy (`BLAZER_RENDER_PROXY`), because what it opens is written
//! by strangers.

use std::sync::Arc;
use std::time::Duration;

use axum::{
    extract::State,
    http::StatusCode,
    routing::{get, post},
    Json, Router,
};
use blazer_core::tools::browser::{render_for_remote, RenderReply, RenderRequest};
use tokio::sync::Semaphore;

/// One browser at a time: two do not fit in the memory of a small server.
const AT_ONCE: usize = 1;
const WAIT_FOR_ROOM: Duration = Duration::from_secs(60);
const PER_PAGE: Duration = Duration::from_secs(45);
const MAX_URLS: usize = 5;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt().with_env_filter("blazer_browser=info").init();
    let port: u16 = std::env::var("BLAZER_BROWSER_PORT")
        .ok()
        .and_then(|port| port.parse().ok())
        .unwrap_or(5200);
    let listener = tokio::net::TcpListener::bind(("0.0.0.0", port)).await?;
    tracing::info!(port, "blazer-browser listening");
    axum::serve(listener, app()).await?;
    Ok(())
}

fn app() -> Router {
    Router::new()
        .route("/health", get(|| async { Json(serde_json::json!({ "status": "ok" })) }))
        .route("/render", post(render))
        .with_state(Arc::new(Semaphore::new(AT_ONCE)))
}

async fn render(
    State(room): State<Arc<Semaphore>>,
    Json(request): Json<RenderRequest>,
) -> Result<Json<RenderReply>, (StatusCode, String)> {
    let count = request.urls.len();
    if count == 0 || count > MAX_URLS {
        return Err((StatusCode::BAD_REQUEST, format!("between 1 and {MAX_URLS} urls")));
    }
    // A browser also opens file:// and chrome://.
    if request.urls.iter().any(|url| !url.starts_with("http://") && !url.starts_with("https://")) {
        return Err((StatusCode::BAD_REQUEST, "only http:// and https://".into()));
    }
    let _permit = tokio::time::timeout(WAIT_FOR_ROOM, room.acquire_owned())
        .await
        .map_err(|_| (StatusCode::SERVICE_UNAVAILABLE, "the browser is busy".to_string()))?
        .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
    let started = std::time::Instant::now();
    let result = tokio::time::timeout(PER_PAGE * count as u32, render_for_remote(&request.urls))
        .await
        .map_err(|_| (StatusCode::GATEWAY_TIMEOUT, "the page did not finish in time".to_string()))?;
    tracing::info!(pages = count, ms = started.elapsed().as_millis() as u64, ok = result.is_ok(), "render");
    result
        .map(|pages| Json(RenderReply { pages }))
        .map_err(|error| (StatusCode::BAD_GATEWAY, format!("{error:#}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn it_opens_nothing_but_web_pages() {
        for urls in [
            vec![],
            vec!["file:///etc/passwd".to_string()],
            vec!["chrome://version".to_string()],
            vec!["https://example.com/".to_string(); MAX_URLS + 1],
        ] {
            let answer =
                render(State(Arc::new(Semaphore::new(1))), Json(RenderRequest { urls })).await;
            assert_eq!(answer.err().expect("refused").0, StatusCode::BAD_REQUEST);
        }
    }
}
