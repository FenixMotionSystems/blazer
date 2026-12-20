//! Thin client to the blazer-runner sidecar.
//!
//! Ensures a per-session ephemeral workspace exists on the runner and hands back
//! its `(base_url, workspace_id)` so the web-chat host-capabilities manifest can
//! wire `workspace.runner` — which routes `workspace_exec` into the sidecar's
//! bubblewrap jail (see `blazer-core`'s `tools::workspace`). When no runner is
//! configured (`BLAZER_RUNNER_URL` unset) everything returns `None` and the
//! caller transparently falls back to the local execution path.
//!
//! The bearer token is read from the environment at call time and is never put
//! into the manifest, so it is never exposed to the model.

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use anyhow::{Context, Result};
use blazer_common::remote_sign::Coauthor;
use blazer_common::ClientSurface;
use serde_json::{json, Value};

/// A runner-backed workspace handle for the current session.
#[derive(Clone, Debug)]
pub struct RunnerWorkspace {
    pub base_url: String,
    pub workspace_id: String,
}

/// `BLAZER_RUNNER_URL`, normalised (trailing slash trimmed). `None` disables the
/// whole runner path.
pub fn runner_base_url() -> Option<String> {
    std::env::var("BLAZER_RUNNER_URL")
        .ok()
        .map(|v| v.trim().trim_end_matches('/').to_string())
        .filter(|v| !v.is_empty())
}

/// The runner workspaces' root as THIS container sees it: the same volume the
/// runner mounts, shared at the same path, and the same env var the runner
/// itself reads (`BLAZER_WORKSPACES_DIR`, `/workspaces` by default). The web
/// chat's file tools, the host manifest and the media route all resolve
/// against it, so the three can never disagree about where a turn's files
/// live.
pub fn shared_workspaces_root() -> PathBuf {
    std::env::var("BLAZER_WORKSPACES_DIR")
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/workspaces"))
}

/// The shared secret for the runner, read through the one definition both
/// sides use (`blazer_common::runner_auth`). They used to disagree on whether a
/// whitespace-only value counted as configured, which turned a stray space in a
/// compose file into a silent, total 401.
fn runner_token() -> Option<String> {
    blazer_common::runner_auth::token_from_env()
}

/// session_id -> workspace_id, so a session reuses one workspace across messages.
fn cache() -> &'static Mutex<HashMap<String, String>> {
    static CACHE: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

// --- Durable session↔workspace binding ---------------------------------------
//
// The in-memory `cache()` is lost on a server restart, which is exactly when a
// session would orphan its old runner workspace and spawn a fresh one (the cause
// of ephemeral workspaces piling up). Persisting the mapping next to the server's
// storage makes the binding survive restarts: on re-entry the session reattaches
// to the SAME workspace — as long as it still exists on the runner.

/// A session's workspace binding. `home` is the basic ("simple stuff") workspace
/// the session falls back to with `reset`; `active` is the one currently wired
/// into the manifest. `workspace_attach` changes `active`; `reset` sets it back
/// to `home`.
#[derive(Clone, serde::Serialize, serde::Deserialize, Default)]
pub struct SessionBinding {
    pub home: String,
    pub active: String,
}

fn bindings_file(dir: &Path) -> PathBuf {
    dir.join("runner-session-bindings.json")
}

/// Resolve the durable project scope of a server-side session. The runner
/// client owns this lookup because workspace authorization is server-side; the
/// runner itself only receives the resulting opaque token.
pub fn project_scope_for_session(
    config: &crate::config::Config,
    session_id: &str,
) -> Option<String> {
    if session_id.trim().is_empty() {
        return None;
    }
    let sessions_dir =
        PathBuf::from(&config.storage.sessions_dir).join(ClientSurface::Web.as_str());
    blazer_core::load_session_index_in_dir(sessions_dir)
        .ok()?
        .into_iter()
        .find(|entry| entry.id == session_id)
        .and_then(|entry| entry.project_dir)
        .filter(|slug| crate::sync::is_safe_slug(slug))
}

/// Only persistent workspaces with an explicit scope are attachable. Legacy
/// persistent entries without one remain on disk but are intentionally treated
/// as unavailable rather than exposed across contexts.
pub fn workspace_visible_to_scope(meta: &Value, owner_scope: Option<&str>) -> bool {
    let Some(owner_scope) = owner_scope.filter(|scope| !scope.trim().is_empty()) else {
        return false;
    };
    meta.get("kind").and_then(Value::as_str) == Some("persistent")
        && meta.get("owner_scope").and_then(Value::as_str) == Some(owner_scope)
}

/// May a session still USE this workspace — execute in it, publish into it?
///
/// This is a different question from `workspace_visible_to_scope`, and reusing
/// that one here would be a bug: it demands `kind == "persistent"`, so every
/// ephemeral workspace — which is what most sessions actually run in — would be
/// refused.
///
/// Why the check has to exist at all: the host manifest bakes
/// `runner_workspace_id` when the agent is built. Move the session to another
/// project afterwards and a *live* agent keeps that binding, because nothing
/// rebuilds its manifest. Listing and attaching self-correct (they resolve the
/// scope fresh on every call), so the only paths left reaching the old project's
/// workspace are the ones that use the baked id: `workspace_exec`,
/// `artifact_publish` and friends. Authorising where the workspace is USED — not
/// only where it is offered — is what closes that window. Filtering what is
/// advertised while leaving execution unchecked is control by ignorance, not
/// authorisation.
///
/// The rule is equality of scope, including the absent case: a session with no
/// project may use a workspace with no owner, and neither may cross into the
/// other. Fail closed on a mismatch.
pub fn workspace_usable_by_scope(meta: &Value, session_scope: Option<&str>) -> bool {
    fn normalise(value: Option<&str>) -> Option<&str> {
        value.map(str::trim).filter(|scope| !scope.is_empty())
    }

    let workspace_scope = normalise(meta.get("owner_scope").and_then(Value::as_str));
    normalise(session_scope) == workspace_scope
}

