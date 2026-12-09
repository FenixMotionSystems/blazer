use crate::{
    clone, exec,
    workspace::{Kind, Store},
};
use axum::{
    extract::{Path, Query, State},
    http::{header, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use blazer_common::remote_sign::Coauthor;
use blazer_common::sandbox::{path_is_within, WorkspaceManifest};
use serde::Deserialize;
use serde_json::{json, Value};
use std::path::Path as FsPath;

#[derive(Deserialize)]
pub struct CreateReq {
    pub name: Option<String>,
    #[serde(default = "ephemeral")]
    pub kind: Kind,
    /// Optional workspace template id (see `GET /profiles`).
    pub profile: Option<String>,
    /// Opaque scope token supplied by the server.
    #[serde(default)]
    pub owner_scope: Option<String>,
}
fn ephemeral() -> Kind {
    Kind::Ephemeral
}

pub async fn list_workspaces(State(store): State<Store>) -> Json<serde_json::Value> {
    Json(json!({
        "workspaces": store.list().unwrap_or_default(),
        // Ids currently running a command, so callers can show an "executing" status.
        "busy": store.busy_ids(),
    }))
}

/// The catalog of workspace templates the runner ships.
pub async fn list_profiles() -> Json<serde_json::Value> {
    Json(json!({ "profiles": crate::profiles::PROFILES }))
}

/// Heavy/specialised toolchains offered as ephemeral build recipes (not baked).
pub async fn list_recipes() -> Json<serde_json::Value> {
    Json(json!({ "recipes": crate::recipes::RECIPES }))
}

pub async fn create_workspace(
    State(store): State<Store>,
    Json(req): Json<CreateReq>,
) -> impl axum::response::IntoResponse {
    // A named profile must exist in the catalog — reject typos loudly rather than
    // silently creating a workspace with no guidance.
    if let Some(p) = req.profile.as_deref() {
        if crate::profiles::lookup(p).is_none() {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"error": format!("unknown profile '{p}'")})),
            );
        }
    }
    match store.create_with_scope(req.name, req.kind, req.profile, req.owner_scope) {
        Ok(meta) => (StatusCode::OK, Json(json!(meta))),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"error": e.to_string()})),
        ),
    }
}

pub async fn delete_workspace(
    State(store): State<Store>,
    Path(id): Path<String>,
) -> impl axum::response::IntoResponse {
    match store.delete(&id) {
        Ok(()) => (StatusCode::OK, Json(json!({"deleted": id}))),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"error": e.to_string()})),
        ),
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
        Err(e) => (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": e.to_string() })),
        ),
    }
}

#[derive(Deserialize)]
pub struct PersistReq {
    pub name: Option<String>,
    /// Opaque scope supplied by the server. The runner stores it without
    /// interpreting it.
    #[serde(default)]
    pub owner_scope: Option<String>,
}

#[derive(Deserialize)]
pub struct SetProfileReq {
    pub profile: String,
}

/// Re-profile an existing workspace in place: updates `meta.profile` and re-seeds
/// WORKSPACE.md (preserving the agent's accumulated notes). Used by blazer-server
/// when a session's intent turns out to be document/PDF work after the workspace
/// was already created with the default profile.
pub async fn set_workspace_profile(
    State(store): State<Store>,
    Path(id): Path<String>,
    Json(req): Json<SetProfileReq>,
) -> impl axum::response::IntoResponse {
    if crate::profiles::lookup(&req.profile).is_none() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": format!("unknown profile '{}'", req.profile)})),
        );
    }
    match store.set_profile(&id, &req.profile) {
        Ok(meta) => (StatusCode::OK, Json(json!(meta))),
        Err(e) => (StatusCode::NOT_FOUND, Json(json!({"error": e.to_string()}))),
    }
}

/// Promote an ephemeral workspace to persistent (stops being garbage-collected).
pub async fn persist_workspace(
    State(store): State<Store>,
    Path(id): Path<String>,
    Json(req): Json<PersistReq>,
) -> impl axum::response::IntoResponse {
    match store.promote_with_scope(&id, req.name, req.owner_scope) {
        Ok(meta) => (StatusCode::OK, Json(json!(meta))),
        Err(e) => (StatusCode::NOT_FOUND, Json(json!({"error": e.to_string()}))),
    }
}

