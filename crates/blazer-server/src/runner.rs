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
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use anyhow::{Context, Result};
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

fn runner_token() -> Option<String> {
    std::env::var("BLAZER_RUNNER_TOKEN")
        .ok()
        .filter(|t| !t.trim().is_empty())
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

fn bindings_file(dir: &Path) -> PathBuf {
    dir.join("runner-session-bindings.json")
}

/// Serialise access to the bindings file (read-modify-write must not interleave).
fn bindings_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

fn load_bindings(path: &Path) -> HashMap<String, String> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

fn read_binding(path: &Path, session_id: &str) -> Option<String> {
    let _guard = bindings_lock().lock().unwrap();
    load_bindings(path)
        .get(session_id)
        .cloned()
        .filter(|value| !value.is_empty())
}

fn write_binding(path: &Path, session_id: &str, workspace_id: &str) {
    let _guard = bindings_lock().lock().unwrap();
    let mut map = load_bindings(path);
    map.insert(session_id.to_string(), workspace_id.to_string());
    persist_bindings(path, &map);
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
fn persist_bindings(path: &Path, map: &HashMap<String, String>) {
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
    let Ok(resp) = req.send().await else { return true };
    if !resp.status().is_success() {
        return true;
    }
    let Ok(value) = resp.json::<Value>().await else { return true };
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
) -> Option<RunnerWorkspace> {
    let base_url = runner_base_url()?;
    let path = bindings_file(bindings_dir);

    // 1. Fast in-memory cache (same process lifetime).
    if let Some(id) = cache().lock().unwrap().get(session_id).cloned() {
        return Some(RunnerWorkspace { base_url, workspace_id: id });
    }

    // 2. Durable binding from disk — survives restarts. Only reuse it if the
    //    workspace still exists on the runner (it may have been reaped).
    if let Some(id) = read_binding(&path, session_id) {
        if workspace_exists(&base_url, &id).await {
            cache()
                .lock()
                .unwrap()
                .insert(session_id.to_string(), id.clone());
            tracing::info!(session_id, workspace_id = %id, "reattached session to its runner workspace");
            return Some(RunnerWorkspace { base_url, workspace_id: id });
        }
        tracing::info!(session_id, stale = %id, "bound runner workspace was reaped; creating a fresh one");
    }

    // 3. No usable binding → create one and persist the binding.
    match create_workspace(&base_url, session_id).await {
        Ok(workspace_id) => {
            cache()
                .lock()
                .unwrap()
                .insert(session_id.to_string(), workspace_id.clone());
            write_binding(&path, session_id, &workspace_id);
            tracing::info!(session_id, workspace_id, "created runner workspace for session");
            Some(RunnerWorkspace { base_url, workspace_id })
        }
        Err(e) => {
            tracing::warn!("blazer-runner workspace ensure failed ({base_url}): {e}");
            None
        }
    }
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
        let count = cluster.get("workspaceIds").and_then(|v| v.as_array()).map(|a| a.len()).unwrap_or(0);
        let profile = cluster.get("profile").and_then(|p| p.as_str()).unwrap_or("");
        if count >= 3 && !profile.is_empty() {
            return Some(format!(
                "{count} throwaway '{profile}' workspaces are piling up. If this kind of work recurs, at a natural stopping point propose keeping ONE as a persistent workspace (workspace_persist) instead of spawning a fresh ephemeral each time."
            ));
        }
    }
    None
}

async fn create_workspace(base_url: &str, session_id: &str) -> Result<String> {
    // Ephemeral so the idle reaper cleans it up; the `repo_analysis` profile seeds
    // a WORKSPACE.md and signals "clone & investigate" as the default intent.
    let body = json!({ "kind": "ephemeral", "name": session_id, "profile": "repo_analysis" });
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
        let err = value.get("error").and_then(|e| e.as_str()).unwrap_or("unknown");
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
pub async fn put_attachment(
    ws: &RunnerWorkspace,
    absolute_path: &std::path::Path,
    file_name: &str,
) -> Result<String> {
    use base64::Engine;
    let bytes = tokio::fs::read(absolute_path)
        .await
        .with_context(|| format!("reading attachment {}", absolute_path.display()))?;
    let content_b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);

    let client = reqwest::Client::new();
    let mut req = client
        .post(format!("{}/workspace/{}/put-file", ws.base_url, ws.workspace_id))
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
        let err = resp.text().await.unwrap_or_default();
        anyhow::bail!("runner put-file {status}: {err}");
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
        .get(format!("{}/workspace/{}/file", ws.base_url, ws.workspace_id))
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
    fn base_url_is_normalised_and_optional() {
        std::env::remove_var("BLAZER_RUNNER_URL");
        assert!(runner_base_url().is_none());
        std::env::set_var("BLAZER_RUNNER_URL", "http://blazer-runner:5100/");
        assert_eq!(runner_base_url().as_deref(), Some("http://blazer-runner:5100"));
        std::env::remove_var("BLAZER_RUNNER_URL");
    }

    #[test]
    fn durable_binding_roundtrips_and_forgets() {
        let dir = std::env::temp_dir().join(format!("blazer-bind-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = bindings_file(&dir);

        // Unknown session → no binding.
        assert!(read_binding(&path, "sess-1").is_none());

        // Write + read back; survives a fresh load (i.e. a "restart").
        write_binding(&path, "sess-1", "ws-aaa");
        write_binding(&path, "sess-2", "ws-bbb");
        assert_eq!(read_binding(&path, "sess-1").as_deref(), Some("ws-aaa"));
        assert_eq!(read_binding(&path, "sess-2").as_deref(), Some("ws-bbb"));

        // Re-binding overwrites.
        write_binding(&path, "sess-1", "ws-ccc");
        assert_eq!(read_binding(&path, "sess-1").as_deref(), Some("ws-ccc"));

        // Forget drops only the target.
        forget_session_binding(&dir, "sess-1");
        assert!(read_binding(&path, "sess-1").is_none());
        assert_eq!(read_binding(&path, "sess-2").as_deref(), Some("ws-bbb"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