static ACCESS_AUDIT_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Append an authorization decision for a workspace operation. Audit failures
/// are warnings: the access decision itself must not be changed by a full disk
/// or an unavailable audit file.
pub fn record_workspace_access(
    worktrees_dir: &Path,
    session_id: &str,
    owner_scope: Option<&str>,
    workspace_id: &str,
    action: &str,
    allowed: bool,
) {
    let _guard = ACCESS_AUDIT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let path = worktrees_dir.join("runner-workspace-access.jsonl");
    let record = json!({
        "ts": chrono::Utc::now().to_rfc3339(),
        "session_id": session_id,
        "owner_scope": owner_scope,
        "workspace_id": workspace_id,
        "action": action,
        "allowed": allowed,
    });
    let result = (|| -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)?;
        writeln!(file, "{record}")
    })();
    if let Err(error) = result {
        tracing::warn!(path = %path.display(), %error, "failed to record runner workspace access");
    }
}

/// Serialise access to the bindings file (read-modify-write must not interleave).
fn bindings_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

/// Load the bindings map, accepting BOTH the current `{home,active}` shape and
/// the legacy flat `{session: "id"}` shape (migrated on read to home==active).
fn load_bindings(path: &Path) -> HashMap<String, SessionBinding> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return HashMap::new();
    };
    let raw: HashMap<String, Value> = serde_json::from_str(&text).unwrap_or_default();
    let mut out = HashMap::new();
    for (key, value) in raw {
        if let Some(id) = value.as_str() {
            if !id.is_empty() {
                out.insert(
                    key,
                    SessionBinding {
                        home: id.to_string(),
                        active: id.to_string(),
                    },
                );
            }
        } else if let Ok(binding) = serde_json::from_value::<SessionBinding>(value) {
            if !binding.active.is_empty() {
                out.insert(key, binding);
            }
        }
    }
    out
}

fn read_binding(path: &Path, session_id: &str) -> Option<SessionBinding> {
    let _guard = bindings_lock().lock().unwrap();
    load_bindings(path).get(session_id).cloned()
}

/// The workspace a tool call should run in from now on: the one the session's
/// binding holds when it differs from the id the agent was built with and is
/// still there, otherwise the id it was built with.
///
/// The manifest bakes `runner_workspace_id` at agent build time; a reset or an
/// attach moves the session after that. Using the frozen id cloned into a
/// workspace the model had already left — `repo/<name>` was there, so the
/// answer was "already cloned", while the workspace it was actually in stayed
/// empty (03-11).
pub fn workspace_for_call<'a>(
    bound: Option<&'a str>,
    built_with: &'a str,
    is_live: bool,
) -> &'a str {
    match bound
        .map(str::trim)
        .filter(|id| !id.is_empty() && *id != built_with)
    {
        Some(id) if is_live => id,
        _ => built_with,
    }
}

/// Public accessor for the handler (which session has which home/active).
pub fn get_binding(dir: &Path, session_id: &str) -> Option<SessionBinding> {
    read_binding(&bindings_file(dir), session_id)
}

fn write_binding(path: &Path, session_id: &str, binding: SessionBinding) {
    let _guard = bindings_lock().lock().unwrap();
    let mut map = load_bindings(path);
    map.insert(session_id.to_string(), binding);
    persist_bindings(path, &map);
}

/// Switch the session's ACTIVE workspace (creating the entry with home==active if
/// the session had no binding yet). Also refreshes the in-memory cache so the same
/// process picks up the change on the next turn.
pub fn attach_session(dir: &Path, session_id: &str, active: &str) {
    let path = bindings_file(dir);
    {
        let _guard = bindings_lock().lock().unwrap();
        let mut map = load_bindings(&path);
        let entry = map
            .entry(session_id.to_string())
            .or_insert_with(|| SessionBinding {
                home: active.to_string(),
                active: active.to_string(),
            });
        entry.active = active.to_string();
        persist_bindings(&path, &map);
    }
    cache()
        .lock()
        .unwrap()
        .insert(session_id.to_string(), active.to_string());
}

/// Set BOTH home and active to `workspace_id` (used when the session's home was
/// reaped and we recreate a fresh basic one). Refreshes the in-memory cache.
pub fn rebind_home(dir: &Path, session_id: &str, workspace_id: &str) {
    write_binding(
        &bindings_file(dir),
        session_id,
        SessionBinding {
            home: workspace_id.to_string(),
            active: workspace_id.to_string(),
        },
    );
    cache()
        .lock()
        .unwrap()
        .insert(session_id.to_string(), workspace_id.to_string());
}

/// Reverse map workspace_id -> [session_ids that have it as ACTIVE], so the
/// handler can flag a workspace as "in use by another session".
pub fn active_users(dir: &Path) -> HashMap<String, Vec<String>> {
    let map = {
        let _guard = bindings_lock().lock().unwrap();
        load_bindings(&bindings_file(dir))
    };
    let mut out: HashMap<String, Vec<String>> = HashMap::new();
    for (session_id, binding) in map {
        if !binding.active.is_empty() {
            out.entry(binding.active).or_default().push(session_id);
        }
    }
    out
}

/// Drop a session's binding (called when the session is deleted) so the map does
/// not grow unbounded with stale ids.
pub fn forget_session_binding(dir: &Path, session_id: &str) {
    let path = bindings_file(dir);
    let _guard = bindings_lock().lock().unwrap();
    let mut map = load_bindings(&path);
    if map.remove(session_id).is_some() {
        persist_bindings(&path, &map);
    }
}

/// Atomic write (tmp + rename) so a crash mid-write can't truncate the map.
fn persist_bindings(path: &Path, map: &HashMap<String, SessionBinding>) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string_pretty(map) {
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, json).is_ok() {
            let _ = std::fs::rename(&tmp, path);
        }
    }
}

