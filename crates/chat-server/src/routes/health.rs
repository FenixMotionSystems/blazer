use axum::extract::State;
use axum::Json;
use serde::Serialize;

use crate::state::AppState;
use blazer_common::llm::LlmHealth;

#[derive(Serialize)]
pub struct HealthResponse {
    pub status: String,
    pub version: String,
    pub llm: LlmStatus,
}

#[derive(Serialize)]
pub struct LlmStatus {
    pub reachable: bool,
    pub model_status: String,
    pub base_url: String,
}

pub async fn health_check(State(state): State<AppState>) -> Json<HealthResponse> {
    let llm_health = state.llm.health().await;

    let (reachable, model_status) = match llm_health {
        Ok(LlmHealth { ref status, .. }) => (true, status.clone()),
        Err(e) => (false, format!("unreachable: {}", e)),
    };

    Json(HealthResponse {
        status: if reachable {
            "ok".into()
        } else {
            "degraded".into()
        },
        version: env!("CARGO_PKG_VERSION").to_string(),
        llm: LlmStatus {
            reachable,
            model_status,
            base_url: state.config.llm.base_url.clone(),
        },
    })
}
