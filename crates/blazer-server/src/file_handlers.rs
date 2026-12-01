use std::sync::Arc;

use axum::{extract::State, http::StatusCode, response::IntoResponse, Json};
use blazer_core::SessionStore;

use super::sessions_dir;
use crate::AppState;

#[derive(serde::Deserialize)]
pub(crate) struct PublishArtifactRequest {
    source_path: String,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    move_source: Option<bool>,
}

pub(crate) async fn upload_files_handler(
    axum::extract::Path(session_id): axum::extract::Path<String>,
    State(state): State<Arc<AppState>>,
    multipart: axum::extract::Multipart,
) -> impl IntoResponse {
    let session_id = session_id.trim().to_string();
    if session_id.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(serde_json::json!({ "error": "session_id cannot be empty" })),
        );
    }

    let worktrees_dir = std::path::PathBuf::from(&state.config.storage.worktrees_dir);
    // Uploads land in — and are listed from — the pile of the project this
    // session belongs to. Resolved fresh here, never taken from the request.
    let project = crate::runner::project_scope_for_session(&state.config, session_id.trim());
    match crate::files::save_uploads(&worktrees_dir, &session_id, project.as_deref(), multipart)
        .await
    {
        Ok(result) => {
            if let Ok(mut store) =
                SessionStore::new_in_dir(sessions_dir(&state.config), &session_id)
            {
                let _ = crate::files::ensure_session_workspace(
                    &worktrees_dir,
                    &session_id,
                    project.as_deref(),
                )
                .await;
                for file in &result.files {
                    let _ = store.append(&blazer_core::SessionEntry::Attachment {
                        file_id: file.id.clone(),
                        original_name: file.original_name.clone(),
                        stored_path: file.absolute_path.clone(),
                        mime_type: file.mime_type.clone(),
                        kind: file.kind.clone(),
                        size_bytes: file.size_bytes,
                        preview: file.text_preview.clone(),
                        ts: chrono::Utc::now().to_rfc3339(),
                    });
                }
            }
            (StatusCode::OK, axum::Json(serde_json::json!(result)))
        }
        Err(error) => (
            StatusCode::BAD_REQUEST,
            axum::Json(serde_json::json!({ "error": error.to_string() })),
        ),
    }
}

pub(crate) async fn list_files_handler(
    axum::extract::Path(session_id): axum::extract::Path<String>,
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    let worktrees_dir = std::path::PathBuf::from(&state.config.storage.worktrees_dir);
    // Uploads land in — and are listed from — the pile of the project this
    // session belongs to. Resolved fresh here, never taken from the request.
    let project = crate::runner::project_scope_for_session(&state.config, session_id.trim());
    match crate::files::list_session_files(&worktrees_dir, session_id.trim(), project.as_deref())
        .await
    {
        Ok(files) => (
            StatusCode::OK,
            axum::Json(serde_json::json!({ "files": files })),
        ),
        Err(error) => (
            StatusCode::NOT_FOUND,
            axum::Json(serde_json::json!({ "error": error.to_string() })),
        ),
    }
}

pub(crate) async fn download_file_handler(
    axum::extract::Path((session_id, file_id)): axum::extract::Path<(String, String)>,
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    let worktrees_dir = std::path::PathBuf::from(&state.config.storage.worktrees_dir);
    // Uploads land in — and are listed from — the pile of the project this
    // session belongs to. Resolved fresh here, never taken from the request.
    let project = crate::runner::project_scope_for_session(&state.config, session_id.trim());
    match crate::files::load_session_file(
        &worktrees_dir,
        session_id.trim(),
        project.as_deref(),
        file_id.trim(),
    )
    .await
    {
        Ok(record) => match tokio::fs::read(&record.absolute_path).await {
            Ok(bytes) => {
                let headers = [
                    ("content-type", record.mime_type.as_str()),
                    (
                        "content-disposition",
                        &format!("inline; filename=\"{}\"", record.original_name),
                    ),
                ];
                (StatusCode::OK, headers, bytes).into_response()
            }
            Err(error) => (
                StatusCode::NOT_FOUND,
                axum::Json(serde_json::json!({ "error": error.to_string() })),
            )
                .into_response(),
        },
        Err(error) => (
            StatusCode::NOT_FOUND,
            axum::Json(serde_json::json!({ "error": error.to_string() })),
        )
            .into_response(),
    }
}