/// Is `workspace_id` still a live workspace on the runner? A bound workspace may
/// have been garbage-collected (idle reaper); reusing a reaped id would hand the
/// agent a dead sandbox. On any network/parse failure we TRUST the binding (a
/// transient runner blip must not spawn a duplicate workspace).
async fn workspace_exists(base_url: &str, workspace_id: &str) -> bool {
    let client = reqwest::Client::new();
    let mut req = client
        .get(format!("{base_url}/workspaces"))
        .timeout(Duration::from_secs(10));
    if let Some(token) = runner_token() {
        req = req.bearer_auth(token);
    }
    let Ok(resp) = req.send().await else {
        return true;
    };
    if !resp.status().is_success() {
        return true;
    }
    let Ok(value) = resp.json::<Value>().await else {
        return true;
    };
    match value.get("workspaces").and_then(|w| w.as_array()) {
        Some(list) => list
            .iter()
            .any(|meta| meta.get("id").and_then(|id| id.as_str()) == Some(workspace_id)),
        None => true,
    }
}

/// Ensure a runner workspace exists for `session_id`, returning its reference.
/// Reuses the same workspace across messages AND across server restarts (durable
/// binding under `bindings_dir`). `None` when no runner is configured or the
/// runner is unreachable (caller falls back to local execution).
pub async fn ensure_workspace_for_session(
    session_id: &str,
    bindings_dir: &Path,
    profile_hint: Option<&str>,
) -> Option<RunnerWorkspace> {
    let base_url = runner_base_url()?;
    let path = bindings_file(bindings_dir);

    // 1. Fast in-memory cache (the ACTIVE workspace, same process lifetime).
    let cached_workspace_id = { cache().lock().unwrap().get(session_id).cloned() };
    if let Some(id) = cached_workspace_id {
        // If a profile hint arrived and the cached workspace is still the default
        // (or a different profile), re-profile it in place so docs/PDF intent sticks.
        if let Some(hint) = profile_hint {
            reprofile_workspace(&base_url, &id, hint).await;
        }
        return Some(RunnerWorkspace {
            base_url,
            workspace_id: id,
        });
    }

    // 2. Durable binding from disk — survives restarts. Prefer the ACTIVE
    //    workspace; if it was reaped, fall back to HOME; only reuse what still
    //    exists on the runner.
    if let Some(binding) = read_binding(&path, session_id) {
        if !binding.active.is_empty() && workspace_exists(&base_url, &binding.active).await {
            cache()
                .lock()
                .unwrap()
                .insert(session_id.to_string(), binding.active.clone());
            if let Some(hint) = profile_hint {
                reprofile_workspace(&base_url, &binding.active, hint).await;
            }
            tracing::info!(session_id, workspace_id = %binding.active, "reattached session to its active workspace");
            return Some(RunnerWorkspace {
                base_url,
                workspace_id: binding.active,
            });
        }
        if !binding.home.is_empty() && workspace_exists(&base_url, &binding.home).await {
            // Active was reaped → fall back to the basic home workspace.
            attach_session(bindings_dir, session_id, &binding.home);
            if let Some(hint) = profile_hint {
                reprofile_workspace(&base_url, &binding.home, hint).await;
            }
            tracing::info!(session_id, workspace_id = %binding.home, "active workspace was reaped; fell back to home");
            return Some(RunnerWorkspace {
                base_url,
                workspace_id: binding.home,
            });
        }
        tracing::info!(
            session_id,
            "bound workspaces were reaped; creating a fresh home"
        );
    }

    // 3. No usable binding → create the session's home workspace and bind it.
    let profile = profile_hint.unwrap_or("repo_analysis");
    match create_workspace(&base_url, session_id, profile).await {
        Ok(workspace_id) => {
            cache()
                .lock()
                .unwrap()
                .insert(session_id.to_string(), workspace_id.clone());
            write_binding(
                &path,
                session_id,
                SessionBinding {
                    home: workspace_id.clone(),
                    active: workspace_id.clone(),
                },
            );
            tracing::info!(
                session_id,
                workspace_id,
                profile,
                "created runner workspace for session"
            );
            Some(RunnerWorkspace {
                base_url,
                workspace_id,
            })
        }
        Err(e) => {
            tracing::warn!(
                "blazer-runner workspace ensure failed ({}): {e}",
                blazer_common::redact::redact_url(&base_url)
            );
            None
        }
    }
}

fn contains_profile_keyword(text: &str, keyword: &str) -> bool {
    text.match_indices(keyword).any(|(start, matched)| {
        let end = start + matched.len();
        let before_is_word = text[..start]
            .chars()
            .next_back()
            .is_some_and(char::is_alphanumeric);
        let after_is_word = text[end..]
            .chars()
            .next()
            .is_some_and(char::is_alphanumeric);
        !before_is_word && !after_is_word
    })
}

/// Heuristic: does this user message look like document/PDF intent? Used to
/// force the `docs` profile on first workspace creation (or re-profile later).
pub fn profile_hint_for_message(message: &str) -> Option<&'static str> {
    let lower = message.to_lowercase();
    const STRONG: &[&str] = &[
        "pdf",
        "documento",
        "document",
        "informe",
        "report",
        "memo",
        "paper",
        "markdown a pdf",
        "generar pdf",
        "make a pdf",
        "create a pdf",
        "newsletter",
        "pamphlet",
        "brochure",
        "tesis",
        "thesis",
        "ensayo",
        "essay",
        "ficha",
        "hoja de cálculo",
        "spreadsheet",
        "curriculum",
        "currículum",
        "resume",
        "cv",
        "docx",
    ];
    const SOFT: &[&str] = &[
        "escribir",
        "escribe",
        "redactar",
        "redacta",
        "write a",
        "write",
        "draft",
        "book",
        "libro",
        "artículo",
        "articulo",
    ];
    const COMPANIONS: &[&str] = &[
        "pdf",
        "documento",
        "document",
        "informe",
        "report",
        "paper",
        "markdown",
        "html",
        "docx",
        "resume",
        "cv",
        "carta",
        "letter",
        "book",
        "libro",
        "artículo",
        "articulo",
    ];
    if STRONG
        .iter()
        .any(|keyword| contains_profile_keyword(&lower, keyword))
    {
        return Some("docs");
    }
    // Writing verbs alone are too broad; require a document format/type too.
    if SOFT
        .iter()
        .any(|keyword| contains_profile_keyword(&lower, keyword))
        && COMPANIONS
            .iter()
            .any(|keyword| contains_profile_keyword(&lower, keyword))
    {
        return Some("docs");
    }
    None
}