#[derive(Deserialize)]
pub struct CloneReq {
    pub workspace_id: String,
    pub repo_url: String,
    /// Optional GitHub token for cloning PRIVATE repos. Injected as an HTTP Basic
    /// `extraHeader` (x-access-token), never embedded in the URL or persisted.
    #[serde(default)]
    pub token: Option<String>,
    /// Optional branch to clone (shallow `-b <branch>`). None = default branch.
    #[serde(default)]
    pub branch: Option<String>,
    /// The person to credit as co-author of the commits made in the clone.
    /// The repo is prepared for them (git config + a `prepare-commit-msg`
    /// hook), so it holds whichever tool writes the commit — see
    /// `blazer_common::remote_sign`.
    #[serde(default)]
    pub coauthor: Option<Coauthor>,
}

pub async fn clone_repo(
    State(store): State<Store>,
    Json(req): Json<CloneReq>,
) -> impl axum::response::IntoResponse {
    let manifest = match store.manifest(&req.workspace_id) {
        Ok(m) => m,
        Err(e) => return (StatusCode::NOT_FOUND, Json(json!({"error": e.to_string()}))),
    };
    let store2 = store.clone();
    let id = req.workspace_id.clone();
    let res = match tokio::task::spawn_blocking(move || {
        clone::clone(
            &manifest,
            &req.repo_url,
            req.token.as_deref(),
            req.branch.as_deref(),
            req.coauthor.as_ref(),
        )
    })
    .await
    {
        Ok(r) => r,
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({"error": format!("clone task failed: {e}")})),
            )
        }
    };
    let _ = store2.touch(&id);
    match res {
        Ok(outcome) => (
            StatusCode::OK,
            Json(json!({"cloned": outcome.name, "updated": outcome.updated})),
        ),
        Err(e) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({"error": e.to_string()})),
        ),
    }
}

/// The `/exec` answer: what the command printed, plus the two facts the caller
/// cannot see for itself. The server (blazer-core) has no access to this disk,
/// so a `scratch/scratch/` folder created by the run is reported from here; and
/// the caps live in this process's cgroup, so which one stopped the command —
/// and how much it was allowed — comes back here too.
fn exec_payload(o: exec::ExecOutput) -> Value {
    json!({
        "stdout": o.stdout,
        "stderr": o.stderr,
        "exit_code": o.exit_code,
        "timed_out": o.timed_out,
        "nested_scratch": o.nested_scratch,
        // "memory" / "processes" when a cap killed it, null otherwise.
        "limit_exceeded": o.limit_hit.map(|hit| hit.as_str()),
        "memory_cap_bytes": o.memory_cap_bytes,
        "process_cap": o.process_cap,
        // The OOM watchdog killed it: not a cap of its own, a different fact.
        "killed_by_watchdog": o.killed_by_watchdog,
        // "cgroup" / "rlimits": how those caps were enforced, so a machine that
        // delegates no cgroup is visible instead of silently weaker (lote 92).
        "caps_enforced_by": o.enforced_by,
    })
}

/// How much of one stream the answer carries before the rest is left in a file.
///
/// The same number on both sides: blazer-core cuts its preview at 4 000
/// characters, and anything longer than that is written to `logs/` here so the
/// model can read it in chunks instead of running the command again (lote 148:
/// five passes of the same script to see a 340-line dump, because the cut had
/// nowhere to go).
pub const PREVIEW_CHARS: usize = 4_000;

/// Write `stream` into the workspace's `logs/` when it is longer than the
/// preview, and answer its workspace-relative path (`logs/…`), which is what
/// the other side can open.
fn spill_if_long(logs_dir: &FsPath, name: &str, stream: &str) -> Option<String> {
    if stream.chars().count() <= PREVIEW_CHARS {
        return None;
    }
    std::fs::create_dir_all(logs_dir).ok()?;
    let stamp = chrono::Utc::now().format("%Y%m%d-%H%M%S");
    let file_name = format!("exec-{stamp}-{name}.log");
    std::fs::write(logs_dir.join(&file_name), stream).ok()?;
    Some(format!("logs/{file_name}"))
}

