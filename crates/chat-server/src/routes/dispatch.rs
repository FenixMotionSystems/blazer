use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use serde::Deserialize;

use crate::state::{AppState, DispatchStatus, DispatchTask};

// ---------------------------------------------------------------------------
// Request types
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
pub struct DispatchRequest {
    pub description: String,
    pub workspace_path: String,
    #[serde(default)]
    pub branch_name: Option<String>,
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

/// POST /api/dispatch — dispatch work to codex-server (remote agent mode).
///
/// Creates a task, queues it, and spawns a background worker that communicates
/// with the codex-server via WebSocket. Returns 202 with the task info.
pub async fn create_dispatch(
    State(state): State<AppState>,
    Json(req): Json<DispatchRequest>,
) -> Result<(StatusCode, Json<DispatchTask>), (StatusCode, String)> {
    if !state.config.codex.enabled {
        return Err((
            StatusCode::SERVICE_UNAVAILABLE,
            "Codex dispatch is not enabled. Set [codex] enabled = true in config.".into(),
        ));
    }

    let task = DispatchTask {
        task_id: uuid::Uuid::new_v4().to_string(),
        status: DispatchStatus::Queued,
        created_at: chrono::Utc::now(),
        description: req.description,
        branch: req.branch_name,
        pr_url: None,
    };

    {
        let mut tasks = state.dispatch_tasks.write().await;
        tasks.insert(task.task_id.clone(), task.clone());
    }

    // TODO: Spawn background worker that connects to codex-server via WS
    // and sends the task. For now, just queues it.
    // The worker would:
    // 1. Connect to state.config.codex.server_url via tokio-tungstenite
    // 2. Send a CreateSession + SendMessage
    // 3. Monitor progress, update dispatch_tasks status
    // 4. Broadcast WsEvent::DispatchStatus updates

    Ok((StatusCode::ACCEPTED, Json(task)))
}

/// GET /api/dispatch/:task_id/status — check dispatch task status.
pub async fn get_dispatch_status(
    State(state): State<AppState>,
    Path(task_id): Path<String>,
) -> Result<Json<DispatchTask>, (StatusCode, String)> {
    let tasks = state.dispatch_tasks.read().await;
    let task = tasks
        .get(&task_id)
        .ok_or((
            StatusCode::NOT_FOUND,
            format!("Dispatch task {} not found", task_id),
        ))?;

    Ok(Json(task.clone()))
}