pub(crate) async fn list_artifacts_handler(
    axum::extract::Path(session_id): axum::extract::Path<String>,
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    let worktrees_dir = std::path::PathBuf::from(&state.config.storage.worktrees_dir);
    match crate::files::list_session_artifacts(&worktrees_dir, session_id.trim()).await {
        Ok(artifacts) => (
            StatusCode::OK,
            axum::Json(serde_json::json!({ "artifacts": artifacts })),
        ),
        Err(error) => (
            StatusCode::NOT_FOUND,
            axum::Json(serde_json::json!({ "error": error.to_string() })),
        ),
    }
}

pub(crate) async fn publish_artifact_handler(
    axum::extract::Path(session_id): axum::extract::Path<String>,
    State(state): State<Arc<AppState>>,
    Json(request): Json<PublishArtifactRequest>,
) -> impl IntoResponse {
    let session_id = session_id.trim().to_string();
    if session_id.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(serde_json::json!({ "error": "session_id cannot be empty" })),
        );
    }

    let worktrees_dir = std::path::PathBuf::from(&state.config.storage.worktrees_dir);
    // Uploads land in — and are listed from — the pile of the project this
    // session belongs to. Resolved fresh here, never taken from the request.
    let project = crate::runner::project_scope_for_session(&state.config, session_id.trim());
    match crate::files::publish_artifact(
        &worktrees_dir,
        &session_id,
        &request.source_path,
        request.label.as_deref(),
        request.move_source.unwrap_or(false),
    )
    .await
    {
        Ok(record) => {
            if let Ok(mut store) =
                SessionStore::new_in_dir(sessions_dir(&state.config), &session_id)
            {
                let _ = crate::files::ensure_session_workspace(
                    &worktrees_dir,
                    &session_id,
                    project.as_deref(),
                )
                .await;
                let _ = store.append(&blazer_core::SessionEntry::Artifact {
                    artifact_id: record.id.clone(),
                    original_name: record.original_name.clone(),
                    stored_path: record.absolute_path.clone(),
                    mime_type: record.mime_type.clone(),
                    kind: record.kind.clone(),
                    size_bytes: record.size_bytes,
                    preview: record.text_preview.clone(),
                    label: record.label.clone(),
                    publication_mode: Some(record.publication_mode.clone()),
                    ts: chrono::Utc::now().to_rfc3339(),
                });
            }
            (StatusCode::OK, axum::Json(serde_json::json!(record)))
        }
        Err(error) => (
            StatusCode::BAD_REQUEST,
            axum::Json(serde_json::json!({ "error": error.to_string() })),
        ),
    }
}

pub(crate) async fn download_artifact_handler(
    axum::extract::Path((session_id, artifact_id)): axum::extract::Path<(String, String)>,
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    let worktrees_dir = std::path::PathBuf::from(&state.config.storage.worktrees_dir);
    match crate::files::load_session_artifact(&worktrees_dir, session_id.trim(), artifact_id.trim())
        .await
    {
        Ok(record) => match tokio::fs::read(&record.absolute_path).await {
            Ok(bytes) => {
                // Download under the human label the agent chose (fallback:
                // stored name) — not the uuid-prefixed filename — but always
                // carrying the stored file's real extension so it doesn't land
                // as an extension-less file on Windows/macOS (bug 2026-07-12).
                let download_name = blazer_common::artifact_download_name(
                    record.label.as_deref(),
                    record.original_name.as_str(),
                );
                let headers = [
                    ("content-type", record.mime_type.as_str()),
                    (
                        "content-disposition",
                        &format!("inline; filename=\"{}\"", download_name),
                    ),
                ];
                (StatusCode::OK, headers, bytes).into_response()
            }
            Err(error) => (
                StatusCode::NOT_FOUND,
                axum::Json(serde_json::json!({ "error": error.to_string() })),
            )
                .into_response(),
        },
        Err(error) => (
            StatusCode::NOT_FOUND,
            axum::Json(serde_json::json!({ "error": error.to_string() })),
        )
            .into_response(),
    }
}