#[derive(Deserialize)]
pub struct ExecReq {
    pub workspace_id: String,
    pub command: String,
    #[serde(default = "general")]
    pub profile: String,
    pub cwd: Option<String>,
    /// Wall-clock budget in milliseconds. The model's `timeout_ms`, resolved
    /// by the client (default 120000, cap 600000); when absent the runner
    /// falls back to its own default.
    pub timeout_ms: Option<u64>,
}
fn general() -> String {
    "general".into()
}

pub async fn exec(
    State(store): State<Store>,
    Json(req): Json<ExecReq>,
) -> impl axum::response::IntoResponse {
    let manifest = match store.manifest(&req.workspace_id) {
        Ok(m) => m,
        Err(e) => return (StatusCode::NOT_FOUND, Json(json!({"error": e.to_string()}))),
    };
    // cwd defaults to scratch; if provided it MUST stay within the workspace.
    let cwd = match &req.cwd {
        Some(c) => {
            let candidate = manifest.workspace_root.join(c);
            if !blazer_common::sandbox::path_is_within(&candidate, &manifest.workspace_root) {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({"error":"cwd escapes workspace"})),
                );
            }
            candidate
        }
        None => manifest.scratch_dir.clone(),
    };
    let store2 = store.clone();
    let id = req.workspace_id.clone();
    // The logs folder outlives the closure that moves the manifest.
    let logs_dir = manifest.logs_dir.clone();
    let attachments_dir = manifest.attachments_dir.display().to_string();
    // Flag the workspace as executing for the duration of the command so other
    // sessions see a live "executing" status; cleared even if the task fails.
    store.mark_busy(&id);
    // What the client asked for wins, rounded up to whole seconds — but never
    // above the operator's own ceiling, which is what makes it a bound: the
    // model's own budget (up to 600 s) cannot raise a limit the person running
    // this runner chose. With no `timeout_ms`, the command runs on the
    // runner's default, as before.
    let timeout_secs =
        exec::resolve_exec_timeout_secs(req.timeout_ms, exec::exec_timeout_ceiling());
    let res = match timeout_secs {
        Some(timeout_secs) => {
            tokio::task::spawn_blocking(move || {
                exec::run_with_timeout(&manifest, &req.profile, &req.command, &cwd, timeout_secs)
            })
            .await
        }
        None => {
            tokio::task::spawn_blocking(move || {
                exec::run(&manifest, &req.profile, &req.command, &cwd)
            })
            .await
        }
    };
    let res = match res {
        Ok(r) => r,
        Err(e) => {
            store.mark_idle(&id);
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({"error": format!("exec task failed: {e}")})),
            );
        }
    };
    store.mark_idle(&id);
    let _ = store2.touch(&id);
    match res {
        Ok(o) => {
            // What does not fit in the preview is kept in the workspace, where
            // the model can read it in chunks (`read_file` with `offset` and
            // `limit`) instead of re-running the command to page through a cut
            // (lote 148).
            let stdout_file = spill_if_long(&logs_dir, "stdout", &o.stdout);
            let stderr_file = spill_if_long(&logs_dir, "stderr", &o.stderr);
            let stdout_chars = o.stdout.chars().count();
            let stderr_chars = o.stderr.chars().count();
            let mut answer = exec_payload(o);
            answer["stdout_file"] = json!(stdout_file);
            answer["stderr_file"] = json!(stderr_file);
            answer["stdout_chars"] = json!(stdout_chars);
            answer["attachments_dir"] = json!(attachments_dir);
            answer["stderr_chars"] = json!(stderr_chars);
            (StatusCode::OK, Json(answer))
        }
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"error": e.to_string()})),
        ),
    }
}