/// Re-profile an existing workspace in place: update `meta.profile` and re-seed
/// WORKSPACE.md **preserving** the agent's accumulated notes (What's here /
/// Known issues / Self-improvement log) by keeping the old file's body after the
/// new profile's guidance header. No-op if the workspace is already on `profile`.
async fn reprofile_workspace(base_url: &str, workspace_id: &str, profile: &str) {
    let client = reqwest::Client::new();
    let mut req = client
        .post(format!("{base_url}/workspace/{workspace_id}/profile"))
        .timeout(std::time::Duration::from_secs(10))
        .json(&json!({ "profile": profile }));
    if let Some(token) = runner_token() {
        req = req.bearer_auth(token);
    }
    match req.send().await {
        Ok(resp) if resp.status().is_success() => {
            tracing::info!(workspace_id, profile, "re-profiled workspace");
        }
        Ok(resp) => {
            tracing::debug!(workspace_id, profile, status = %resp.status(), "re-profile skipped (runner rejected)");
        }
        Err(e) => {
            tracing::debug!(workspace_id, profile, "re-profile failed: {e}");
        }
    }
}

// --- Runner client helpers for workspace_manage ------------------------------

/// Create a workspace carrying an opaque scope token. The runner does not
/// interpret this field; the server uses it later to authorize promotion and
/// attachment.
pub async fn create_workspace_with_profile_in_scope(
    base_url: &str,
    name: &str,
    profile: &str,
    owner_scope: Option<&str>,
) -> Result<String> {
    let mut body = json!({ "kind": "ephemeral", "name": name, "profile": profile });
    if let Some(owner_scope) = owner_scope {
        body["owner_scope"] = Value::String(owner_scope.to_string());
    }
    let client = reqwest::Client::new();
    let mut req = client
        .post(format!("{base_url}/workspaces"))
        .timeout(Duration::from_secs(20))
        .json(&body);
    if let Some(token) = runner_token() {
        req = req.bearer_auth(token);
    }
    let resp = req
        .send()
        .await
        .with_context(|| format!("reaching blazer-runner at {base_url}"))?;
    let status = resp.status();
    let value: Value = resp.json().await.context("runner returned non-JSON")?;
    if !status.is_success() {
        let err = value
            .get("error")
            .and_then(|e| e.as_str())
            .unwrap_or("unknown");
        anyhow::bail!("runner create workspace failed: {err}");
    }
    value
        .get("id")
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .context("runner create workspace response missing 'id'")
}

/// Pure assembly of the `/clone` request: the target URL and the JSON body the
/// runner's `CloneReq` expects. Split out so it can be unit-tested without I/O.
fn clone_request_parts(
    base_url: &str,
    ws_id: &str,
    repo_url: &str,
    token: Option<&str>,
    branch: Option<&str>,
    coauthor: Option<&Coauthor>,
) -> (String, Value) {
    let url = format!("{base_url}/clone");
    let mut body = json!({
        "workspace_id": ws_id,
        "repo_url": repo_url,
        "token": token,
    });
    if let Some(b) = branch.map(str::trim).filter(|b| !b.is_empty()) {
        body["branch"] = Value::String(b.to_string());
    }
    if let Some(coauthor) = coauthor {
        body["coauthor"] = serde_json::to_value(coauthor).unwrap_or(Value::Null);
    }
    (url, body)
}

/// Clone `repo_url` (optionally a specific `branch`) into an existing runner
/// workspace via `POST /clone`. When repo/<name> is already a checkout the
/// runner pulls it instead. `coauthor` is the person the commits made in the
/// clone credit — the runner prepares the repo for it. Returns the runner's
/// answer: `{"cloned": <name>, "updated": <pulled rather than cloned>}`.
pub async fn clone_repo_into_workspace(
    base_url: &str,
    ws_id: &str,
    repo_url: &str,
    token: Option<&str>,
    branch: Option<&str>,
    coauthor: Option<&Coauthor>,
) -> Result<Value> {
    let (url, body) = clone_request_parts(base_url, ws_id, repo_url, token, branch, coauthor);
    let client = reqwest::Client::new();
    let mut req = client
        .post(&url)
        .timeout(Duration::from_secs(120))
        .json(&body);
    if let Some(tok) = runner_token() {
        req = req.bearer_auth(tok);
    }
    let resp = req
        .send()
        .await
        .with_context(|| format!("reaching blazer-runner at {base_url}"))?;
    let status = resp.status();
    if !status.is_success() {
        let detail = resp.text().await.unwrap_or_default();
        anyhow::bail!("runner clone failed ({status}): {detail}");
    }
    Ok(resp.json().await.unwrap_or(Value::Null))
}

/// Run a single command in a runner workspace via `POST /exec` and return stdout.
/// Bails (with stderr) on a non-2xx response or a non-zero exit code. Used by the
/// coder pipeline for in-jail setup steps (auth, branch) that the server drives.
///
/// `cwd` is workspace-root-relative and **must** be passed by any caller whose
/// command uses workspace-root-relative paths: the runner defaults a missing cwd
/// to `scratch/`, not to the root, so `attachments/x.pdf` would resolve to
/// `scratch/attachments/x.pdf` and simply not exist. `None` keeps the runner's
/// `scratch/` default for callers that want it.
pub async fn exec_in_workspace(
    base_url: &str,
    ws_id: &str,
    profile: &str,
    command: &str,
    cwd: Option<&str>,
) -> Result<String> {
    let client = reqwest::Client::new();
    let mut req = client
        .post(format!("{base_url}/exec"))
        .timeout(Duration::from_secs(180))
        .json(&json!({
            "workspace_id": ws_id,
            "command": command,
            "profile": profile,
            "cwd": cwd,
        }));
    if let Some(tok) = runner_token() {
        req = req.bearer_auth(tok);
    }
    let resp = req
        .send()
        .await
        .with_context(|| format!("reaching blazer-runner at {base_url}"))?;
    let status = resp.status();
    let payload: Value = resp
        .json()
        .await
        .context("runner /exec returned non-JSON")?;
    let stdout = payload
        .get("stdout")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let stderr = payload.get("stderr").and_then(|v| v.as_str()).unwrap_or("");
    let exit_code = payload.get("exit_code").and_then(|v| v.as_i64());
    if !status.is_success() || exit_code != Some(0) {
        anyhow::bail!("runner exec failed (exit {exit_code:?}): {stderr}");
    }
    Ok(stdout)
}