/// GET /api/assets — the manager's global view.
///
/// Loose sessions' uploads listed in full, and every project collapsed into one
/// summary row. The rows carry size and a newest-timestamp so the caller can sort
/// them into the same list as the loose files: touching a project lifts its row
/// without expanding it, and the global view stays short while still saying
/// openly that there is more inside.
pub(crate) async fn list_assets_handler(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let worktrees_dir = std::path::PathBuf::from(&state.config.storage.worktrees_dir);
    let sessions = sessions_dir(&state.config);

    let shared = crate::files::collect_shared_assets(&worktrees_dir)
        .await
        .unwrap_or_default();
    let chats = crate::files::collect_chat_assets(&worktrees_dir, &sessions)
        .await
        .unwrap_or_default();
    match crate::files::summarise_projects(&worktrees_dir, &sessions).await {
        Ok(projects) => (
            StatusCode::OK,
            axum::Json(serde_json::json!({
                "shared": { "files": shared },
                "projects": projects,
                "chats": chats,
            })),
        ),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            axum::Json(serde_json::json!({ "error": e.to_string() })),
        ),
    }
}

/// GET /api/assets/{slug} — drill into one project.
pub(crate) async fn list_project_assets_handler(
    axum::extract::Path(slug): axum::extract::Path<String>,
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    let worktrees_dir = std::path::PathBuf::from(&state.config.storage.worktrees_dir);
    let sessions = sessions_dir(&state.config);
    match crate::files::collect_project_assets(&worktrees_dir, &sessions, slug.trim()).await {
        Ok((files, artifacts)) => (
            StatusCode::OK,
            axum::Json(serde_json::json!({
                "slug": slug.trim(),
                "files": files,
                "artifacts": artifacts,
            })),
        ),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            axum::Json(serde_json::json!({ "error": e.to_string() })),
        ),
    }
}

#[derive(serde::Deserialize)]
pub(crate) struct AssetScopeQuery {
    /// Absent means the loose pile. A project slug scopes the lookup, and the
    /// scope is never inferred from the id: two piles may hold records with the
    /// same bytes, and guessing which one the caller meant is how you delete the
    /// wrong project's reference.
    #[serde(default)]
    project: Option<String>,
}

/// GET /api/assets/file/{file_id}/references — who is holding these bytes.
///
/// The manager asks this before confirming a delete. A delete whose consequences
/// you cannot see is one people either avoid or regret.
pub(crate) async fn asset_references_handler(
    axum::extract::Path(file_id): axum::extract::Path<String>,
    axum::extract::Query(scope): axum::extract::Query<AssetScopeQuery>,
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    let worktrees_dir = std::path::PathBuf::from(&state.config.storage.worktrees_dir);
    match crate::files::references_to_asset(
        &worktrees_dir,
        scope.project.as_deref(),
        file_id.trim(),
    )
    .await
    {
        Ok(references) => (
            StatusCode::OK,
            axum::Json(serde_json::json!({ "references": references })),
        ),
        Err(e) => (
            StatusCode::NOT_FOUND,
            axum::Json(serde_json::json!({ "error": e.to_string() })),
        ),
    }
}

/// DELETE /api/assets/file/{file_id} — drop one reference.
///
/// The bytes go only with the last one, so deleting from one session can never
/// break another that still points at the same blob.
pub(crate) async fn delete_asset_handler(
    axum::extract::Path(file_id): axum::extract::Path<String>,
    axum::extract::Query(scope): axum::extract::Query<AssetScopeQuery>,
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    let worktrees_dir = std::path::PathBuf::from(&state.config.storage.worktrees_dir);
    match crate::files::delete_asset_reference(
        &worktrees_dir,
        scope.project.as_deref(),
        file_id.trim(),
    )
    .await
    {
        Ok(outcome) => (StatusCode::OK, axum::Json(serde_json::json!(outcome))),
        Err(e) => (
            StatusCode::NOT_FOUND,
            axum::Json(serde_json::json!({ "error": e.to_string() })),
        ),
    }
}