/// Write `bytes` into the workspace's attachments/ under a SANITISED file name.
/// The name is basename-only and must resolve inside attachments_dir (no traversal).
pub fn write_attachment(
    manifest: &WorkspaceManifest,
    file_name: &str,
    bytes: &[u8],
) -> std::io::Result<std::path::PathBuf> {
    let base = std::path::Path::new(file_name)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|n| !n.is_empty() && n != "." && n != "..")
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "bad file name"))?;
    std::fs::create_dir_all(&manifest.attachments_dir)?;
    let dest = manifest.attachments_dir.join(&base);
    if !path_is_within(&dest, &manifest.attachments_dir) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "path escapes attachments",
        ));
    }
    std::fs::write(&dest, bytes)?;
    Ok(dest)
}

#[derive(Deserialize)]
pub struct PutFileReq {
    pub workspace_id: String,
    pub file_name: String,
    /// base64-encoded file contents.
    pub content_b64: String,
}

/// Read a `put-file` body, or say what was sent and what the cap is.
///
/// The size comes from the body's own hint before it is read: once `to_bytes`
/// gives up there is nothing left to measure, and a bare «413» with no number
/// is exactly what made the 08-12 attachment look like a mystery.
pub async fn read_put_file_body(
    body: axum::body::Body,
    limit: usize,
) -> Result<Vec<u8>, String> {
    use axum::body::HttpBody as _;
    // `SizeHint` counts bytes as `u64`; the cap and the sentence are `usize`.
    let declared = body.size_hint().exact().map(|bytes| bytes as usize);
    match axum::body::to_bytes(body, limit).await {
        Ok(bytes) => Ok(bytes.to_vec()),
        Err(_) => Err(blazer_common::attachment_limits::put_file_too_large(
            declared, limit,
        )),
    }
}

pub async fn put_file(
    State(store): State<Store>,
    request: axum::extract::Request,
) -> impl axum::response::IntoResponse {
    // Read the body here rather than through `Json`, so a body over the cap is
    // answered with a size and a limit instead of axum's bare «413» (08-12).
    let body = match read_put_file_body(
        request.into_body(),
        blazer_common::attachment_limits::PUT_FILE_BODY_LIMIT,
    )
    .await
    {
        Ok(body) => body,
        Err(error) => return (StatusCode::PAYLOAD_TOO_LARGE, Json(json!({ "error": error }))),
    };
    let req: PutFileReq = match serde_json::from_slice(&body) {
        Ok(req) => req,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": format!("bad put-file body: {e}") })),
            );
        }
    };
    let manifest = match store.manifest(&req.workspace_id) {
        Ok(m) => m,
        Err(e) => return (StatusCode::NOT_FOUND, Json(json!({"error": e.to_string()}))),
    };
    let bytes = match base64_decode(&req.content_b64) {
        Ok(b) => b,
        Err(e) => return (StatusCode::BAD_REQUEST, Json(json!({"error": e}))),
    };
    match write_attachment(&manifest, &req.file_name, &bytes) {
        Ok(path) => {
            let _ = store.touch(&req.workspace_id);
            (
                StatusCode::OK,
                Json(json!({"written": path.file_name().and_then(|n| n.to_str())})),
            )
        }
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"error": e.to_string()})),
        ),
    }
}

#[derive(Deserialize)]
pub struct GetFileQuery {
    /// Workspace-relative path of the file to read (e.g. `artifacts/report.pdf`).
    pub path: String,
}

/// Resolve a caller-supplied, workspace-relative `path` to an absolute path that
/// is guaranteed to stay INSIDE `workspace_root`. Returns `None` for an empty
/// path, an absolute path, or any `..` traversal that would escape the jail —
/// the same within-workspace guard `exec`'s cwd and `write_attachment` rely on.
pub fn resolve_within_workspace(
    workspace_root: &std::path::Path,
    rel: &str,
) -> Option<std::path::PathBuf> {
    let rel = rel.trim();
    if rel.is_empty() {
        return None;
    }
    let candidate = workspace_root.join(rel);
    if path_is_within(&candidate, workspace_root) {
        Some(candidate)
    } else {
        None
    }
}

