use axum::routing::{delete, get, post};
use axum::Router;

use crate::state::AppState;

pub mod dispatch;
pub mod health;
pub mod messages;
pub mod sessions;

pub fn api_router() -> Router<AppState> {
    Router::new()
        // Health
        .route("/api/health", get(health::health_check))
        // Sessions CRUD
        .route("/api/sessions", get(sessions::list_sessions))
        .route("/api/sessions", post(sessions::create_session))
        .route("/api/sessions/{id}", get(sessions::get_session))
        .route("/api/sessions/{id}", delete(sessions::delete_session))
        // Messages (triggers LLM streaming)
        .route(
            "/api/sessions/{id}/messages",
            post(messages::send_message),
        )
        // Dispatch to codex-server
        .route("/api/dispatch", post(dispatch::create_dispatch))
        .route(
            "/api/dispatch/{task_id}/status",
            get(dispatch::get_dispatch_status),
        )
}