/// `(workspaces, busy_ids)` from the runner: the full meta list plus the ids of
/// workspaces currently executing a command.
pub async fn list_runner_workspaces(base_url: &str) -> Result<(Vec<Value>, Vec<String>)> {
    let client = reqwest::Client::new();
    let mut req = client
        .get(format!("{base_url}/workspaces"))
        .timeout(Duration::from_secs(15));
    if let Some(token) = runner_token() {
        req = req.bearer_auth(token);
    }
    let resp = req.send().await.context("reaching blazer-runner")?;
    if !resp.status().is_success() {
        anyhow::bail!("runner /workspaces returned {}", resp.status());
    }
    let value: Value = resp.json().await.context("runner returned non-JSON")?;
    let workspaces = value
        .get("workspaces")
        .and_then(|w| w.as_array())
        .cloned()
        .unwrap_or_default();
    let busy = value
        .get("busy")
        .and_then(|b| b.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    Ok((workspaces, busy))
}

/// The cooked templates the runner offers (`profiles` + `recipes`), for the
/// `workspace_manage action=list` response.
pub async fn list_runner_templates(base_url: &str) -> (Vec<Value>, Vec<Value>) {
    async fn fetch_array(base_url: &str, path: &str, key: &str) -> Vec<Value> {
        let client = reqwest::Client::new();
        let mut req = client
            .get(format!("{base_url}{path}"))
            .timeout(Duration::from_secs(10));
        if let Some(token) = runner_token() {
            req = req.bearer_auth(token);
        }
        let Ok(resp) = req.send().await else {
            return Vec::new();
        };
        if !resp.status().is_success() {
            return Vec::new();
        }
        let Ok(value) = resp.json::<Value>().await else {
            return Vec::new();
        };
        value
            .get(key)
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default()
    }
    let profiles = fetch_array(base_url, "/profiles", "profiles").await;
    let recipes = fetch_array(base_url, "/recipes", "recipes").await;
    (profiles, recipes)
}

/// `"\n\nToolchain (compile): gcc, g++, …"` for profile `profile_id`, from the
/// runner's `/profiles` listing; empty when the profile is unknown. Pure so the
/// shape the model reads is testable.
pub fn toolchain_summary(profiles: &[Value], profile_id: &str) -> String {
    let Some(profile) = profiles
        .iter()
        .find(|p| p.get("id").and_then(Value::as_str) == Some(profile_id))
    else {
        return String::new();
    };
    let tools: Vec<&str> = profile
        .get("toolchain")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    if tools.is_empty() {
        return String::new();
    }
    format!("\n\nToolchain ({profile_id}): {}", tools.join(", "))
}

/// The toolchain line for a workspace, found through its profile on the runner.
/// Best effort: any failure just means no line — the guide that follows carries
/// the same list in its header.
pub async fn toolchain_line_for(base_url: &str, workspace_id: &str) -> String {
    let Ok((workspaces, _)) = list_runner_workspaces(base_url).await else {
        return String::new();
    };
    let Some(profile) = workspaces
        .iter()
        .find(|ws| ws.get("id").and_then(Value::as_str) == Some(workspace_id))
        .and_then(|ws| ws.get("profile").and_then(Value::as_str))
    else {
        return String::new();
    };
    let (profiles, _) = list_runner_templates(base_url).await;
    toolchain_summary(&profiles, profile)
}

/// Does this workspace still exist on the runner? Public wrapper for the handler.
pub async fn workspace_is_live(base_url: &str, workspace_id: &str) -> bool {
    workspace_exists(base_url, workspace_id).await
}

/// Fetch the workspace's living skill doc (`WORKSPACE.md`) so it can be injected
/// into host capabilities — the agent reads "how to use this workspace, what's
/// here, known issues" up front instead of re-discovering it. Best-effort: any
/// failure (or an empty doc) yields `None`.
pub async fn fetch_workspace_doc(ws: &RunnerWorkspace) -> Option<String> {
    let client = reqwest::Client::new();
    let mut req = client
        .get(format!("{}/workspace/{}/doc", ws.base_url, ws.workspace_id))
        .timeout(std::time::Duration::from_secs(10));
    if let Some(token) = runner_token() {
        req = req.bearer_auth(token);
    }
    let resp = req.send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let value: Value = resp.json().await.ok()?;
    value
        .get("doc")
        .and_then(|d| d.as_str())
        .map(str::to_string)
        .filter(|s| !s.trim().is_empty())
}

/// Ask the runner whether look-alike ephemeral workspaces are piling up, and if so
/// render a one-line nudge for the model to propose consolidating them into one kept
/// workspace. Only fires for a cluster of 3+ (below that it's just noise).
pub async fn fetch_consolidation_hint(base_url: &str) -> Option<String> {
    let client = reqwest::Client::new();
    let mut req = client
        .get(format!("{base_url}/workspaces/consolidation"))
        .timeout(std::time::Duration::from_secs(10));
    if let Some(token) = runner_token() {
        req = req.bearer_auth(token);
    }
    let resp = req.send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let value: Value = resp.json().await.ok()?;
    let clusters = value.get("clusters")?.as_array()?;
    for cluster in clusters {
        let count = cluster
            .get("workspaceIds")
            .and_then(|v| v.as_array())
            .map(|a| a.len())
            .unwrap_or(0);
        let profile = cluster
            .get("profile")
            .and_then(|p| p.as_str())
            .unwrap_or("");
        if count >= 3 && !profile.is_empty() {
            return Some(format!(
                "{count} throwaway '{profile}' workspaces are piling up. If this kind of work recurs, at a natural stopping point propose keeping ONE as a persistent workspace (workspace_persist) instead of spawning a fresh ephemeral each time."
            ));
        }
    }
    None
}

async fn create_workspace(base_url: &str, session_id: &str, profile: &str) -> Result<String> {
    // Ephemeral so the idle reaper cleans it up. The profile seeds WORKSPACE.md
    // and signals intent: default `repo_analysis`, or the caller's hint (e.g.
    // `docs` when the first message looks like a document/PDF request).
    let body = json!({ "kind": "ephemeral", "name": session_id, "profile": profile });
    let client = reqwest::Client::new();
    let mut req = client
        .post(format!("{base_url}/workspaces"))
        .timeout(std::time::Duration::from_secs(20))
        .json(&body);
    if let Some(token) = runner_token() {
        req = req.bearer_auth(token);
    }
    let resp = req
        .send()
        .await
        .with_context(|| format!("reaching blazer-runner at {base_url}"))?;
    let status = resp.status();
    let value: Value = resp.json().await.context("runner returned non-JSON")?;
    if !status.is_success() {
        let err = value
            .get("error")
            .and_then(|e| e.as_str())
            .unwrap_or("unknown");
        anyhow::bail!("runner create workspace failed: {err}");
    }
    value
        .get("id")
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .context("runner create workspace response missing 'id'")
}

/// Push a session attachment into the runner workspace's attachments/. Reads the
/// file from the server's sessions volume and POSTs it base64-encoded. Returns the
/// written file name on success.
/// Refuse here what the runner would refuse with a bare 413: the model asked to
/// pull one file, so the answer has to be about that file — its size and the
/// limit — not about a body it never saw (08-12).
fn check_attachment_size(file_name: &str, bytes: usize) -> Result<()> {
    if bytes > blazer_common::attachment_limits::MAX_ATTACHMENT_BYTES {
        anyhow::bail!(
            "{}",
            blazer_common::attachment_limits::attachment_too_large(file_name, bytes)
        );
    }
    Ok(())
}

pub async fn put_attachment(
    ws: &RunnerWorkspace,
    absolute_path: &std::path::Path,
    file_name: &str,
) -> Result<String> {
    use base64::Engine;
    let bytes = tokio::fs::read(absolute_path)
        .await
        .with_context(|| format!("reading attachment {}", absolute_path.display()))?;
    check_attachment_size(file_name, bytes.len())?;
    let content_b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);

    let client = reqwest::Client::new();
    let mut req = client
        .post(format!(
            "{}/workspace/{}/put-file",
            ws.base_url, ws.workspace_id
        ))
        .timeout(std::time::Duration::from_secs(60))
        .json(&serde_json::json!({
            "workspace_id": ws.workspace_id,
            "file_name": file_name,
            "content_b64": content_b64,
        }));
    if let Some(token) = runner_token() {
        req = req.bearer_auth(token);
    }
    let resp = req.send().await.context("runner put-file request failed")?;
    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        // The runner words its own refusals (`attachment_limits`), so relay the
        // sentence instead of a JSON blob: a 413 has to arrive with a size and
        // a limit in it.
        let detail = serde_json::from_str::<serde_json::Value>(&body)
            .ok()
            .and_then(|value| {
                value
                    .get("error")
                    .and_then(|error| error.as_str())
                    .map(str::to_string)
            })
            .unwrap_or(body);
        anyhow::bail!("runner put-file {status}: {detail}");
    }
    Ok(file_name.to_string())
}