/// Read a file out of the workspace and return its raw bytes.
///
/// The `path` query is caller input, so it MUST resolve INSIDE the workspace root
/// — same within-workspace guard the `exec` cwd and `write_attachment` use. An
/// absolute path or any `..` that would escape the jail is rejected. This is the
/// counterpart to `put-file`: it lets the server pull a file the agent produced in
/// the runner (e.g. `artifacts/foo.pdf`) so `artifact_publish` can promote it into
/// the session's download catalog on the server.
pub async fn get_file(
    State(store): State<Store>,
    Path(id): Path<String>,
    Query(q): Query<GetFileQuery>,
) -> Response {
    let manifest = match store.manifest(&id) {
        Ok(m) => m,
        Err(e) => {
            return (StatusCode::NOT_FOUND, Json(json!({"error": e.to_string()}))).into_response()
        }
    };
    let Some(candidate) = resolve_within_workspace(&manifest.workspace_root, &q.path) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "path escapes workspace"})),
        )
            .into_response();
    };
    if candidate.is_dir() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "path is a directory, not a file"})),
        )
            .into_response();
    }
    match std::fs::read(&candidate) {
        Ok(bytes) => {
            let _ = store.touch(&id);
            ([(header::CONTENT_TYPE, "application/octet-stream")], bytes).into_response()
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (
            StatusCode::NOT_FOUND,
            Json(json!({"error": "file not found"})),
        )
            .into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"error": e.to_string()})),
        )
            .into_response(),
    }
}

pub fn delete_workspace_file(manifest: &WorkspaceManifest, rel: &str) -> std::io::Result<()> {
    let candidate = manifest.workspace_root.join(rel);
    if !path_is_within(&candidate, &manifest.workspace_root) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "path escapes workspace",
        ));
    }
    if candidate.is_file() {
        std::fs::remove_file(&candidate)?;
    }
    Ok(())
}

#[derive(Deserialize)]
pub struct DeleteFileQuery {
    pub path: String,
}

pub async fn delete_file(
    State(store): State<Store>,
    Path(id): Path<String>,
    Query(q): Query<DeleteFileQuery>,
) -> impl axum::response::IntoResponse {
    let manifest = match store.manifest(&id) {
        Ok(m) => m,
        Err(e) => return (StatusCode::NOT_FOUND, Json(json!({"error": e.to_string()}))),
    };
    match delete_workspace_file(&manifest, &q.path) {
        Ok(()) => {
            let _ = store.touch(&id);
            (StatusCode::OK, Json(json!({"deleted": q.path})))
        }
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": e.to_string()})),
        ),
    }
}

