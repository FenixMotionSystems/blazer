use crate::{clone, exec, workspace::{Kind, Store}};
use axum::{extract::{Path, State}, http::StatusCode, Json};
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Deserialize)]
pub struct CreateReq {
    pub name: Option<String>,
    #[serde(default = "ephemeral")] pub kind: Kind,
    /// Optional workspace template id (see `GET /profiles`).
    pub profile: Option<String>,
}
fn ephemeral() -> Kind { Kind::Ephemeral }

pub async fn list_workspaces(State(store): State<Store>) -> Json<serde_json::Value> {
    Json(json!({ "workspaces": store.list().unwrap_or_default() }))
}

/// The catalog of workspace templates the runner ships.
pub async fn list_profiles() -> Json<serde_json::Value> {
    Json(json!({ "profiles": crate::profiles::PROFILES }))
}

/// Heavy/specialised toolchains offered as ephemeral build recipes (not baked).
pub async fn list_recipes() -> Json<serde_json::Value> {
    Json(json!({ "recipes": crate::recipes::RECIPES }))
}

pub async fn create_workspace(State(store): State<Store>, Json(req): Json<CreateReq>) -> impl axum::response::IntoResponse {
    // A named profile must exist in the catalog — reject typos loudly rather than
    // silently creating a workspace with no guidance.
    if let Some(p) = req.profile.as_deref() {
        if crate::profiles::lookup(p).is_none() {
            return (StatusCode::BAD_REQUEST, Json(json!({"error": format!("unknown profile '{p}'")})));
        }
    }
    match store.create(req.name, req.kind, req.profile) {
        Ok(meta) => (StatusCode::OK, Json(json!(meta))),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": e.to_string()}))),
    }
}

pub async fn delete_workspace(State(store): State<Store>, Path(id): Path<String>) -> impl axum::response::IntoResponse {
    match store.delete(&id) {
        Ok(()) => (StatusCode::OK, Json(json!({"deleted": id}))),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": e.to_string()}))),
    }
}

/// Suggest consolidating look-alike ephemeral workspaces into one kept workspace.
pub async fn consolidation_suggestions(
    State(store): State<Store>,
) -> impl axum::response::IntoResponse {
    match store.consolidation_suggestions(2) {
        Ok(clusters) => {
            let body: Vec<Value> = clusters
                .into_iter()
                .map(|(profile, ids)| json!({ "profile": profile, "workspaceIds": ids }))
                .collect();
            (StatusCode::OK, Json(json!({ "clusters": body })))
        }
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": e.to_string() })),
        ),
    }
}

/// Read the workspace's living skill doc (`WORKSPACE.md`).
pub async fn get_workspace_doc(
    State(store): State<Store>,
    Path(id): Path<String>,
) -> impl axum::response::IntoResponse {
    match store.read_doc(&id) {
        Ok(doc) => (StatusCode::OK, Json(json!({ "doc": doc }))),
        Err(e) => (StatusCode::NOT_FOUND, Json(json!({ "error": e.to_string() }))),
    }
}

#[derive(Deserialize)]
pub struct PersistReq { pub name: Option<String> }

/// Promote an ephemeral workspace to persistent (stops being garbage-collected).
pub async fn persist_workspace(
    State(store): State<Store>,
    Path(id): Path<String>,
    Json(req): Json<PersistReq>,
) -> impl axum::response::IntoResponse {
    match store.promote(&id, req.name) {
        Ok(meta) => (StatusCode::OK, Json(json!(meta))),
        Err(e) => (StatusCode::NOT_FOUND, Json(json!({"error": e.to_string()}))),
    }
}

#[derive(Deserialize)]
pub struct CloneReq { pub workspace_id: String, pub repo_url: String }

pub async fn clone_repo(State(store): State<Store>, Json(req): Json<CloneReq>) -> impl axum::response::IntoResponse {
    let manifest = match store.manifest(&req.workspace_id) {
        Ok(m) => m, Err(e) => return (StatusCode::NOT_FOUND, Json(json!({"error": e.to_string()}))),
    };
    let store2 = store.clone(); let id = req.workspace_id.clone();
    let res = tokio::task::spawn_blocking(move || clone::clone(&manifest, &req.repo_url)).await.unwrap();
    let _ = store2.touch(&id);
    match res {
        Ok(name) => (StatusCode::OK, Json(json!({"cloned": name}))),
        Err(e) => (StatusCode::BAD_GATEWAY, Json(json!({"error": e.to_string()}))),
    }
}

#[derive(Deserialize)]
pub struct ExecReq {
    pub workspace_id: String,
    pub command: String,
    #[serde(default = "general")] pub profile: String,
    pub cwd: Option<String>,
}
fn general() -> String { "general".into() }

pub async fn exec(State(store): State<Store>, Json(req): Json<ExecReq>) -> impl axum::response::IntoResponse {
    let manifest = match store.manifest(&req.workspace_id) {
        Ok(m) => m, Err(e) => return (StatusCode::NOT_FOUND, Json(json!({"error": e.to_string()}))),
    };
    // cwd defaults to scratch; if provided it MUST stay within the workspace.
    let cwd = match &req.cwd {
        Some(c) => {
            let candidate = manifest.workspace_root.join(c);
            if !blazer_common::sandbox::path_is_within(&candidate, &manifest.workspace_root) {
                return (StatusCode::BAD_REQUEST, Json(json!({"error":"cwd escapes workspace"})));
            }
            candidate
        }
        None => manifest.scratch_dir.clone(),
    };
    let store2 = store.clone(); let id = req.workspace_id.clone();
    let res = tokio::task::spawn_blocking(move || exec::run(&manifest, &req.profile, &req.command, &cwd)).await.unwrap();
    let _ = store2.touch(&id);
    match res {
        Ok(o) => (StatusCode::OK, Json(json!({
            "stdout": o.stdout, "stderr": o.stderr, "exit_code": o.exit_code,
        }))),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": e.to_string()}))),
    }
}
