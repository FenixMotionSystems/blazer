use std::sync::Arc;

use axum::{
    extract::{Query, State},
    http::StatusCode,
    response::IntoResponse,
    Json,
};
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

/// The `Content-Disposition` both download endpoints send.
///
/// The name comes from the shared rule (`blazer_common::file_names`): the
/// human label with exactly one extension at the end, and an ASCII
/// `filename=` beside `filename*=UTF-8''…` (RFC 6266/5987) so no browser has
/// to invent a name out of bytes it cannot read. Before this, the header was
/// `filename="<label with raw UTF-8>"` — the name the server sent for the
/// 06-12 notebook could not be a quoted-string at all.
fn download_content_disposition(disposition: &str, label: Option<&str>, stored_name: &str) -> String {
    blazer_common::content_disposition(
        disposition,
        &blazer_common::artifact_download_name(label, stored_name),
    )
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
                // An upload keeps the name the person gave it; only the header
                // encoding is shared with the artifact download below.
                let disposition =
                    download_content_disposition("inline", None, record.original_name.as_str());
                let headers = [
                    ("content-type", record.mime_type.as_str()),
                    ("content-disposition", disposition.as_str()),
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

/// What was asked for: the path the tool reported, relative to the turn's own
/// folder (`assets/fenix.png`).
#[derive(serde::Deserialize)]
pub(crate) struct GeneratedMediaQuery {
    #[serde(default)]
    path: Option<String>,
}

/// Where a generation's bytes live: the session's own folders first and, when
/// the session runs in a runner workspace (the web chat), that workspace too —
/// its volume is shared into this container at the same path, so the file the
/// turn wrote is reachable here as well (lote 250). The workspace id never
/// comes from the client: it is the session's own binding, and the name is
/// checked inside it exactly as in the session's folders.
pub(crate) fn resolve_generated_media(
    worktrees_dir: &std::path::Path,
    session_id: &str,
    project: Option<&str>,
    relative: &str,
    runner_workspaces_root: &std::path::Path,
) -> anyhow::Result<std::path::PathBuf> {
    match crate::files::resolve_session_media(worktrees_dir, session_id, project, relative) {
        Ok(path) => Ok(path),
        Err(local_error) => {
            let Some(binding) = crate::runner::get_binding(worktrees_dir, session_id) else {
                return Err(local_error);
            };
            for workspace_id in [&binding.active, &binding.home] {
                let id = workspace_id.trim();
                if id.is_empty() {
                    continue;
                }
                if let Ok(path) =
                    crate::files::resolve_runner_media(runner_workspaces_root, id, relative)
                {
                    return Ok(path);
                }
            }
            Err(local_error)
        }
    }
}

/// The picture, video or sound a turn produced (lote 165).
///
/// Until now the web had no way to read it: the tool wrote the file and its
/// output carried `path:` lines that only the TUI, running on the same
/// machine, could open. The media card needs bytes, so this serves them — and
/// only them: the name is resolved inside the session's own folders by
/// `resolve_session_media`, which is where the traversal and type checks live.
pub(crate) async fn generated_media_handler(
    axum::extract::Path(session_id): axum::extract::Path<String>,
    Query(query): Query<GeneratedMediaQuery>,
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    let worktrees_dir = std::path::PathBuf::from(&state.config.storage.worktrees_dir);
    // The session's project is resolved server-side, never taken from the
    // client: it is one of the folders the name is allowed to point into.
    let project = crate::runner::project_scope_for_session(&state.config, session_id.trim());
    let Some(relative) = query.path.as_deref() else {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(serde_json::json!({ "error": "path is needed" })),
        )
            .into_response();
    };
    let path = match resolve_generated_media(
        &worktrees_dir,
        session_id.trim(),
        project.as_deref(),
        relative,
        &crate::runner::shared_workspaces_root(),
    ) {
        Ok(path) => path,
        Err(error) => {
            return (
                StatusCode::NOT_FOUND,
                axum::Json(serde_json::json!({ "error": error.to_string() })),
            )
                .into_response()
        }
    };
    let Some(mime) = crate::files::generated_media_mime(&path) else {
        return (
            StatusCode::NOT_FOUND,
            axum::Json(serde_json::json!({ "error": "not a media file" })),
        )
            .into_response();
    };
    match tokio::fs::read(&path).await {
        Ok(bytes) => {
            let disposition = path
                .file_name()
                .and_then(|name| name.to_str())
                .map(|name| download_content_disposition("inline", None, name))
                .unwrap_or_else(|| "inline".to_string());
            (
                StatusCode::OK,
                [
                    ("content-type", mime),
                    ("content-disposition", disposition.as_str()),
                    // A prompt or a seed can be re-run into a different file
                    // under the same name; a stale picture would be a lie.
                    ("cache-control", "no-store"),
                ],
                bytes,
            )
                .into_response()
        }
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
                // stored name) — not the uuid-prefixed filename — with exactly
                // one extension at the end, in a header every browser reads.
                let disposition = download_content_disposition(
                    "inline",
                    record.label.as_deref(),
                    record.original_name.as_str(),
                );
                let headers = [
                    ("content-type", record.mime_type.as_str()),
                    ("content-disposition", disposition.as_str()),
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
///
/// `files` and `artifacts` stay flat (that is what a delete acts on); `chats`
/// is the same project grouped by conversation, like the loose chats of
/// `/api/assets`, so the drill-in reads like the rest of the screen (02-12).
pub(crate) async fn list_project_assets_handler(
    axum::extract::Path(slug): axum::extract::Path<String>,
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    let worktrees_dir = std::path::PathBuf::from(&state.config.storage.worktrees_dir);
    let sessions = sessions_dir(&state.config);
    let chats = crate::files::collect_project_chat_assets(&worktrees_dir, &sessions, slug.trim())
        .await
        .unwrap_or_default();
    match crate::files::collect_project_assets(&worktrees_dir, &sessions, slug.trim()).await {
        Ok((files, artifacts)) => (
            StatusCode::OK,
            axum::Json(serde_json::json!({
                "slug": slug.trim(),
                "files": files,
                "artifacts": artifacts,
                "chats": chats,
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

#[cfg(test)]
mod project_chat_assets_tests {
    use super::*;
    use crate::project_root_tests::test_state_with_worktrees_dir;
    use axum::body::Body;
    use axum::routing::get;
    use axum::Router;
    use tower::ServiceExt;

    /// A file the person uploaded inside a project's chat.
    fn upload(base: &std::path::Path, project: Option<&str>, session: &str, id: &str, name: &str) {
        let pile = crate::files::project_assets_dir(base, project);
        std::fs::create_dir_all(&pile).unwrap();
        let stored = format!("{id}-{name}");
        std::fs::write(pile.join(&stored), b"png").unwrap();
        let record = serde_json::json!({
            "id": id,
            "sessionId": session,
            "originalName": name,
            "storedName": stored,
            "relativePath": format!("workspaces/{session}/assets/{stored}"),
            "absolutePath": pile.join(&stored).display().to_string(),
            "mimeType": "image/png",
            "kind": "image",
            "sizeBytes": 3,
            "createdAt": "2026-12-01T11:00:00Z",
            "textPreview": null,
            "parseStatus": "parsed",
            "contentSha256": "sha",
        });
        std::fs::write(pile.join(format!("{id}.json")), record.to_string()).unwrap();
    }

    /// What the model published inside a project's chat.
    fn published(base: &std::path::Path, session: &str, name: &str) {
        let dir = crate::files::artifacts_dir(base, session);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(format!("aaa-{name}")), "# listo\n").unwrap();
    }

    fn index(sessions: &std::path::Path) {
        std::fs::create_dir_all(sessions).unwrap();
        std::fs::write(
            sessions.join("index.json"),
            serde_json::json!([
                { "id": "chat-uno", "title": "Diseño del logo", "preview": null,
                  "project_dir": "viajes", "created_at": "2026-12-01T09:00:00Z",
                  "last_updated": "2026-12-01T10:00:00Z" },
                { "id": "chat-dos", "title": "Facturas", "preview": null,
                  "project_dir": "viajes", "created_at": "2026-12-01T09:30:00Z",
                  "last_updated": "2026-12-01T09:30:00Z" },
                { "id": "child", "title": "Subagente", "preview": null,
                  "project_dir": "viajes", "parent_session_id": "chat-uno",
                  "created_at": "2026-12-01T09:10:00Z",
                  "last_updated": "2026-12-01T09:10:00Z" },
                { "id": "suelto", "title": "Chat suelto", "preview": null,
                  "project_dir": null, "created_at": "2026-12-01T08:00:00Z",
                  "last_updated": "2026-12-01T08:00:00Z" }
            ])
            .to_string(),
        )
        .unwrap();
    }

    /// The drill-in of a project listed its files flat: the uploads and the
    /// artifacts of every conversation mixed, with the chat's own title nowhere.
    /// A loose chat has been grouped by conversation since lote 17; a chat inside
    /// a project has to read the same way (02-12).
    #[tokio::test]
    async fn the_project_view_groups_its_files_by_chat() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        let state = std::sync::Arc::new(test_state_with_worktrees_dir(base));
        let sessions = crate::sessions_dir(&state.config);
        index(&sessions);

        uploaded_in_project(base, "chat-uno");
        published(base, "chat-uno", "logo.png");
        uploaded_in_project(base, "chat-dos");
        // A loose chat's upload: it belongs to the loose pile, never here.
        upload(base, None, "suelto", "upl-suelto", "suelta.png");

        let app = Router::new()
            .route("/api/assets/project/{slug}", get(list_project_assets_handler))
            .with_state(state);
        let response = app
            .oneshot(
                axum::http::Request::get("/api/assets/project/viajes")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), 2 * 1024 * 1024)
            .await
            .unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();

        let chats = json["chats"].as_array().expect("the project's chats, grouped");
        let ids: Vec<&str> = chats
            .iter()
            .map(|chat| chat["sessionId"].as_str().unwrap())
            .collect();
        assert_eq!(ids.len(), 2, "one group per chat with files: {json}");
        assert!(ids.contains(&"chat-uno") && ids.contains(&"chat-dos"), "{ids:?}");
        assert!(
            !ids.contains(&"child"),
            "a subagent's artifacts belong to the chat that spawned it: {ids:?}"
        );
        assert!(
            !ids.contains(&"suelto"),
            "a loose chat is not this project's: {ids:?}"
        );

        let uno = chats
            .iter()
            .find(|chat| chat["sessionId"] == "chat-uno")
            .unwrap();
        assert_eq!(uno["title"], "Diseño del logo");
        let origins: Vec<&str> = uno["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["origin"].as_str().unwrap())
            .collect();
        assert!(origins.contains(&"model"), "the published one: {origins:?}");
        assert!(origins.contains(&"user"), "the uploaded one: {origins:?}");
        assert_eq!(
            uno["items"].as_array().unwrap().len(),
            2,
            "the file of chat-dos must not land in chat-uno: {uno}"
        );

        // The flat lists stay: they are what the person deletes by, and a chat
        // that no longer exists still has its uploads there.
        assert!(json["files"].as_array().is_some());
        assert!(json["artifacts"].as_array().is_some());
    }

    /// Lote 87, tarea 2 — the `@` picker offers the project the conversation is
    /// in and nothing else: «otros proyectos» disappear from the selector, as
    /// The maintainer decided on 04-12. The library page keeps asking for everything,
    /// because browsing the whole server is what a page is for.
    #[tokio::test]
    async fn the_picker_asks_for_one_project_and_gets_only_that_one() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        let state = std::sync::Arc::new(test_state_with_worktrees_dir(base));
        let sessions = crate::sessions_dir(&state.config);
        index(&sessions);
        // A second project, so «another project» is a project and not just the
        // loose pile: its chat must not show up in `viajes`' picker either.
        let index_path = sessions.join("index.json");
        let mut entries: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&index_path).unwrap()).unwrap();
        entries.as_array_mut().unwrap().push(serde_json::json!({
            "id": "coche-chat", "title": "Presupuesto coche", "preview": null,
            "project_dir": "coche", "created_at": "2026-12-01T07:00:00Z",
            "last_updated": "2026-12-01T07:00:00Z"
        }));
        std::fs::write(&index_path, entries.to_string()).unwrap();
        upload(base, Some("coche"), "coche-chat", "upl-coche", "factura.png");
        uploaded_in_project(base, "chat-uno");
        upload(base, None, "suelto", "upl-suelto", "suelta.png");

        let app = Router::new()
            .route("/api/library", get(list_library_handler))
            .with_state(state);

        let ids_for = |app: axum::Router, uri: &'static str| async move {
            let response = app
                .oneshot(axum::http::Request::get(uri).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK, "{uri}");
            let body = axum::body::to_bytes(response.into_body(), 2 * 1024 * 1024)
                .await
                .unwrap();
            let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
            json["chats"]
                .as_array()
                .unwrap()
                .iter()
                .map(|chat| chat["sessionId"].as_str().unwrap().to_string())
                .collect::<Vec<String>>()
        };

        let one_project = ids_for(app.clone(), "/api/library?project=viajes").await;
        assert!(one_project.contains(&"chat-uno".to_string()), "{one_project:?}");
        assert!(
            !one_project.contains(&"suelto".to_string()),
            "a loose chat is not this project's: {one_project:?}"
        );
        assert!(
            !one_project.contains(&"coche-chat".to_string()),
            "another project must not appear in this one's picker: {one_project:?}"
        );
        assert!(
            one_project.iter().all(|id| id != "coche-chat"),
            "{one_project:?}"
        );

        // And the other way round: the other project's own ask is the other
        // project's library.
        let the_other = ids_for(app.clone(), "/api/library?project=coche").await;
        assert_eq!(the_other, ["coche-chat"], "each project its own: {the_other:?}");

        // A chat with no project asks for the loose ones and gets those only.
        let loose = ids_for(app.clone(), "/api/library?project=").await;
        assert_eq!(loose, ["suelto"], "the loose chat is the loose library");

        // No `project` at all: the library page's own view, everything with a
        // label saying where it lives.
        let everything = ids_for(app, "/api/library").await;
        assert!(everything.len() >= 2, "{everything:?}");
        assert!(everything.contains(&"suelto".to_string()), "{everything:?}");
    }

    /// A project name that could walk out of its folder is refused, not
    /// filtered into something else.
    #[tokio::test]
    async fn a_project_the_server_cannot_address_is_a_bad_request() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        let state = std::sync::Arc::new(test_state_with_worktrees_dir(base));
        let sessions = crate::sessions_dir(&state.config);
        index(&sessions);

        let app = Router::new()
            .route("/api/library", get(list_library_handler))
            .with_state(state);
        for uri in ["/api/library?project=../fuera", "/api/library?project=a/b"] {
            let response = app
                .clone()
                .oneshot(axum::http::Request::get(uri).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{uri}");
        }
    }

    fn uploaded_in_project(base: &std::path::Path, session: &str) {
        let id = format!("upl-{session}");
        upload(base, Some("viajes"), session, &id, "foto.png");
    }
}

/// What `GET /api/library` may ask for. `project` is the project the `@` picker
/// is in; `Some("")` is a conversation with no project, and no `project` at all
/// is the library page asking for everything.
#[derive(serde::Deserialize)]
pub(crate) struct LibraryQuery {
    #[serde(default)]
    project: Option<String>,
}

/// GET /api/library — every conversation with something to its name.
///
/// One list, each group saying which project it is in, so the `@` picker and
/// the library page can show the two tabs and the sessions without walking
/// projects one by one from the browser (03-12).
///
/// `?project=<slug>` narrows it to that project's chats — the conversations of
/// every folder bound to it — and `?project=` to the ones with no project: the
/// picker offers what is in front of the person and nothing else (lote 87).
pub(crate) async fn list_library_handler(
    State(state): State<Arc<AppState>>,
    Query(query): Query<LibraryQuery>,
) -> impl IntoResponse {
    let worktrees_dir = std::path::PathBuf::from(&state.config.storage.worktrees_dir);
    let sessions = sessions_dir(&state.config);
    let scope = match query.project.as_deref() {
        None => crate::files::Scope::All,
        Some("") => crate::files::Scope::Loose,
        Some(slug) if crate::sync::is_safe_slug(slug) => crate::files::Scope::Project(slug),
        Some(slug) => {
            return (
                StatusCode::BAD_REQUEST,
                axum::Json(serde_json::json!({
                    "error": format!("invalid project slug: {slug}"),
                })),
            );
        }
    };
    match crate::files::collect_library_chats(&worktrees_dir, &sessions, scope).await {
        Ok(chats) => (
            StatusCode::OK,
            axum::Json(serde_json::json!({ "chats": chats })),
        ),
        Err(error) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            axum::Json(serde_json::json!({ "error": error.to_string() })),
        ),
    }
}

#[derive(serde::Deserialize)]
pub(crate) struct AdoptAttachmentRequest {
    /// `user` for an upload, `model` for something an agent published.
    origin: String,
    source_session_id: String,
    item_id: String,
}

/// POST /api/attachments/adopt/{session_id} — attach a library item to this
/// chat without uploading it again.
///
/// The person picked something they already have. The server copies it into
/// this chat's scope (deduplicated by content) and records it in the transcript,
/// so from that moment it is an ordinary attachment of this conversation: the
/// same note, the same tools, no new bytes from the browser.
pub(crate) async fn adopt_attachment_handler(
    axum::extract::Path(session_id): axum::extract::Path<String>,
    State(state): State<Arc<AppState>>,
    Json(request): Json<AdoptAttachmentRequest>,
) -> impl IntoResponse {
    let session_id = session_id.trim().to_string();
    if session_id.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(serde_json::json!({ "error": "session_id cannot be empty" })),
        );
    }
    let worktrees_dir = std::path::PathBuf::from(&state.config.storage.worktrees_dir);
    // The target's scope, resolved here and never taken from the request: an
    // attachment has to land in the pile this chat reads from.
    let project = crate::runner::project_scope_for_session(&state.config, &session_id);
    match crate::files::adopt_asset_as_attachment(
        &worktrees_dir,
        &sessions_dir(&state.config),
        &session_id,
        project.as_deref(),
        request.origin.trim(),
        request.source_session_id.trim(),
        request.item_id.trim(),
    )
    .await
    {
        Ok(file) => {
            if let Ok(mut store) =
                SessionStore::new_in_dir(sessions_dir(&state.config), &session_id)
            {
                let _ = crate::files::ensure_session_workspace(
                    &worktrees_dir,
                    &session_id,
                    project.as_deref(),
                )
                .await;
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
            (StatusCode::OK, axum::Json(serde_json::json!(file)))
        }
        Err(error) => (
            StatusCode::BAD_REQUEST,
            axum::Json(serde_json::json!({ "error": error.to_string() })),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The live 06-12 case, verbatim: the label the agent published and the
    // stored name the server wrote for it before this fix.
    const LABEL: &str = "M11_EC_ejercicio_LLM_alumno.ipynb (Opción B, validado en simulación)";
    const STORED: &str =
        "3f1c2a90-M11_EC_ejercicio_LLM_alumno.ipynb__Opci_n_B__validado_en_simulaci_n_";

    /// The whole header, byte for byte, for the download Chromium saved as
    /// `…simulación).ipynb__Opci_n_B__validado_en_simulaci_n_`: one extension
    /// at the end, the UTF-8 name in `filename*`, an ASCII fallback beside it.
    #[test]
    fn an_artifact_download_names_the_file_once_and_encodes_the_utf8_name() {
        assert_eq!(
            download_content_disposition("inline", Some(LABEL), STORED),
            concat!(
                "inline; filename=\"M11_EC_ejercicio_LLM_alumno (Opcion B, validado en simulacion).ipynb\"; ",
                "filename*=UTF-8''M11_EC_ejercicio_LLM_alumno%20%28Opci%C3%B3n%20B%2C%20",
                "validado%20en%20simulaci%C3%B3n%29.ipynb",
            ),
        );
    }

    /// The same after the fix has written the stored name: the header does not
    /// change, so old and new artifacts download under the same name.
    #[test]
    fn the_header_is_the_same_whatever_shape_the_stored_name_has() {
        assert_eq!(
            download_content_disposition("inline", Some(LABEL), STORED),
            download_content_disposition(
                "inline",
                Some(LABEL),
                "3f1c2a90-M11_EC_ejercicio_LLM_alumno_Opción_B_validado_en_simulación.ipynb",
            ),
        );
    }

    /// An upload downloads as the name the person gave it — and that name can
    /// carry accents too, which the header has to survive.
    #[test]
    fn an_upload_download_encodes_its_non_ascii_name() {
        assert_eq!(
            download_content_disposition("inline", None, "Presupuesto año 2026.pdf"),
            concat!(
                "inline; filename=\"Presupuesto ano 2026.pdf\"; ",
                "filename*=UTF-8''Presupuesto%20a%C3%B1o%202026.pdf",
            ),
        );
    }

    #[test]
    fn a_plain_ascii_download_keeps_the_header_it_always_had() {
        assert_eq!(
            download_content_disposition("inline", None, "informe-2026.pdf"),
            "inline; filename=\"informe-2026.pdf\"",
        );
    }

    /// The media card asks with the `path:` the tool printed and gets the bytes
    /// back with the type a browser can paint; a name that is not there is a
    /// 404 with a reason, never an empty 200.
    #[tokio::test]
    async fn the_generated_media_route_answers_with_the_file_it_names() {
        let dir = tempfile::tempdir().unwrap();
        let state = std::sync::Arc::new(crate::project_root_tests::test_state_with_worktrees_dir(
            dir.path(),
        ));
        let assets = crate::files::session_workspace_dir(dir.path(), "chat-9").join("assets");
        std::fs::create_dir_all(&assets).unwrap();
        std::fs::write(assets.join("fenix.png"), b"\x89PNG\r\n\x1a\nfake").unwrap();

        let found = generated_media_handler(
            axum::extract::Path("chat-9".to_string()),
            Query(GeneratedMediaQuery {
                path: Some("assets/fenix.png".into()),
            }),
            State(state.clone()),
        )
        .await
        .into_response();
        assert_eq!(found.status(), StatusCode::OK);
        assert_eq!(found.headers().get("content-type").unwrap(), "image/png");
        assert_eq!(found.headers().get("cache-control").unwrap(), "no-store");
        let body = axum::body::to_bytes(found.into_body(), 4096).await.unwrap();
        assert!(body.starts_with(b"\x89PNG"));

        let missing = generated_media_handler(
            axum::extract::Path("chat-9".to_string()),
            Query(GeneratedMediaQuery {
                path: Some("assets/otra.png".into()),
            }),
            State(state),
        )
        .await
        .into_response();
        assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    }

    /// Lote 250: the web chat's turn writes in the runner's workspace (a
    /// volume shared into this container at the same path), so when the
    /// session's own folders have no such file the media route looks in the
    /// workspace the session is bound to — and nowhere else.
    #[test]
    fn media_resolution_falls_back_to_the_sessions_bound_runner_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let worktrees = dir.path().join("worktrees");
        let runner_root = dir.path().join("workspaces");
        std::fs::create_dir_all(&worktrees).unwrap();
        std::fs::write(
            worktrees.join("runner-session-bindings.json"),
            r#"{"chat-1": {"home": "ws-1", "active": "ws-1"}}"#,
        )
        .unwrap();
        let media = runner_root.join("ws-1").join("media");
        std::fs::create_dir_all(&media).unwrap();
        std::fs::write(media.join("fenix.png"), b"png").unwrap();
        // Another workspace's file must never be served to this session.
        let other = runner_root.join("ws-2");
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(other.join("secreto.png"), b"png").unwrap();

        let found =
            resolve_generated_media(&worktrees, "chat-1", None, "media/fenix.png", &runner_root)
                .expect("the picture in the session's own runner workspace");
        assert_eq!(found.file_name().unwrap(), "fenix.png");

        // A session with no binding gets nothing from the runner root.
        assert!(
            resolve_generated_media(&worktrees, "chat-2", None, "media/fenix.png", &runner_root)
                .is_err()
        );
        // The name may not climb into another workspace, relative or absolute.
        assert!(
            resolve_generated_media(&worktrees, "chat-1", None, "../ws-2/secreto.png", &runner_root)
                .is_err()
        );
        assert!(resolve_generated_media(
            &worktrees,
            "chat-1",
            None,
            other.join("secreto.png").to_str().unwrap(),
            &runner_root,
        )
        .is_err());
    }

    /// The session's own folders come first: a name that resolves in both
    /// places is the session folder's file, not the runner's.
    #[test]
    fn media_resolution_prefers_the_sessions_own_folders() {
        let dir = tempfile::tempdir().unwrap();
        let worktrees = dir.path().join("worktrees");
        let runner_root = dir.path().join("workspaces");
        std::fs::create_dir_all(&worktrees).unwrap();
        std::fs::write(
            worktrees.join("runner-session-bindings.json"),
            r#"{"chat-1": {"home": "ws-1", "active": "ws-1"}}"#,
        )
        .unwrap();
        let local = crate::files::session_workspace_dir(&worktrees, "chat-1").join("assets");
        std::fs::create_dir_all(&local).unwrap();
        std::fs::write(local.join("fenix.png"), b"local").unwrap();
        let media = runner_root.join("ws-1").join("assets");
        std::fs::create_dir_all(&media).unwrap();
        std::fs::write(media.join("fenix.png"), b"runner").unwrap();

        let found =
            resolve_generated_media(&worktrees, "chat-1", None, "assets/fenix.png", &runner_root)
                .expect("a file that exists in both places");
        assert_eq!(found.parent().unwrap(), std::fs::canonicalize(&local).unwrap());
    }

    /// A reaped active workspace falls back to the session's home, and the
    /// legacy flat binding shape keeps working.
    #[test]
    fn media_resolution_tries_the_home_workspace_and_the_legacy_binding() {
        let dir = tempfile::tempdir().unwrap();
        let worktrees = dir.path().join("worktrees");
        let runner_root = dir.path().join("workspaces");
        std::fs::create_dir_all(&worktrees).unwrap();
        std::fs::write(
            worktrees.join("runner-session-bindings.json"),
            r#"{"chat-1": {"home": "ws-1", "active": "ws-gone"}, "chat-2": "ws-1"}"#,
        )
        .unwrap();
        let media = runner_root.join("ws-1").join("media");
        std::fs::create_dir_all(&media).unwrap();
        std::fs::write(media.join("fenix.png"), b"png").unwrap();

        for session in ["chat-1", "chat-2"] {
            let found = resolve_generated_media(
                &worktrees,
                session,
                None,
                "media/fenix.png",
                &runner_root,
            )
            .unwrap_or_else(|e| panic!("{session} should resolve through its binding: {e}"));
            assert_eq!(found.file_name().unwrap(), "fenix.png");
        }
    }
}