fn base64_decode(s: &str) -> Result<Vec<u8>, String> {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD
        .decode(s.trim())
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::{exec_payload, resolve_within_workspace, spill_if_long, PREVIEW_CHARS};
    use crate::exec::ExecOutput;
    use tempfile::tempdir;

    /// 06-12 19:00: five passes of the same script to read a dump of 340 lines,
    /// because the preview was cut and the cut had nowhere to point. Long output
    /// is kept in `logs/` and the path comes back, relative, so the model can
    /// open it with `read_file` (lote 148).
    #[test]
    fn long_output_is_kept_in_logs_and_the_answer_says_where() {
        let dir = tempdir().unwrap();
        let short = "una línea\n".repeat(50);
        assert!(
            spill_if_long(dir.path(), "stdout", &short).is_none(),
            "what fits in the preview is not written twice"
        );
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);

        let long = "una línea de la salida\n".repeat(PREVIEW_CHARS);
        let relative = spill_if_long(dir.path(), "stdout", &long).expect("a long stream spills");
        assert!(relative.starts_with("logs/"), "{relative}");
        assert!(relative.ends_with("-stdout.log"), "{relative}");
        let written =
            std::fs::read_to_string(dir.path().join(relative.trim_start_matches("logs/")))
                .expect("the file is there, in the folder the model can read");
        assert_eq!(written, long);
    }

    /// The `/exec` answer carries the nested `scratch/scratch/` fact because
    /// blazer-core cannot see this disk. The client reads this exact key, so the
    /// shape is the only thing keeping the two crates from drifting apart.
    #[test]
    fn the_exec_answer_reports_the_nested_scratch_folder() {
        let answer = exec_payload(ExecOutput {
            stdout: "ok".into(),
            stderr: String::new(),
            exit_code: Some(0),
            timed_out: false,
            nested_scratch: true,
            limit_hit: None,
            memory_cap_bytes: Some(2 * 1024 * 1024 * 1024),
            process_cap: Some(512),
            killed_by_watchdog: false,
            enforced_by: Some("cgroup"),
        });
        assert_eq!(answer["stdout"], "ok");
        assert_eq!(answer["exit_code"], 0);
        assert_eq!(answer["nested_scratch"], true);
        assert_eq!(answer["limit_exceeded"], serde_json::Value::Null);
    }

    /// A command killed by its cap has to say which cap, because blazer-core
    /// turns that word into the error the model reads (F1, 30-11).
    #[test]
    fn the_exec_answer_says_which_cap_stopped_the_command() {
        let answer = exec_payload(ExecOutput {
            stdout: String::new(),
            stderr: String::new(),
            exit_code: None,
            timed_out: false,
            nested_scratch: false,
            limit_hit: Some(crate::exec::LimitHit::Memory),
            memory_cap_bytes: Some(64 * 1024 * 1024),
            process_cap: Some(24),
            killed_by_watchdog: false,
            enforced_by: Some("cgroup"),
        });
        assert_eq!(answer["limit_exceeded"], "memory");
        assert_eq!(answer["memory_cap_bytes"], 64 * 1024 * 1024);
        assert_eq!(answer["process_cap"], 24);
        assert_eq!(answer["caps_enforced_by"], "cgroup");
    }

    /// A machine that delegates no cgroup caps by rlimit instead of leaving the
    /// run uncapped. The answer says which, because the two are not equally
    /// strong and the operator has to be able to see it (lote 92).
    #[test]
    fn the_exec_answer_says_how_the_caps_were_enforced() {
        let answer = exec_payload(ExecOutput {
            stdout: String::new(),
            stderr: String::new(),
            exit_code: Some(1),
            timed_out: false,
            nested_scratch: false,
            limit_hit: None,
            memory_cap_bytes: Some(256 * 1024 * 1024),
            process_cap: Some(24),
            killed_by_watchdog: false,
            enforced_by: Some("rlimits"),
        });
        assert_eq!(answer["caps_enforced_by"], "rlimits");
        assert_eq!(answer["memory_cap_bytes"], 256 * 1024 * 1024);
    }

    /// A command the OOM watchdog killed looks like a bare SIGKILL (exit
    /// `None`/137) to the caller. The answer says so in its own field, because
    /// the model must not read it as "the command failed on its own".
    #[test]
    fn the_exec_answer_says_when_the_oom_watchdog_killed_it() {
        let answer = exec_payload(ExecOutput {
            stdout: String::new(),
            stderr: String::new(),
            exit_code: None,
            timed_out: false,
            nested_scratch: false,
            limit_hit: None,
            memory_cap_bytes: Some(2 * 1024 * 1024 * 1024),
            process_cap: Some(512),
            killed_by_watchdog: true,
            enforced_by: Some("cgroup"),
        });
        assert_eq!(answer["killed_by_watchdog"], true);
        // Not a cap of its own: the watchdog kill is a different fact.
        assert_eq!(answer["limit_exceeded"], serde_json::Value::Null);
    }

    #[test]
    fn get_file_path_guard_allows_within_rejects_escape() {
        let root_dir = tempdir().unwrap();
        let root = root_dir.path();
        std::fs::create_dir_all(root.join("artifacts")).unwrap();
        std::fs::write(root.join("artifacts/report.pdf"), b"%PDF").unwrap();

        // A legit workspace-relative path resolves inside the workspace.
        let ok = resolve_within_workspace(root, "artifacts/report.pdf").unwrap();
        assert_eq!(ok, root.join("artifacts/report.pdf"));

        // Traversal, absolute escape, and empty paths are all rejected.
        assert!(resolve_within_workspace(root, "../../etc/passwd").is_none());
        assert!(resolve_within_workspace(root, "artifacts/../../escape").is_none());
        assert!(resolve_within_workspace(root, "/etc/passwd").is_none());
        assert!(resolve_within_workspace(root, "   ").is_none());
    }
}