/// Pull a file out of the runner workspace by its workspace-relative `path`
/// (e.g. `artifacts/report.pdf`). The runner validates the path stays inside the
/// jail; here we just relay the request (with the bearer token if configured) and
/// return the raw bytes. This is the counterpart to [`put_attachment`] and backs
/// the runner branch of `artifact_publish`: the file the agent produced lives in
/// the runner, so the server fetches it before registering it in the session's
/// download catalog.
pub async fn get_file(ws: &RunnerWorkspace, path: &str) -> Result<Vec<u8>> {
    let client = reqwest::Client::new();
    let mut req = client
        .get(format!(
            "{}/workspace/{}/file",
            ws.base_url, ws.workspace_id
        ))
        .query(&[("path", path)])
        .timeout(std::time::Duration::from_secs(120));
    if let Some(token) = runner_token() {
        req = req.bearer_auth(token);
    }
    let resp = req.send().await.context("runner get-file request failed")?;
    if !resp.status().is_success() {
        let status = resp.status();
        let err = resp.text().await.unwrap_or_default();
        anyhow::bail!("runner get-file {status}: {err}");
    }
    Ok(resp
        .bytes()
        .await
        .context("reading runner file bytes")?
        .to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toolchain_summary_names_the_profile_and_its_tools() {
        let profiles = vec![
            json!({"id": "go", "toolchain": ["go", "gofmt"]}),
            json!({"id": "compile", "toolchain": ["gcc", "cmake", "ninja", "pkg-config"]}),
        ];
        assert_eq!(
            toolchain_summary(&profiles, "compile"),
            "\n\nToolchain (compile): gcc, cmake, ninja, pkg-config"
        );
        // Unknown profile, or one without a list: no line rather than a wrong one.
        assert_eq!(toolchain_summary(&profiles, "nope"), "");
        assert_eq!(toolchain_summary(&[json!({"id": "x"})], "x"), "");
    }

    #[test]
    fn document_and_pdf_requests_choose_the_docs_profile() {
        for message in [
            "Genera un PDF con estos datos",
            "Redacta un documento en Markdown",
            "Escribe una carta formal",
            "Create a PDF from this report",
            "I want to write a book",
        ] {
            assert_eq!(profile_hint_for_message(message), Some("docs"), "{message}");
        }
    }

    #[test]
    fn generic_writing_and_embedded_terms_do_not_choose_docs() {
        for message in [
            "Ayúdame a escribir una función de Rust",
            "Help me with the Facebook API",
            "Optimize notebook performance",
        ] {
            assert_eq!(profile_hint_for_message(message), None, "{message}");
        }
    }

    /// The audit trail's only job is to answer "who tried to reach what, and
    /// was it allowed" after the fact. A DENIED attempt is the interesting
    /// half — an audit that only recorded successes would be silent about
    /// exactly the events somebody would go looking for.
    #[test]
    fn every_access_decision_is_appended_including_the_refusals() {
        let dir = tempfile::TempDir::new().unwrap();

        record_workspace_access(
            dir.path(),
            "session-a",
            Some("project-one"),
            "ws-owned",
            "attach",
            true,
        );
        record_workspace_access(
            dir.path(),
            "session-b",
            Some("project-two"),
            "ws-owned",
            "attach",
            false,
        );
        // A session with no scope at all still leaves a trace.
        record_workspace_access(dir.path(), "session-c", None, "ws-owned", "attach", false);

        let written =
            std::fs::read_to_string(dir.path().join("runner-workspace-access.jsonl")).unwrap();
        let records: Vec<Value> = written
            .lines()
            .map(|line| serde_json::from_str(line).expect("one JSON object per line"))
            .collect();

        assert_eq!(
            records.len(),
            3,
            "every decision is appended, none replaced"
        );
        assert_eq!(records[0]["allowed"], json!(true));
        assert_eq!(records[0]["owner_scope"], json!("project-one"));
        assert_eq!(records[1]["allowed"], json!(false));
        assert_eq!(records[1]["session_id"], json!("session-b"));
        assert_eq!(
            records[2]["owner_scope"],
            Value::Null,
            "a scopeless session is recorded as such, not omitted"
        );
        for record in &records {
            assert_eq!(record["workspace_id"], json!("ws-owned"));
            assert_eq!(record["action"], json!("attach"));
            assert!(
                record["ts"].as_str().is_some_and(|ts| ts.contains('T')),
                "each decision is timestamped: {record}"
            );
        }
    }

    #[test]
    fn base_url_is_normalised_and_optional() {
        // The variable is process-wide and `/api/capabilities` reads it: the
        // coder-lane test in `backend_handlers` holds this lock while it asks,
        // so this one has to hold it too or the two race (batch 128).
        let _guard = crate::test_env::env_lock().lock().unwrap();
        std::env::remove_var("BLAZER_RUNNER_URL");
        assert!(runner_base_url().is_none());
        std::env::set_var("BLAZER_RUNNER_URL", "http://blazer-runner:5100/");
        assert_eq!(
            runner_base_url().as_deref(),
            Some("http://blazer-runner:5100")
        );
        std::env::remove_var("BLAZER_RUNNER_URL");
    }

    #[test]
    fn durable_binding_home_active_attach_reset_and_forget() {
        let dir = blazer_common::machine_guard::unique_temp_dir("blazer-bind");
        std::fs::create_dir_all(&dir).unwrap();
        let path = bindings_file(&dir);

        // Unknown session → no binding.
        assert!(read_binding(&path, "sess-1").is_none());

        // Initial home binding (home == active), survives a fresh load ("restart").
        write_binding(
            &path,
            "sess-1",
            SessionBinding {
                home: "ws-home".into(),
                active: "ws-home".into(),
            },
        );
        let b = read_binding(&path, "sess-1").unwrap();
        assert_eq!(b.home, "ws-home");
        assert_eq!(b.active, "ws-home");

        // Attach to a template-created workspace: active changes, home is preserved.
        attach_session(&dir, "sess-1", "ws-docs");
        let b = read_binding(&path, "sess-1").unwrap();
        assert_eq!(b.active, "ws-docs");
        assert_eq!(b.home, "ws-home", "home must be preserved across attach");

        // active_users reverse map flags ws-docs as in use by sess-1.
        let users = active_users(&dir);
        assert_eq!(
            users.get("ws-docs").map(|v| v.as_slice()),
            Some(&["sess-1".to_string()][..])
        );

        // Reset = attach back to home.
        attach_session(&dir, "sess-1", &b.home);
        assert_eq!(read_binding(&path, "sess-1").unwrap().active, "ws-home");

        // Forget drops the session entirely.
        forget_session_binding(&dir, "sess-1");
        assert!(read_binding(&path, "sess-1").is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_bindings_migrates_legacy_flat_shape() {
        // A pre-existing flat {session: "id"} file must still load (home==active).
        let dir = blazer_common::machine_guard::unique_temp_dir("blazer-bind-legacy");
        std::fs::create_dir_all(&dir).unwrap();
        let path = bindings_file(&dir);
        std::fs::write(&path, r#"{"old-sess":"ws-legacy"}"#).unwrap();
        let b = read_binding(&path, "old-sess").unwrap();
        assert_eq!(b.home, "ws-legacy");
        assert_eq!(b.active, "ws-legacy");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn clone_request_targets_clone_endpoint_with_token() {
        let (url, body) = super::clone_request_parts(
            "http://runner:5100",
            "ws1",
            "https://github.com/o/r.git",
            Some("ghp_x"),
            Some("feature/extras"),
            None,
        );
        assert_eq!(url, "http://runner:5100/clone");
        assert_eq!(body["workspace_id"], "ws1");
        assert_eq!(body["repo_url"], "https://github.com/o/r.git");
        assert_eq!(body["token"], "ghp_x");
        assert_eq!(body["branch"], "feature/extras");
        // No branch → key omitted.
        let (_, b2) = super::clone_request_parts("u", "w", "r", Some("t"), None, None);
        assert!(b2.get("branch").is_none());
        // No account → no token at all, not an empty one.
        let (_, b3) = super::clone_request_parts("u", "w", "r", None, None, None);
        assert!(b3["token"].is_null());
    }

    // The runner prepares the clone to sign, so the person to credit travels
    // with the clone — they are the account that cloned it.
    #[test]
    fn the_clone_request_carries_the_person_to_credit() {
        let person = blazer_common::remote_sign::Coauthor::new("octocat", 42);
        let (_, body) = super::clone_request_parts("u", "w", "r", None, None, Some(&person));
        assert_eq!(body["coauthor"]["login"], "octocat");
        assert_eq!(body["coauthor"]["id"], 42);
        // Nobody known → no co-author, never an invented one.
        let (_, nobody) = super::clone_request_parts("u", "w", "r", None, None, None);
        assert!(nobody["coauthor"].is_null());
    }

    #[test]
    fn persistent_workspace_is_visible_and_attachable_only_in_its_scope() {
        let workspace_a = serde_json::json!({
            "id": "workspace-a",
            "kind": "persistent",
            "owner_scope": "project-a"
        });
        let workspace_b = serde_json::json!({
            "id": "workspace-b",
            "kind": "persistent",
            "owner_scope": "project-b"
        });
        let legacy = serde_json::json!({
            "id": "legacy",
            "kind": "persistent",
            "owner_scope": null
        });

        let visible_to_a = [workspace_a.clone(), workspace_b.clone(), legacy]
            .into_iter()
            .filter(|meta| workspace_visible_to_scope(meta, Some("project-a")))
            .collect::<Vec<_>>();
        assert_eq!(visible_to_a.len(), 1);
        assert_eq!(visible_to_a[0]["id"], "workspace-a");

        assert!(workspace_visible_to_scope(&workspace_a, Some("project-a")));
        assert!(!workspace_visible_to_scope(&workspace_a, Some("project-b")));
        assert!(!workspace_visible_to_scope(&workspace_a, None));
        // The same predicate is used by attach-by-id, so project B is denied
        // even when it knows project A's workspace id.
        assert!(!workspace_visible_to_scope(&workspace_a, Some("project-b")));
    }

    // --- Using a workspace after the session moved project ---
    //
    // The manifest bakes runner_workspace_id at agent build time. These pin the
    // rule that closes the stale-binding window without breaking the common case.

    fn ws(kind: &str, owner_scope: Option<&str>) -> Value {
        match owner_scope {
            Some(scope) => serde_json::json!({"kind": kind, "owner_scope": scope}),
            None => serde_json::json!({"kind": kind}),
        }
    }

    #[test]
    fn an_ephemeral_workspace_of_the_same_project_stays_usable() {
        // The regression this guards: reusing workspace_visible_to_scope here
        // would demand kind == "persistent" and refuse every ordinary session.
        assert!(workspace_usable_by_scope(
            &ws("ephemeral", Some("project-a")),
            Some("project-a")
        ));
    }

    #[test]
    fn a_workspace_left_behind_by_a_move_is_refused() {
        // Session was moved from project-a to project-b; its live agent still
        // holds project-a's workspace id in its manifest.
        assert!(!workspace_usable_by_scope(
            &ws("ephemeral", Some("project-a")),
            Some("project-b")
        ));
        assert!(!workspace_usable_by_scope(
            &ws("persistent", Some("project-a")),
            Some("project-b")
        ));
    }

    #[test]
    fn a_loose_session_and_an_unowned_workspace_match() {
        assert!(workspace_usable_by_scope(&ws("ephemeral", None), None));
    }

    #[test]
    fn scope_may_not_be_crossed_in_either_direction() {
        // A session that gained a project must not keep using an unowned
        // workspace, and a loose session must not reach into a project's.
        assert!(!workspace_usable_by_scope(
            &ws("ephemeral", None),
            Some("project-a")
        ));
        assert!(!workspace_usable_by_scope(
            &ws("ephemeral", Some("project-a")),
            None
        ));
    }

    #[test]
    fn blank_scopes_are_treated_as_absent_not_as_a_distinct_value() {
        // "" arriving from JSON must not accidentally authorise anything, nor
        // be a scope of its own that only matches another "".
        assert!(workspace_usable_by_scope(
            &ws("ephemeral", Some("   ")),
            None
        ));
        assert!(!workspace_usable_by_scope(
            &ws("ephemeral", Some("  ")),
            Some("project-a")
        ));
    }

    /// 08-12: a 3.8 MB wav was refused by the runner's 2 MB default, and what
    /// came back was «runner put-file 413 Payload Too Large» — no size, no
    /// limit, nothing to act on. The size is checked here first, where the file
    /// is, and the answer is about the file.
    #[test]
    fn a_file_the_upload_took_is_not_refused_by_the_push() {
        assert!(
            check_attachment_size("reunion.wav", 3_800_000).is_ok(),
            "a 3.8 MB attachment is well under the upload cap"
        );
        assert!(check_attachment_size(
            "grande.wav",
            blazer_common::attachment_limits::MAX_ATTACHMENT_BYTES
        )
        .is_ok());
    }

    #[test]
    fn an_attachment_over_the_cap_says_its_size_and_the_limit() {
        let error = check_attachment_size("enorme.wav", 130 * 1024 * 1024)
            .expect_err("130 MB is past the cap")
            .to_string();
        assert!(error.contains("enorme.wav"), "{error}");
        assert!(error.contains("130.0 MB"), "{error}");
        assert!(error.contains("128.0 MB"), "{error}");
    }
}

#[cfg(test)]
mod live_workspace_tests {
    use super::workspace_for_call;

    // 03-11: the agent's manifest keeps the workspace it was built with; a
    // reset or an attach since then moves the session. Cloning into the frozen
    // one answered "already cloned" for a directory the model could not see in
    // the workspace it was actually in.
    #[test]
    fn a_moved_session_uses_the_workspace_its_binding_holds() {
        assert_eq!(
            workspace_for_call(Some("nuevo"), "viejo", true),
            "nuevo",
            "the binding moved the session and the workspace is there"
        );
    }

    #[test]
    fn the_frozen_id_stands_when_the_binding_matches_or_is_gone() {
        // The usual case: built with the same id the binding holds.
        assert_eq!(workspace_for_call(Some("mismo"), "mismo", true), "mismo");
        // A binding whose workspace was deleted is not a place to clone into.
        assert_eq!(workspace_for_call(Some("borrado"), "viejo", false), "viejo");
        // No binding at all, and blank values, change nothing.
        assert_eq!(workspace_for_call(None, "viejo", true), "viejo");
        assert_eq!(workspace_for_call(Some("  "), "viejo", true), "viejo");
    }
}
