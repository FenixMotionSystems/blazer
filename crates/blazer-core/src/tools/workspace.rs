use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{bail, Context, Result};
use chrono::Utc;
use serde::Serialize;
use serde_json::Value;
use tokio::fs;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use tokio::time::{timeout, Duration};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::process_tree::ChildTree;

/// Fields of a `workspace_exec` record that change on every run: the start
/// stamp, the elapsed time, and the three log paths (which carry the UTC run
/// stamp and a uuid). They are not part of the command's answer, so anything
/// comparing results has to drop those lines.
const PER_RUN_RESULT_FIELDS: &[&str] = &[
    "\"startedAt\":",
    "\"durationMs\":",
    "\"stdoutPath\":",
    "\"stderrPath\":",
    "\"recordPath\":",
];

/// Whether this line of the `workspace_exec` result is a per-run field rather
/// than part of the answer. Used by the repeat guard.
pub(crate) fn is_output_footer(line: &str) -> bool {
    let trimmed = line.trim_start();
    PER_RUN_RESULT_FIELDS
        .iter()
        .any(|field| trimmed.starts_with(field))
}

use blazer_common::sandbox::{
    bubblewrap_supported, build_bwrap_command, normalize_path, path_is_within,
    sanitized_path_value, ShellKind, WorkspaceManifest,
};

/// Parse a trailing `EXIT=<n>` line from stdout (as printed by a wrapped
/// `echo EXIT=$?`). Returns `Some(n)` only when the LAST non-empty line matches
/// exactly, so random content containing "EXIT=" mid-stream is ignored.
fn parse_exit_from_stdout(stdout: &str) -> Option<i32> {
    let last = stdout.lines().rev().find(|l| !l.trim().is_empty())?;
    let trimmed = last.trim();
    let rest = trimmed.strip_prefix("EXIT=")?;
    rest.trim().parse::<i32>().ok()
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct WorkspaceExecRecord {
    status: String,
    sandbox_mode: String,
    profile: String,
    command: String,
    cwd: String,
    /// CWD expressed relative to workspace_root — use this as source_path prefix for artifact_publish.
    relative_cwd: String,
    workspace_root: String,
    repo_dir: Option<String>,
    attachments_dir: String,
    artifacts_dir: String,
    scratch_dir: String,
    logs_dir: String,
    started_at: String,
    duration_ms: u64,
    exit_code: Option<i32>,
    stdout_path: String,
    stderr_path: String,
    record_path: String,
    stdout_preview: String,
    stderr_preview: String,
    notes: Vec<String>,
}

/// How much of a stream a `workspace_exec` result carries.
///
/// The runner spills anything longer to `logs/` at the same number, so what the
/// preview leaves out is always somewhere to read (lote 148).
const PREVIEW_CHARS: usize = 4_000;

/// Preview of a command's stdout/stderr for the model.
///
/// Cut on a boundary like every other capped text: program output is often
/// prose (a compiler error, a test summary), and half a word at the edge reads
/// as a truncated *stream* rather than a truncated preview.
fn preview_text(value: &str, max_chars: usize) -> String {
    if value.is_empty() {
        return String::new();
    }
    if value.chars().count() <= max_chars {
        return value.to_string();
    }
    let cap_bytes = value
        .char_indices()
        .nth(max_chars)
        .map(|(i, _)| i)
        .unwrap_or(value.len());
    format!(
        "{}…",
        blazer_common::text::truncate_on_boundary(value, cap_bytes).trim_end()
    )
}

/// The preview, and a line inside it saying where the rest went and how to read
/// it. A cut that does not say either leaves the model re-running the command
/// to see the next screenful (five passes of the same script on 06-12, lote
/// 148).
fn preview_with_rest(value: &str, max_chars: usize, stream: &str, rest: Option<&str>) -> String {
    let total = value.chars().count();
    if total <= max_chars {
        return value.to_string();
    }
    let head = preview_text(value, max_chars);
    match rest {
        Some(path) => format!(
            "{head}\n…[{stream}: {total} characters; the first {max_chars} are above. The whole \
             output is `{path}` — read it in chunks with read_file(path=\"{path}\", offset=N, \
             limit=200), where offset is a 1-indexed line, or narrow it with workspace_exec \
             (`sed -n '200,320p' {path}`).]"
        ),
        None => format!(
            "{head}\n…[{stream}: {total} characters; the first {max_chars} are above and there is \
             no file with the rest. Narrow the command (head/tail, grep, sed -n 'A,Bp') instead of \
             re-running it whole.]"
        ),
    }
}

fn parse_workspace_manifest(manifest: Option<&str>) -> Result<WorkspaceManifest> {
    let manifest = manifest
        .ok_or_else(|| anyhow::anyhow!("workspace_exec requires a host capabilities manifest"))?;
    let value: Value =
        serde_json::from_str(manifest).context("parsing host capabilities manifest")?;
    let runtime = value.get("runtime");
    let workspace = value
        .get("workspace")
        .ok_or_else(|| anyhow::anyhow!("host capabilities manifest is missing 'workspace'"))?;

    let root = workspace
        .get("root")
        .and_then(|value| value.as_str())
        .map(PathBuf::from)
        .filter(|path| !path.as_os_str().is_empty())
        .ok_or_else(|| anyhow::anyhow!("workspace_exec requires a session-bound workspace root"))?;

    let attachments_dir = workspace
        .get("attachmentsDir")
        .and_then(|value| value.as_str())
        .map(PathBuf::from)
        .ok_or_else(|| anyhow::anyhow!("workspace manifest is missing attachmentsDir"))?;
    let artifacts_dir = workspace
        .get("artifactsDir")
        .and_then(|value| value.as_str())
        .map(PathBuf::from)
        .ok_or_else(|| anyhow::anyhow!("workspace manifest is missing artifactsDir"))?;
    let scratch_dir = workspace
        .get("scratchDir")
        .and_then(|value| value.as_str())
        .map(PathBuf::from)
        .ok_or_else(|| anyhow::anyhow!("workspace manifest is missing scratchDir"))?;
    let logs_dir = workspace
        .get("logsDir")
        .and_then(|value| value.as_str())
        .map(PathBuf::from)
        .ok_or_else(|| anyhow::anyhow!("workspace manifest is missing logsDir"))?;
    let repo_dir = workspace
        .get("repoDir")
        .and_then(|value| value.as_str())
        .map(PathBuf::from)
        .filter(|path| !path.as_os_str().is_empty());

    Ok(WorkspaceManifest {
        surface: runtime
            .and_then(|value| value.get("surface"))
            .and_then(|value| value.as_str())
            .map(str::to_string),
        workspace_root: root,
        repo_dir,
        attachments_dir,
        artifacts_dir,
        scratch_dir,
        logs_dir,
    })
}

/// A runner-backed workspace: when the host capabilities manifest carries
/// `workspace.runner = { baseUrl, workspaceId }`, web-surface `workspace_exec`
/// runs the command in the blazer-runner sidecar's bubblewrap jail over HTTP
/// instead of spawning bwrap locally (which can't create namespaces inside the
/// server container). The bearer token is read from the environment, never from
/// the manifest, so it is never exposed to the model.
pub(crate) struct RunnerRef {
    pub(crate) base_url: String,
    pub(crate) workspace_id: String,
    /// Scope assigned by the server. It is never accepted from tool arguments.
    pub(crate) owner_scope: Option<String>,
}

pub(crate) fn parse_runner(manifest: Option<&str>) -> Option<RunnerRef> {
    let value: Value = serde_json::from_str(manifest?).ok()?;
    let runner = value.get("workspace")?.get("runner")?;
    let base_url = runner
        .get("baseUrl")?
        .as_str()?
        .trim()
        .trim_end_matches('/')
        .to_string();
    let workspace_id = runner.get("workspaceId")?.as_str()?.trim().to_string();
    if base_url.is_empty() || workspace_id.is_empty() {
        return None;
    }
    Some(RunnerRef {
        base_url,
        workspace_id,
        owner_scope: runner
            .get("ownerScope")
            .and_then(|v| v.as_str())
            .map(str::to_string)
            .filter(|s| !s.trim().is_empty()),
    })
}

/// The folder a runner-backed shell starts in when the model names none: the
/// job's repo.
///
/// The TUI's `bash` starts in the project the person opened; this is that rule
/// on the server, where the workspace root holds `repo/`, `scratch/`,
/// `artifacts/` and `logs/` and a bare `cargo test` at the root would only work
/// by accident. `None` leaves the runner's own default in place (scratch): a
/// runtime with no repo has nothing better to offer.
pub(crate) fn default_shell_cwd(manifest: Option<&str>) -> Option<String> {
    let value: Value = serde_json::from_str(manifest?).ok()?;
    value
        .get("workspace")?
        .get("repoDir")?
        .as_str()
        .map(str::trim)
        .filter(|dir| !dir.is_empty())
        .map(str::to_string)
}

/// Execute `command` in the runner's jail over HTTP and shape the result like the
/// local `workspace_exec` record so the agent sees a consistent payload.
///
/// `tool` is the tool that asked (`workspace_exec`, `bash`, `git`): it names the
/// caller in every error, and it decides whether the record carries the web
/// chat's instructions — pull the upload, reach for `workspace_exec` — which a
/// coder job's shell must not read, because it has none of those tools.
///
/// `timeout_ms` goes in the request body: the runner enforces it instead of its
/// own 300 s default, and the HTTP client below waits that long plus 30 s of
/// grace.
pub(crate) async fn execute_via_runner(
    runner: &RunnerRef,
    tool: &str,
    profile: &str,
    command: &str,
    requested_cwd: Option<&str>,
    timeout_ms: u64,
) -> Result<String> {
    let token = std::env::var("BLAZER_RUNNER_TOKEN")
        .ok()
        .filter(|t| !t.trim().is_empty());
    let mut body = serde_json::json!({
        "workspace_id": runner.workspace_id,
        "command": command,
        "profile": profile,
        "timeout_ms": timeout_ms,
    });
    if let Some(cwd) = requested_cwd.map(str::trim).filter(|c| !c.is_empty()) {
        body["cwd"] = Value::String(cwd.to_string());
    }

    let client = reqwest::Client::new();
    let mut req = client
        .post(format!("{}/exec", runner.base_url))
        .timeout(Duration::from_millis(timeout_ms.saturating_add(30_000)))
        .json(&body);
    if let Some(token) = token {
        req = req.bearer_auth(token);
    }

    let response = req
        .send()
        .await
        .with_context(|| format!("reaching blazer-runner at {}", runner.base_url))?;
    let status = response.status();
    let payload: Value = response
        .json()
        .await
        .context("blazer-runner returned a non-JSON response")?;

    if !status.is_success() {
        let err = payload
            .get("error")
            .and_then(|e| e.as_str())
            .unwrap_or("unknown runner error");
        bail!("{tool} (runner) failed: {err}");
    }

    let stdout = payload.get("stdout").and_then(|v| v.as_str()).unwrap_or("");
    let stderr = payload.get("stderr").and_then(|v| v.as_str()).unwrap_or("");
    // The runner cut the command at the requested budget: say so with the
    // applied limit, not with a bare exit code.
    let runner_timed_out = payload
        .get("timed_out")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if runner_timed_out {
        bail!(
            "{}",
            blazer_common::tools::timeout_error_message(tool, timeout_ms)
        );
    }
    // The runner's OOM watchdog killed the command because the machine was
    // short of memory. It is not a cap the command hit, and a bare SIGKILL
    // would read as a crash, so it gets its own words (lote 80) — the model
    // reads them and the conversation keeps them. Nobody else is told: the
    // inbox line this used to publish went with the decision of 13-12-2026.
    if payload
        .get("killed_by_watchdog")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        bail!(
            "{}",
            blazer_common::tools::oom_watchdog_error_message(tool)
        );
    }
    // The runner puts every command in a capped cgroup; when one of those caps
    // stopped it, the answer says which. A bare exit code would read as "the
    // command failed on its own" and the model would retry it as is (F1, 30-11).
    match payload.get("limit_exceeded").and_then(|v| v.as_str()) {
        Some("memory") => bail!(
            "{}",
            blazer_common::tools::memory_cap_error_message(
                tool,
                payload
                    .get("memory_cap_bytes")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0),
            )
        ),
        Some("processes") => bail!(
            "{}",
            blazer_common::tools::process_cap_error_message(
                tool,
                payload
                    .get("process_cap")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0),
            )
        ),
        _ => {}
    }
    let mut exit_code = payload.get("exit_code").and_then(|v| v.as_i64());
    // Honest exit: if the command wrapped itself with `echo EXIT=$?` (or similar)
    // and the shell exit is 0 because of the trailing echo, prefer the real code
    if exit_code == Some(0) || exit_code.is_none() {
        if let Some(real) = parse_exit_from_stdout(stdout) {
            exit_code = Some(i64::from(real));
        }
    }
    let status_label = if exit_code == Some(0) { "ok" } else { "failed" };
    let cwd_display = requested_cwd
        .map(str::trim)
        .filter(|c| !c.is_empty())
        .unwrap_or("scratch")
        .to_string();
    // The runner is the only side that can see its own disk, so the nested
    // `scratch/scratch/` folder comes back in its answer (absent in an older
    // runner: then there is nothing to warn about).
    let nested_scratch = payload
        .get("nested_scratch")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    let mut notes = vec![
        "Ran inside the blazer-runner sidecar's bubblewrap jail — isolated to this workspace, with network.".to_string(),
    ];
    // The rest of the record is the web chat's job, and only its own tool reads
    // it: pulling an upload, publishing an artifact, reaching for
    // `workspace_exec`. A coder job's `bash` and `git` run in the same jail and
    // have none of those tools, so those notes would name what it does not have
    // (lote 166).
    if tool == "workspace_exec" {
        notes.push("Write final user-facing files into artifacts/; use scratch/ for intermediate work; clone repos into repo/.".to_string());
        notes.push("read_file/list_dir/grep/glob see this workspace's repo/, attachments/, artifacts/, scratch/ and logs/ (read_file takes offset and limit, in lines); reach for workspace_exec to run things.".to_string());
        // Where the person's files are, in the first answer of a session: the
        // command starts in `scratch/` and the attachments are NOT inside it, so
        // the first three commands of 06-12 failed on paths (lote 148).
        let attachments_dir = payload
            .get("attachments_dir")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if !attachments_dir.is_empty() {
            let relative = attachments_dir
                .rsplit_once('/')
                .map(|(_, last)| last)
                .unwrap_or("attachments");
            notes.push(format!(
                "Uploaded attachments are not in `scratch/`: they are in `{relative}/` at the workspace root \
                 (absolute: `{attachments_dir}`). From the starting folder that is `../{relative}/`, so \
                 `unzip ../{relative}/file.zip` or first `cd ..`."
            ));
        }
    }
    notes.extend(placement_notes(&cwd_display, nested_scratch));

    // What a preview leaves out is kept in the workspace, and the cut says so:
    // paging through a run by running it again cost five calls for one dump
    // (lote 148).
    let stdout_file = payload.get("stdout_file").and_then(|v| v.as_str());
    let stderr_file = payload.get("stderr_file").and_then(|v| v.as_str());

    let record = serde_json::json!({
        "status": status_label,
        "sandboxMode": "bubblewrap_runner_sidecar",
        "profile": profile,
        "command": command,
        "cwd": cwd_display,
        "relativeCwd": cwd_display,
        "exitCode": exit_code,
        "stdoutPreview": preview_with_rest(stdout, PREVIEW_CHARS, "stdout", stdout_file),
        "stderrPreview": preview_with_rest(stderr, PREVIEW_CHARS, "stderr", stderr_file),
        "stdoutFile": stdout_file,
        "stderrFile": stderr_file,
        "notes": notes,
    });
    Ok(serde_json::to_string_pretty(&record)?)
}

/// Promote the current (ephemeral) runner workspace to persistent so it stops
/// being garbage-collected. The agent calls this after proposing it to the user;
/// because the tool is permissioned, the approval prompt *is* the user's accept.
pub async fn persist(args: &Value, manifest: Option<&str>) -> Result<String> {
    let Some(runner) = parse_runner(manifest) else {
        bail!("workspace_persist is only available for a runner-backed workspace");
    };
    let name = args
        .get("name")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let token = std::env::var("BLAZER_RUNNER_TOKEN")
        .ok()
        .filter(|t| !t.trim().is_empty());
    let mut body = serde_json::json!({});
    if let Some(name) = name {
        body["name"] = Value::String(name.to_string());
    }
    if let Some(owner_scope) = &runner.owner_scope {
        body["owner_scope"] = Value::String(owner_scope.clone());
    }

    let client = reqwest::Client::new();
    let mut req = client
        .post(format!(
            "{}/workspace/{}/persist",
            runner.base_url, runner.workspace_id
        ))
        .timeout(Duration::from_secs(20))
        .json(&body);
    if let Some(token) = token {
        req = req.bearer_auth(token);
    }
    let response = req
        .send()
        .await
        .with_context(|| format!("reaching blazer-runner at {}", runner.base_url))?;
    let status = response.status();
    let payload: Value = response.json().await.context("runner returned non-JSON")?;
    if !status.is_success() {
        let err = payload
            .get("error")
            .and_then(|e| e.as_str())
            .unwrap_or("unknown");
        bail!("workspace_persist failed: {err}");
    }

    let record = serde_json::json!({
        "status": "ok",
        "persisted": true,
        "workspaceId": runner.workspace_id,
        "name": payload.get("name"),
        "notes": [
            "This workspace is now persistent — it will no longer be garbage-collected.",
            "Bring WORKSPACE.md (the workspace's skill doc) up to date so it records what's here, how to use it, and any gotchas for next time.",
            "Consider saving a short reusable recipe with skill_write(category='workspace') describing what this workspace is for and its setup steps.",
        ],
    });
    Ok(serde_json::to_string_pretty(&record)?)
}

/// Copy a session attachment into the active workspace's attachments/ directory.
/// The file lives on the server (sessions volume) and is pushed to the runner via
/// the server's `put_attachment` helper — the runner never mounts the sessions volume.
pub async fn put_attachment(args: &Value, manifest: Option<&str>) -> Result<String> {
    let Some(runner) = parse_runner(manifest) else {
        bail!("workspace_put_attachment requires a runner-backed workspace");
    };
    let attachment_id = args
        .get("attachment_id")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow::anyhow!("workspace_put_attachment requires an attachment_id"))?;

    // Extract session_id from the manifest — the server needs it to locate the file.
    let value: Value = serde_json::from_str(manifest.unwrap_or("{}"))?;
    let session_id = value
        .get("workspace")
        .and_then(|w| w.get("sessionId"))
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            anyhow::anyhow!("workspace_put_attachment: sessionId not found in manifest")
        })?;

    // Forward to the server which holds the file and can push it to the runner.
    let server_base = std::env::var("BLAZER_SERVER_URL")
        .ok()
        .map(|v| v.trim().trim_end_matches('/').to_string())
        .filter(|v| !v.is_empty())
        .ok_or_else(|| {
            anyhow::anyhow!("BLAZER_SERVER_URL not set — cannot reach server to push attachment")
        })?;

    let client = reqwest::Client::new();
    let body = serde_json::json!({
        "tool_name": "workspace_put_attachment",
        "args": {
            "session_id": session_id,
            "attachment_id": attachment_id,
            "runner_base_url": runner.base_url,
            "runner_workspace_id": runner.workspace_id,
        }
    });
    let mut request = client
        .post(format!("{server_base}/api/tools/execute"))
        .timeout(Duration::from_secs(60))
        .json(&body);
    if let Some(token) = crate::tools::internal_server_token() {
        request = request.bearer_auth(token);
    }
    let resp = request
        .send()
        .await
        .context("failed to reach server for workspace_put_attachment")?;

    let status = resp.status();
    let payload: Value = resp.json().await.context("server returned non-JSON")?;
    if !status.is_success() {
        let err = payload
            .get("error")
            .and_then(|e| e.as_str())
            .unwrap_or("unknown server error");
        bail!("workspace_put_attachment failed: {err}");
    }
    let output = payload
        .get("output")
        .and_then(|v| v.as_str())
        .unwrap_or("done");
    Ok(output.to_string())
}

/// Run OCR (glmocr) on a session attachment, server-side. Unlike put_attachment
/// this needs no runner — glmocr lives on the server — so there is no runner guard.
pub async fn ocr(args: &Value, manifest: Option<&str>) -> Result<String> {
    let attachment_id = args
        .get("attachment_id")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow::anyhow!("ocr requires an attachment_id"))?;

    let value: Value = serde_json::from_str(manifest.unwrap_or("{}"))?;
    let session_id = value
        .get("workspace")
        .and_then(|w| w.get("sessionId"))
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow::anyhow!("ocr: sessionId not found in manifest"))?;

    let server_base = std::env::var("BLAZER_SERVER_URL")
        .ok()
        .map(|v| v.trim().trim_end_matches('/').to_string())
        .filter(|v| !v.is_empty())
        .ok_or_else(|| {
            anyhow::anyhow!("BLAZER_SERVER_URL not set — cannot reach server for ocr")
        })?;

    let client = reqwest::Client::new();
    let body = serde_json::json!({
        "tool_name": "ocr",
        "args": { "session_id": session_id, "attachment_id": attachment_id }
    });
    let mut request = client
        .post(format!("{server_base}/api/tools/execute"))
        .timeout(Duration::from_secs(180))
        .json(&body);
    if let Some(token) = crate::tools::internal_server_token() {
        request = request.bearer_auth(token);
    }
    let resp = request
        .send()
        .await
        .context("failed to reach server for ocr")?;
    let status = resp.status();
    let payload: Value = resp.json().await.context("server returned non-JSON")?;
    if !status.is_success() {
        let err = payload
            .get("error")
            .and_then(|e| e.as_str())
            .unwrap_or("unknown server error");
        bail!("ocr failed: {err}");
    }
    Ok(payload
        .get("output")
        .and_then(|v| v.as_str())
        .unwrap_or("done")
        .to_string())
}

/// Read a page window of a session attachment, server-side.
///
/// Like `ocr`, the conversion lives where the file does: the server owns the
/// session file store, the chunk cache and the OCR. This only validates the
/// request early and forwards it.
pub async fn read_attachment_pages(args: &Value, manifest: Option<&str>) -> Result<String> {
    let attachment_id = args
        .get("attachment_id")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow::anyhow!("read_attachment_pages requires an attachment_id"))?;
    let start = args
        .get("start")
        .and_then(|v| v.as_u64())
        .ok_or_else(|| anyhow::anyhow!("read_attachment_pages requires a start page"))?;
    let end = args
        .get("end")
        .and_then(|v| v.as_u64())
        .ok_or_else(|| anyhow::anyhow!("read_attachment_pages requires an end page"))?;
    if start == 0 || end < start {
        bail!("read_attachment_pages needs 1-based pages with start <= end");
    }

    let value: Value = serde_json::from_str(manifest.unwrap_or("{}"))?;
    let session_id = value
        .get("workspace")
        .and_then(|w| w.get("sessionId"))
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow::anyhow!("read_attachment_pages: sessionId not found in manifest"))?;

    let server_base = std::env::var("BLAZER_SERVER_URL")
        .ok()
        .map(|v| v.trim().trim_end_matches('/').to_string())
        .filter(|v| !v.is_empty())
        .ok_or_else(|| {
            anyhow::anyhow!("BLAZER_SERVER_URL not set — cannot reach server for read_attachment_pages")
        })?;

    let client = reqwest::Client::new();
    let body = serde_json::json!({
        "tool_name": "read_attachment_pages",
        "args": {
            "session_id": session_id,
            "attachment_id": attachment_id,
            "start": start,
            "end": end,
        }
    });
    let mut request = client
        .post(format!("{server_base}/api/tools/execute"))
        .timeout(Duration::from_secs(180))
        .json(&body);
    if let Some(token) = crate::tools::internal_server_token() {
        request = request.bearer_auth(token);
    }
    let resp = request
        .send()
        .await
        .context("failed to reach server for read_attachment_pages")?;
    let status = resp.status();
    let payload: Value = resp.json().await.context("server returned non-JSON")?;
    if !status.is_success() {
        let err = payload
            .get("error")
            .and_then(|e| e.as_str())
            .unwrap_or("unknown server error");
        bail!("read_attachment_pages failed: {err}");
    }
    Ok(payload
        .get("output")
        .and_then(|v| v.as_str())
        .unwrap_or("done")
        .to_string())
}

/// Render a page range of a PDF attachment to PNGs so a vision model can *see*
/// them. Unlike `ocr`, the rasteriser (poppler `pdftoppm`) lives in the runner,
/// not the server — so this REQUIRES a runner-backed workspace. The heavy lifting
/// (pull the PDF into the workspace, run pdftoppm in the jail, enumerate the
/// PNGs) happens on the server, which owns the runner client and the session
/// file store; this function only validates the request early and forwards it.
pub async fn render_pdf_pages(args: &Value, manifest: Option<&str>) -> Result<String> {
    let Some(runner) = parse_runner(manifest) else {
        bail!("render_pdf_pages requires a runner-backed workspace (poppler lives in the runner)");
    };
    let attachment_id = args
        .get("attachment_id")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow::anyhow!("render_pdf_pages requires an attachment_id"))?;
    let pages = args
        .get("pages")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            anyhow::anyhow!("render_pdf_pages requires a pages spec, e.g. \"6-10,13\"")
        })?;

    // Validate the spec (and the page cap) up front so a bad request fails fast
    // without pulling the PDF or hitting the runner. The server re-validates.
    blazer_common::tools::parse_page_spec(pages, blazer_common::tools::MAX_RENDER_PDF_PAGES)
        .map_err(|e| anyhow::anyhow!("invalid pages spec: {e}"))?;

    let value: Value = serde_json::from_str(manifest.unwrap_or("{}"))?;
    let session_id = value
        .get("workspace")
        .and_then(|w| w.get("sessionId"))
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow::anyhow!("render_pdf_pages: sessionId not found in manifest"))?;

    let server_base = std::env::var("BLAZER_SERVER_URL")
        .ok()
        .map(|v| v.trim().trim_end_matches('/').to_string())
        .filter(|v| !v.is_empty())
        .ok_or_else(|| {
            anyhow::anyhow!("BLAZER_SERVER_URL not set — cannot reach server for render_pdf_pages")
        })?;

    let client = reqwest::Client::new();
    let body = serde_json::json!({
        "tool_name": "render_pdf_pages",
        "args": {
            "session_id": session_id,
            "attachment_id": attachment_id,
            "pages": pages,
            "runner_base_url": runner.base_url,
            "runner_workspace_id": runner.workspace_id,
        }
    });
    let mut request = client
        .post(format!("{server_base}/api/tools/execute"))
        .timeout(Duration::from_secs(300))
        .json(&body);
    if let Some(token) = crate::tools::internal_server_token() {
        request = request.bearer_auth(token);
    }
    let resp = request
        .send()
        .await
        .context("failed to reach server for render_pdf_pages")?;
    let status = resp.status();
    let payload: Value = resp.json().await.context("server returned non-JSON")?;
    if !status.is_success() {
        let err = payload
            .get("error")
            .and_then(|e| e.as_str())
            .unwrap_or("unknown server error");
        bail!("render_pdf_pages failed: {err}");
    }
    Ok(payload
        .get("output")
        .and_then(|v| v.as_str())
        .unwrap_or("done")
        .to_string())
}

/// Rewrite a runner manifest so it points at workspace `new_id`.
///
/// The manifest bakes the workspace id AND every path derived from it
/// (`/workspaces/<id>/...`) when the agent is built, and `workspace_exec`, the
/// file tools' path policy and the runner-artifact tools all read it. That is why
/// a `workspace_manage` switch used to land only on the next turn (a new agent,
/// a new manifest). After a switch the executor swaps in this retargeted copy so
/// the very next tool call of the same turn already runs in the new workspace.
///
/// Only the `workspace` subtree changes. The old workspace's guide embedded under
/// `runner.skill.current` is replaced by a pointer, since it would now describe
/// the wrong workspace. `None` when the manifest is not runner-backed.
pub(crate) fn retarget_manifest(manifest: &str, new_id: &str) -> Option<String> {
    let mut value: Value = serde_json::from_str(manifest).ok()?;
    let workspace = value.get_mut("workspace")?;
    let old_id = workspace
        .get("runner")?
        .get("workspaceId")?
        .as_str()?
        .to_string();
    if old_id.is_empty() || new_id.is_empty() || old_id == new_id {
        return Some(manifest.to_string());
    }

    fn walk(node: &mut Value, old: &str, new: &str) {
        match node {
            Value::String(s) if s.contains(old) => *s = s.replace(old, new),
            Value::Array(items) => items.iter_mut().for_each(|v| walk(v, old, new)),
            Value::Object(map) => map.values_mut().for_each(|v| walk(v, old, new)),
            _ => {}
        }
    }
    walk(workspace, &old_id, new_id);

    if let Some(skill) = workspace
        .get_mut("runner")
        .and_then(|r| r.get_mut("skill"))
        .and_then(|s| s.as_object_mut())
    {
        skill.insert(
            "current".into(),
            Value::String(
                "(the workspace changed during this turn; its guide came with the workspace_manage result — workspace_guide action=read returns it again)"
                    .into(),
            ),
        );
    }
    serde_json::to_string_pretty(&value).ok()
}

/// Manage the session's runner workspace (list / attach / reset). Like
/// `put_attachment`, this is server-coordinated: the active-workspace binding and
/// the cross-session status live on the server, so the tool forwards to it. Only
/// meaningful for a runner-backed workspace.
///
/// Returns the text for the model and, when the action switched the session to
/// another workspace, that workspace's id (the server names it in a trailer, see
/// `blazer_common::tools::ACTIVE_WORKSPACE_MARKER`).
pub async fn manage(args: &Value, manifest: Option<&str>) -> Result<(String, Option<String>)> {
    let Some(runner) = parse_runner(manifest) else {
        bail!("workspace_manage is only available for a runner-backed workspace");
    };
    let value: Value = serde_json::from_str(manifest.unwrap_or("{}"))?;
    let session_id = value
        .get("workspace")
        .and_then(|w| w.get("sessionId"))
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow::anyhow!("workspace_manage: sessionId not found in manifest"))?;

    let server_base = std::env::var("BLAZER_SERVER_URL")
        .ok()
        .map(|v| v.trim().trim_end_matches('/').to_string())
        .filter(|v| !v.is_empty())
        .ok_or_else(|| {
            anyhow::anyhow!("BLAZER_SERVER_URL not set — cannot reach server for workspace_manage")
        })?;

    let action = args
        .get("action")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("list");

    let mut fwd = serde_json::json!({
        "session_id": session_id,
        "runner_base_url": runner.base_url,
        "runner_workspace_id": runner.workspace_id,
        "action": action,
    });
    for key in ["template", "workspace_id", "name", "url", "branch"] {
        if let Some(v) = args.get(key) {
            fwd[key] = v.clone();
        }
    }
    // A clone waits on the network inside the runner (the server gives it
    // 120 s); every other action is a quick bookkeeping call.
    let timeout = if action == "clone" { 150 } else { 60 };

    let client = reqwest::Client::new();
    let mut request = client
        .post(format!("{server_base}/api/tools/execute"))
        .timeout(Duration::from_secs(timeout))
        .json(&serde_json::json!({ "tool_name": "workspace_manage", "args": fwd }));
    if let Some(token) = crate::tools::internal_server_token() {
        request = request.bearer_auth(token);
    }
    let resp = request
        .send()
        .await
        .context("failed to reach server for workspace_manage")?;
    let status = resp.status();
    let payload: Value = resp.json().await.context("server returned non-JSON")?;
    if !status.is_success()
        || !payload
            .get("success")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
    {
        let err = payload
            .get("error")
            .and_then(|e| e.as_str())
            .unwrap_or("unknown server error");
        bail!("workspace_manage failed: {err}");
    }
    let output = payload
        .get("output")
        .and_then(|v| v.as_str())
        .unwrap_or("done");
    Ok(blazer_common::tools::split_active_workspace_marker(output))
}

fn blocked_workspace_command(command: &str) -> Option<&'static str> {
    let lowered = command.trim_start().to_lowercase();
    [
        "sudo ", "sudo\t", "su ", "reboot", "shutdown", "poweroff", "mkfs", "dd ",
    ]
    .into_iter()
    .find(|candidate| lowered == *candidate || lowered.starts_with(candidate))
}

async fn default_profile_dir(profile: &str, manifest: &WorkspaceManifest) -> Result<PathBuf> {
    match profile {
        "git_lab" => {
            if manifest.is_web_surface() {
                let dir = manifest.scratch_dir.join("git_lab").join("workspace");
                fs::create_dir_all(&dir).await?;
                return Ok(dir);
            }
            if let Some(repo_dir) = &manifest.repo_dir {
                Ok(repo_dir.clone())
            } else {
                let dir = manifest
                    .scratch_dir
                    .join("git_lab")
                    .join(Uuid::new_v4().to_string());
                fs::create_dir_all(&dir).await?;
                Ok(dir)
            }
        }
        "docs_lab" | "python_lab" | "general" => {
            let dir = manifest.scratch_dir.join(profile).join("workspace");
            fs::create_dir_all(&dir).await?;
            Ok(dir)
        }
        other => {
            let dir = manifest.scratch_dir.join(other).join("workspace");
            fs::create_dir_all(&dir).await?;
            Ok(dir)
        }
    }
}

async fn resolve_cwd(
    requested: Option<&str>,
    profile: &str,
    manifest: &WorkspaceManifest,
) -> Result<PathBuf> {
    let fallback = default_profile_dir(profile, manifest).await?;
    let target = match requested.map(str::trim).filter(|value| !value.is_empty()) {
        Some(path) => {
            let candidate = PathBuf::from(path);
            if candidate.is_absolute() {
                candidate
            } else {
                manifest.workspace_root.join(candidate)
            }
        }
        None => fallback,
    };

    let allowed_roots = [
        Some(manifest.attachments_dir.clone()),
        Some(manifest.artifacts_dir.clone()),
        Some(manifest.scratch_dir.clone()),
        Some(manifest.logs_dir.clone()),
        if manifest.is_web_surface() {
            None
        } else {
            manifest.repo_dir.clone()
        },
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>();

    if !allowed_roots.iter().any(|root| {
        path_is_within(&target, root.as_path())
            || match (normalize_path(&target), normalize_path(root)) {
                (Ok(t), Ok(r)) => t == r,
                _ => false,
            }
    }) {
        return Err(anyhow::anyhow!(
            "workspace_exec cwd must stay within attachments, scratch, artifacts, logs, or repo when the host allows it"
        ));
    }

    fs::create_dir_all(&target)
        .await
        .with_context(|| format!("creating workspace_exec directory {}", target.display()))?;

    Ok(target)
}

/// The command's cwd as the model should read it: relative to the workspace
/// root, the frame every other tool (`artifact_publish`, the file tools) counts
/// from. `.` means it ran at the root.
fn relative_cwd_label(cwd: &Path, workspace_root: &Path) -> String {
    cwd.strip_prefix(workspace_root)
        .unwrap_or(cwd)
        .display()
        .to_string()
}

/// Where the command ran, said in words, and the warning for the folder slip
/// the model makes when it repeats a prefix it is already inside (`scratch/x`
/// from inside `scratch/`, which is how `scratch/scratch/` appeared on 29-11).
///
/// Both lines are facts of the run and are built here alone, so the local path
/// and the runner path tell the model the same thing: the runner cannot be
/// looked at from here, so it reports the nested folder in its own answer and
/// this function only words it.
fn placement_notes(relative_cwd: &str, nested_scratch: bool) -> Vec<String> {
    let mut notes = Vec::new();
    // A caller passes `cwd` as it likes, so `scratch/` and `scratch` are the
    // same folder and both read as one slash in the note.
    let folder = relative_cwd.trim_end_matches('/');
    // An absolute cwd (a caller that passed a host path) is left unremarked:
    // naming it would invite the model to reuse it, and that path is not stable.
    // `has_root`, not `is_absolute`: on Windows `/workspaces/w/scratch` has a
    // root and is not absolute, and the note would name a host path (lote 130).
    if !folder.is_empty() && folder != "." && !Path::new(folder).has_root() {
        notes.push(format!(
            "cwd: `{folder}/` — this command ran inside `{folder}/` (relative to the workspace root), not at \
             the root: a bare file name like `frutas.csv` already lands there, and a path that repeats the \
             folder you are already in lands one level too deep."
        ));
    }
    if nested_scratch {
        notes.push(
            "This workspace now has a `scratch/scratch/` folder: a command repeated the `scratch/` prefix \
             although it already ran inside `scratch/`, so those files sit one level too deep. Read them under \
             `scratch/scratch/`, or move them up (from inside `scratch/`: `mv scratch/* . && rmdir scratch`)."
                .to_string(),
        );
    }
    notes
}

fn build_workspace_command(command: &str) -> Command {
    let cmd = match ShellKind::detect() {
        ShellKind::Pwsh => {
            let mut c = Command::new("pwsh");
            c.args(["-NoProfile", "-NonInteractive", "-Command", command]);
            c
        }
        ShellKind::PowerShell => {
            let mut c = Command::new("powershell");
            c.args(["-NoProfile", "-NonInteractive", "-Command", command]);
            c
        }
        ShellKind::Bash => {
            let mut c = Command::new("bash");
            c.args(["-lc", command]);
            c
        }
        ShellKind::Cmd => {
            let mut c = Command::new("cmd");
            c.args(["/C", command]);
            c
        }
    };
    cmd
}

async fn write_log_file(path: &Path, content: &str) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).await?;
    }
    let mut file = fs::File::create(path).await?;
    file.write_all(content.as_bytes()).await?;
    file.flush().await?;
    Ok(())
}

/// Execute `command` in the session workspace.
///
/// The timeout comes from `args.timeout_ms`, resolved with the shared rules:
/// no `timeout_ms` means the 120 s default budget; a larger ask is clamped to
/// the 600 s cap. When the budget expires the command is cut with an error —
/// unless the model configured no timeout, in which case the command falls to
/// background (it keeps running and the model gets a task_id to poll).
pub async fn execute(
    args: &Value,
    manifest: Option<&str>,
    injection_tx: Option<tokio::sync::mpsc::UnboundedSender<String>>,
    cancel: Option<CancellationToken>,
) -> Result<String> {
    let timeout_ms = blazer_common::tools::resolve_timeout_ms(
        args.get("timeout_ms").and_then(|value| value.as_u64()),
    );
    run_workspace_exec(args, timeout_ms, manifest, injection_tx, cancel).await
}

/// Local core with an explicit budget, split out so tests can drive the
/// timeout without waiting out the 120 s default.
async fn run_workspace_exec(
    args: &Value,
    timeout_ms: u64,
    manifest: Option<&str>,
    injection_tx: Option<tokio::sync::mpsc::UnboundedSender<String>>,
    cancel: Option<CancellationToken>,
) -> Result<String> {
    let command = args
        .get("command")
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| anyhow::anyhow!("Missing 'command' argument"))?;

    if let Some(blocked) = blocked_workspace_command(command) {
        return Err(anyhow::anyhow!(
            "workspace_exec refuses command prefix '{}'",
            blocked.trim()
        ));
    }

    let profile = args
        .get("profile")
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("general")
        .to_string();
    let requested_cwd = args.get("cwd").and_then(|value| value.as_str());
    let configured = args
        .get("timeout_ms")
        .and_then(|value| value.as_u64())
        .is_some();

    // Runner-backed path: when a runner workspace is wired in (web surface), run
    // the command in the sidecar's jail over HTTP instead of local bwrap.
    if let Some(runner) = parse_runner(manifest) {
        return execute_via_runner(
            &runner,
            "workspace_exec",
            &profile,
            command,
            requested_cwd,
            timeout_ms,
        )
        .await;
    }

    let manifest = parse_workspace_manifest(manifest)?;

    // The runner's jail is the web chat's executor, and behind it there is no
    // local path: the server has no shell of its own (AGENTS.md), and inside its
    // container bwrap cannot build the jail either. A web surface whose
    // manifest carries no runner is a chat whose executor is off or down, and
    // the answer says that instead of running the command here and failing
    // later for an unrelated reason (decision of 11-12, question 22.1).
    if manifest.is_web_surface() {
        return Err(anyhow::anyhow!(
            "The sandboxed executor (blazer-runner) is down: the web chat has no shell of its own \
             and runs nothing outside the runner's jail, so nothing was executed. Tell the person; \
             if this server has a supervisor for it, the runner can be brought back from the \
             server's pieces."
        ));
    }

    // Ensure infrastructure directories exist before sandbox mounts them
    fs::create_dir_all(&manifest.attachments_dir).await?;
    fs::create_dir_all(&manifest.artifacts_dir).await?;
    fs::create_dir_all(&manifest.scratch_dir).await?;
    fs::create_dir_all(&manifest.logs_dir).await?;

    let cwd = resolve_cwd(requested_cwd, &profile, &manifest).await?;

    let scratch_home = manifest.scratch_dir.join(".home");
    let scratch_tmp = manifest.scratch_dir.join(".tmp");
    fs::create_dir_all(&scratch_home).await?;
    fs::create_dir_all(&scratch_tmp).await?;
    fs::create_dir_all(&manifest.logs_dir).await?;

    let started_at = Utc::now().to_rfc3339();
    let run_id = Uuid::new_v4().to_string();
    let prefix = format!("{}-{}", Utc::now().format("%Y%m%dT%H%M%S"), run_id);
    let stdout_path = manifest.logs_dir.join(format!("{}.stdout.log", prefix));
    let stderr_path = manifest.logs_dir.join(format!("{}.stderr.log", prefix));
    let record_path = manifest.logs_dir.join(format!("{}.json", prefix));

    let using_bwrap = manifest.is_web_surface() && bubblewrap_supported();
    let mut cmd = if using_bwrap {
        tokio::process::Command::from(build_bwrap_command(
            command,
            &cwd,
            &manifest,
            &scratch_home,
            &scratch_tmp,
            &profile,
        ))
    } else {
        let mut cmd = build_workspace_command(command);
        cmd.current_dir(&cwd);
        cmd.env_clear();
        cmd.env("PATH", sanitized_path_value());
        cmd.env(
            "LANG",
            std::env::var("LANG")
                .ok()
                .filter(|value| !value.trim().is_empty())
                .unwrap_or_else(|| "C.UTF-8".into()),
        );
        cmd.env("HOME", &scratch_home);
        cmd.env("TMPDIR", &scratch_tmp);
        cmd.env("TMP", &scratch_tmp);
        cmd.env("TEMP", &scratch_tmp);
        cmd.env("BLAZER_WORKSPACE_ROOT", &manifest.workspace_root);
        cmd.env("BLAZER_ATTACHMENTS_DIR", &manifest.attachments_dir);
        cmd.env("BLAZER_ARTIFACTS_DIR", &manifest.artifacts_dir);
        cmd.env("BLAZER_SCRATCH_DIR", &manifest.scratch_dir);
        cmd.env("BLAZER_LOGS_DIR", &manifest.logs_dir);
        cmd.env("BLAZER_WORKSPACE_EXEC_PROFILE", &profile);
        if let Some(repo_dir) = &manifest.repo_dir {
            cmd.env("BLAZER_REPO_DIR", repo_dir);
        }
        cmd
    };

    // The command writes straight to its log files; the record reads them back
    // below, and a command that falls to background keeps writing where the
    // model (and the background registry) can follow.
    let stdout_file = std::fs::File::create(&stdout_path)?;
    let stderr_file = std::fs::File::create(&stderr_path)?;
    cmd.stdout(std::process::Stdio::from(stdout_file));
    cmd.stderr(std::process::Stdio::from(stderr_file));

    let started = Instant::now();

    let (status, exit_code, stdout, stderr, notes) = match ChildTree::spawn(cmd) {
        Err(error) => (
            "spawn_error".to_string(),
            None,
            String::new(),
            format!("workspace_exec failed to spawn the process: {error}"),
            vec![
                "The process failed before completing; inspect stderrPreview for details."
                    .to_string(),
            ],
        ),
        Ok(mut child) => {
            let cancel = cancel.unwrap_or_default();
            let waited = tokio::select! {
                biased;
                _ = cancel.cancelled() => {
                    child.stop().await;
                    bail!("workspace_exec cancelled: the turn was stopped.");
                }
                waited = timeout(Duration::from_millis(timeout_ms), child.wait()) => waited,
            };
            match waited {
                Ok(Ok(exit_status)) => {
                    let stdout = fs::read_to_string(&stdout_path).await.unwrap_or_default();
                    let stderr = fs::read_to_string(&stderr_path).await.unwrap_or_default();
                    let mut exit_code = exit_status.code();
                    // Honest exit: prefer EXIT=<n> printed at end of stdout when the
                    // shell exit is 0 only because of a trailing `echo EXIT=$?`.
                    if exit_code == Some(0) || exit_code.is_none() {
                        if let Some(real) = parse_exit_from_stdout(&stdout) {
                            exit_code = Some(real);
                        }
                    }
                    let status = if exit_code == Some(0) { "ok" } else { "failed" };
                    let mut notes = vec![
                "Attachments are inputs; prefer writing final user-facing outputs into artifacts.".to_string(),
                "Use scratch for intermediate files, extraction work, conversions, or temporary scripts.".to_string(),
                if using_bwrap {
                    "This run used bubblewrap on Linux to confine execution to the session artifact workspace.".to_string()
                } else if manifest.is_web_surface() {
                    "bubblewrap was unavailable, so this web-surface run used the constrained process fallback rooted in the session workspace.".to_string()
                } else {
                    "This run used the normal workspace process model for a non-web surface.".to_string()
                },
            ];
                    notes.extend(placement_notes(
                        &relative_cwd_label(&cwd, &manifest.workspace_root),
                        manifest.scratch_dir.join("scratch").is_dir(),
                    ));
                    (status.to_string(), exit_code, stdout, stderr, notes)
                }
                Ok(Err(error)) => {
                    let stderr =
                        format!("workspace_exec failed to collect the process status: {error}");
                    (
                        "spawn_error".to_string(),
                        None,
                        String::new(),
                        stderr,
                        vec![
                            "The process failed before completing; inspect stderrPreview for details."
                                .to_string(),
                        ],
                    )
                }
                Err(_) => {
                    if configured {
                        // The model chose this budget: stop the whole tree so
                        // it doesn't become an orphan, and report the applied
                        // limit.
                        child.stop().await;
                        bail!(
                            "{}",
                            blazer_common::tools::timeout_error_message(
                                "workspace_exec",
                                timeout_ms
                            )
                        );
                    }
                    // No configured timeout: the default budget expired — hand
                    // the command to the background registry instead of
                    // killing it, so a long build keeps running and the model
                    // can poll it.
                    let task_id = Uuid::new_v4().to_string();
                    let pid = child.id();
                    crate::tools::task_registry::global_registry().insert_watched(
                        crate::tools::task_registry::BackgroundTask {
                            id: task_id.clone(),
                            command: command.to_string(),
                            status: crate::tools::task_registry::TaskStatus::Running,
                            log_path: stdout_path.clone(),
                            pid,
                            started_at: Utc::now(),
                            completed_at: None,
                        },
                        injection_tx.as_ref(),
                    );
                    let tid = task_id.clone();
                    tokio::spawn(async move {
                        let status = child.wait().await;
                        let exit_code = status.ok().and_then(|s| s.code()).unwrap_or(-1);
                        let task_status = if exit_code == 0 {
                            crate::tools::task_registry::TaskStatus::Completed(exit_code)
                        } else {
                            crate::tools::task_registry::TaskStatus::Failed(format!(
                                "exit code {exit_code}"
                            ))
                        };
                        crate::tools::task_registry::global_registry()
                            .update_status_with_notification(
                                &tid,
                                task_status,
                                Some(Utc::now()),
                                injection_tx.as_ref(),
                            );
                    });
                    return Ok(format!(
                        "Command outlived its default {timeout_ms}ms timeout and moved to background.\n\
                         task_id: {task_id}\n\
                         stdout log: {}\n\
                         Use wait_task(\"{task_id}\") or read_task_output(\"{task_id}\") to check on it.",
                        stdout_path.display()
                    ));
                }
            }
        }
    };
    let duration_ms = started.elapsed().as_millis() as u64;

    write_log_file(&stdout_path, &stdout).await?;
    write_log_file(&stderr_path, &stderr).await?;

    let record = WorkspaceExecRecord {
        status,
        sandbox_mode: if using_bwrap {
            "bubblewrap_artifact_workspace".into()
        } else {
            "process_workspace".into()
        },
        profile,
        command: command.to_string(),
        cwd: cwd.display().to_string(),
        relative_cwd: relative_cwd_label(&cwd, &manifest.workspace_root),
        workspace_root: manifest.workspace_root.display().to_string(),
        repo_dir: manifest
            .repo_dir
            .as_ref()
            .map(|path| path.display().to_string()),
        attachments_dir: manifest.attachments_dir.display().to_string(),
        artifacts_dir: manifest.artifacts_dir.display().to_string(),
        scratch_dir: manifest.scratch_dir.display().to_string(),
        logs_dir: manifest.logs_dir.display().to_string(),
        started_at,
        duration_ms,
        exit_code,
        stdout_path: stdout_path.display().to_string(),
        stderr_path: stderr_path.display().to_string(),
        record_path: record_path.display().to_string(),
        stdout_preview: preview_with_rest(
            &stdout,
            PREVIEW_CHARS,
            "stdout",
            Some(&stdout_path.display().to_string()),
        ),
        stderr_preview: preview_with_rest(
            &stderr,
            PREVIEW_CHARS,
            "stderr",
            Some(&stderr_path.display().to_string()),
        ),
        notes,
    };

    write_log_file(&record_path, &serde_json::to_string_pretty(&record)?).await?;
    Ok(serde_json::to_string_pretty(&record)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A runner that answers one canned body per path and remembers what it was
    /// asked — enough for `execute_via_runner`, which only speaks `/exec`.
    async fn pretend_runner(
        answers: Vec<(&'static str, &'static str)>,
    ) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                let answers = answers.clone();
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 8192];
                    let read = socket.read(&mut buf).await.unwrap_or(0);
                    let head = String::from_utf8_lossy(&buf[..read]).to_string();
                    let path = head
                        .lines()
                        .next()
                        .and_then(|line| line.split_whitespace().nth(1))
                        .unwrap_or("")
                        .to_string();
                    let body = answers
                        .iter()
                        .find(|(route, _)| *route == path)
                        .map(|(_, body)| *body)
                        .unwrap_or("{}");
                    let reply = format!(
                        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = socket.write_all(reply.as_bytes()).await;
                });
            }
        });
        format!("http://{addr}")
    }

    /// A command the watchdog killed is an error for the model and **nothing
    /// else**: the person is not told through the inbox any more (decision of
    /// 13-12-2026, which undid the notice of 11-12). The watchdog is the
    /// executor's own guard, and what the person needs is in the conversation
    /// the turn already carries; a phone buzzing for a command the machine
    /// chose to kill was noise.
    #[tokio::test]
    async fn a_command_the_watchdog_killed_is_an_error_and_not_a_notice() {
        let base = pretend_runner(vec![(
            "/exec",
            r#"{"stdout":"","stderr":"","exit_code":null,"killed_by_watchdog":true}"#,
        )])
        .await;
        let manifest = serde_json::json!({
            "workspace": {
                "runner": { "baseUrl": base, "workspaceId": "ws-notice" }
            }
        })
        .to_string();
        let runner = parse_runner(Some(&manifest)).expect("a runner block");

        let error = execute_via_runner(
            &runner,
            "workspace_exec",
            "general",
            "cargo build",
            None,
            5_000,
        )
        .await
        .expect_err("a watchdog kill is an error");
        assert!(error.to_string().contains("watchdog"), "{error}");
    }

    /// The decision at the source, because the notice's absence leaves no
    /// behaviour to assert: nothing here publishes a `PersonNotice` any more,
    /// and the bus it published on is gone with it (13-12-2026 undid the inbox
    /// line of 11-12).
    #[test]
    fn the_watchdog_does_not_reach_the_person_s_inbox() {
        let source = include_str!("workspace.rs");
        // Assembled so this assertion does not match itself.
        let publish = concat!("notices", "::publish");
        assert!(
            !source.contains(publish),
            "a command the executor killed is an error in the conversation, \
             not a notice in the person's inbox"
        );
        assert!(
            !std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src/notices.rs")).exists(),
            "the notice bus existed for that one notice; with the notice gone it goes too"
        );
    }

    #[test]
    fn parse_exit_from_stdout_reads_trailing_exit_line() {
        assert_eq!(parse_exit_from_stdout("hello\nEXIT=0\n"), Some(0));
        assert_eq!(parse_exit_from_stdout("hello\nEXIT=2\n"), Some(2));
        assert_eq!(parse_exit_from_stdout("EXIT=1"), Some(1));
        assert_eq!(parse_exit_from_stdout("no exit here"), None);
        assert_eq!(parse_exit_from_stdout("EXIT=notanumber\n"), None);
        assert_eq!(
            parse_exit_from_stdout("EXIT=3\nbut more text after\n"),
            None
        );
        assert_eq!(parse_exit_from_stdout(""), None);
    }

    #[test]
    fn blocked_prefixes_are_detected() {
        assert_eq!(blocked_workspace_command("sudo apt update"), Some("sudo "));
        assert_eq!(blocked_workspace_command("reboot"), Some("reboot"));
        assert!(blocked_workspace_command("python3 script.py").is_none());
    }

    #[test]
    fn parse_runner_reads_block_and_ignores_absence() {
        let with = r#"{"workspace":{"runner":{"baseUrl":"http://blazer-runner:5100/","workspaceId":"abc-123"}}}"#;
        let r = parse_runner(Some(with)).expect("runner block present");
        assert_eq!(r.base_url, "http://blazer-runner:5100"); // trailing slash trimmed
        assert_eq!(r.workspace_id, "abc-123");
        // No runner block, empty fields, or no manifest → None (local bwrap path).
        assert!(parse_runner(Some(r#"{"workspace":{"root":"/x"}}"#)).is_none());
        assert!(parse_runner(Some(
            r#"{"workspace":{"runner":{"baseUrl":"","workspaceId":""}}}"#
        ))
        .is_none());
        assert!(parse_runner(None).is_none());
    }

    fn runner_manifest(id: &str) -> String {
        serde_json::json!({
            "runtime": { "surface": "web" },
            "workspace": {
                "root": format!("/workspaces/{id}"),
                "repoDir": format!("/workspaces/{id}/repo"),
                "scratchDir": format!("/workspaces/{id}/scratch"),
                "sessionId": "sess-1",
                "runner": {
                    "baseUrl": "http://runner:5100",
                    "workspaceId": id,
                    "skill": { "file": "WORKSPACE.md", "current": "OLD WORKSPACE GUIDE" }
                }
            },
            "memory": { "note": "mentions nothing of the workspace" }
        })
        .to_string()
    }

    // A switch must retarget every path the executor derives from the manifest,
    // not just the id, or exec would run in the new workspace while file tools
    // stayed confined to the old one.
    #[test]
    fn retarget_manifest_moves_the_id_and_every_derived_path() {
        let old = "11111111-1111-1111-1111-111111111111";
        let new = "22222222-2222-2222-2222-222222222222";
        let out = retarget_manifest(&runner_manifest(old), new).unwrap();
        assert!(!out.contains(old), "the old id must not survive: {out}");
        let runner = parse_runner(Some(&out)).unwrap();
        assert_eq!(runner.workspace_id, new);
        assert_eq!(runner.base_url, "http://runner:5100");
        let v: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["workspace"]["root"], format!("/workspaces/{new}"));
        assert_eq!(v["workspace"]["repoDir"], format!("/workspaces/{new}/repo"));
        assert_eq!(v["workspace"]["sessionId"], "sess-1");
        // The old workspace's guide no longer describes where we are.
        let current = v["workspace"]["runner"]["skill"]["current"]
            .as_str()
            .unwrap();
        assert!(!current.contains("OLD WORKSPACE GUIDE") && current.contains("workspace_guide"));
        assert_eq!(v["memory"]["note"], "mentions nothing of the workspace");
    }

    #[test]
    fn retarget_manifest_is_a_noop_for_the_same_id_and_none_without_a_runner() {
        let id = "11111111-1111-1111-1111-111111111111";
        let m = runner_manifest(id);
        assert_eq!(retarget_manifest(&m, id).unwrap(), m);
        assert!(retarget_manifest(r#"{"workspace":{"root":"/x"}}"#, id).is_none());
        assert!(retarget_manifest("not json", id).is_none());
    }

    fn local_manifest(temp: &tempfile::TempDir) -> String {
        serde_json::json!({
            "workspace": {
                "root": temp.path(),
                "repoDir": temp.path().join("repo"),
                "attachmentsDir": temp.path().join("attachments"),
                "artifactsDir": temp.path().join("artifacts"),
                "scratchDir": temp.path().join("scratch"),
                "logsDir": temp.path().join("logs"),
            }
        })
        .to_string()
    }

    // The model's timeout_ms is the budget that applies: sleep 2 cut at
    // 1000 ms, spared at 5000 ms.
    #[tokio::test]
    async fn workspace_exec_honors_the_models_timeout_ms() {
        let dir = tempfile::tempdir().unwrap();
        for sub in ["repo", "scratch", "artifacts", "logs", "attachments"] {
            std::fs::create_dir_all(dir.path().join(sub)).unwrap();
        }
        let manifest = local_manifest(&dir);

        let err = execute(
            &serde_json::json!({"command": "sleep 2", "timeout_ms": 1000}),
            Some(&manifest),
            None,
            None,
        )
        .await
        .expect_err("1000ms must cut a 2s sleep");
        let msg = err.to_string();
        assert!(
            msg.contains("1000"),
            "the error states the applied limit, got: {msg}"
        );
        assert!(
            msg.contains("timeout_ms"),
            "the error reminds about timeout_ms, got: {msg}"
        );
        assert!(
            msg.contains("background"),
            "the error reminds about background, got: {msg}"
        );

        let out = execute(
            &serde_json::json!({"command": "sleep 2", "timeout_ms": 5000}),
            Some(&manifest),
            None,
            None,
        )
        .await
        .expect("sleep 2 must finish inside 5000ms");
        assert!(
            out.contains("\"status\": \"ok\""),
            "a run inside its budget succeeds: {out}"
        );
    }

    // With no timeout_ms configured, the default budget (120 s) is not a kill
    // order: the command falls to background. Driven with a short injected
    // budget so the test does not wait out the default.
    #[tokio::test]
    async fn workspace_exec_without_a_configured_timeout_falls_to_background() {
        let dir = tempfile::tempdir().unwrap();
        for sub in ["repo", "scratch", "artifacts", "logs", "attachments"] {
            std::fs::create_dir_all(dir.path().join(sub)).unwrap();
        }
        let manifest = local_manifest(&dir);

        let out = run_workspace_exec(
            &serde_json::json!({"command": "sleep 2"}),
            1000,
            Some(&manifest),
            None,
            None,
        )
        .await
        .expect("no configured timeout must fall to background, not error");
        assert!(
            out.contains("moved to background"),
            "the command reports the move to background, got: {out}"
        );
        assert!(
            out.contains("task_id"),
            "the model gets a task_id to poll, got: {out}"
        );
    }

    // The folder has to be legible at a glance: the model skims a paragraph of
    // prose, so the first note opens with a bare `cwd:` line naming the folder
    // the command ran in.
    #[test]
    fn the_folder_note_opens_with_the_cwd_line() {
        let first = placement_notes("scratch", false)
            .into_iter()
            .next()
            .expect("a cwd note");
        assert!(first.starts_with("cwd: `scratch/`"), "got: {first}");
    }

    // What a caller passes as `cwd` is echoed, so a trailing slash must not
    // become `scratch//` in the note. The root has nothing to warn about there
    // (that is where `scratch/frutas.csv` is the right path), and a host path is
    // left alone rather than inviting the model to reuse it.
    #[test]
    fn the_note_about_the_folder_holds_up_for_odd_cwds() {
        let note = placement_notes("scratch/", false).join("\n");
        assert!(note.contains("`scratch/`"), "got: {note}");
        assert!(!note.contains("//"), "got: {note}");
        assert!(placement_notes(".", false).is_empty());
        assert!(placement_notes("", false).is_empty());
        assert!(placement_notes("/workspaces/w/scratch", false).is_empty());
    }

    /// The notes a `workspace_exec` record hands the model, joined for reading
    /// like the model reads them.
    #[cfg(unix)]
    fn notes_of(record: &str) -> String {
        let value: Value = serde_json::from_str(record).expect("the record is JSON");
        value["notes"]
            .as_array()
            .expect("the record carries notes")
            .iter()
            .filter_map(|note| note.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[cfg(unix)]
    fn local_workspace() -> (tempfile::TempDir, String) {
        let dir = tempfile::tempdir().unwrap();
        for sub in ["repo", "scratch", "artifacts", "logs", "attachments"] {
            std::fs::create_dir_all(dir.path().join(sub)).unwrap();
        }
        let manifest = local_manifest(&dir);
        (dir, manifest)
    }

    // Inkling, 29-11: it wrote `cat > scratch/frutas.csv` even though the
    // command already ran inside scratch/, so the file landed in
    // scratch/scratch/. The folder a command starts in has to be in the record
    // the model reads back — a note, not a bare field it can skim past.
    // Unix only: the command is POSIX shell (`printf`, `mkdir -p`, `&&`), and
    // on Windows the same field is written by PowerShell or `cmd`, which do not
    // speak it. The notes are built from the paths the run created, so the
    // logic under test is the same on every platform (lote 130).
    #[cfg(unix)]
    #[tokio::test]
    async fn workspace_exec_says_which_folder_the_command_ran_in() {
        let (_dir, manifest) = local_workspace();

        let out = execute(
            &serde_json::json!({"command": "printf ok"}),
            Some(&manifest),
            None,
            None,
        )
        .await
        .expect("a printf runs");
        let record: Value = serde_json::from_str(&out).unwrap();
        let relative_cwd = record["relativeCwd"].as_str().unwrap();
        let notes = notes_of(&out);

        assert!(
            notes.contains(&format!("`{relative_cwd}/`")),
            "the notes name the folder the command ran in ({relative_cwd}), got: {notes}"
        );
        assert!(
            notes.contains("one level too deep"),
            "the notes say what repeating that folder costs, got: {notes}"
        );
        assert!(
            !notes.contains("scratch/scratch/"),
            "a clean run must not cry wolf about scratch/scratch/, got: {notes}"
        );
    }

    // The other half: the slip itself. Inkling's `cat > scratch/frutas.csv`
    // created scratch/scratch/frutas.csv and the record said nothing, so the
    // mistake went on unnoticed. The run still succeeds — it is a warning, not
    // a refusal.
    #[cfg(unix)]
    #[tokio::test]
    async fn workspace_exec_warns_when_the_run_left_scratch_scratch() {
        let (_dir, manifest) = local_workspace();

        let out = execute(
            &serde_json::json!({
                "command": "mkdir -p scratch && printf 'a,b\\n' > scratch/frutas.csv",
                "cwd": "scratch",
            }),
            Some(&manifest),
            None,
            None,
        )
        .await
        .expect("the command itself runs");
        let record: Value = serde_json::from_str(&out).unwrap();
        let notes = notes_of(&out);

        assert_eq!(record["status"], "ok", "the run is not a failure: {out}");
        assert!(
            notes.contains("scratch/scratch/"),
            "the notes name the folder the slip created, got: {notes}"
        );
        assert!(
            notes.contains("mv scratch/* ."),
            "the notes say how to put the files back, got: {notes}"
        );
    }

    /// Decision of 11-12, question 22.1: on the web surface the runner's jail is
    /// the executor, and there is no local path — the server has no shell of its
    /// own (AGENTS.md), and inside its container bwrap cannot build the jail
    /// anyway. With no runner in the manifest the answer is a refusal that says
    /// so, instead of a command that fails later for an unrelated reason.
    #[tokio::test]
    async fn the_web_chat_refuses_to_run_without_its_executor() {
        let dir = tempfile::tempdir().unwrap();
        for sub in ["repo", "scratch", "artifacts", "logs", "attachments"] {
            std::fs::create_dir_all(dir.path().join(sub)).unwrap();
        }
        let manifest = serde_json::json!({
            "runtime": { "surface": "web", "workload": "chat" },
            "workspace": {
                "root": dir.path(),
                "repoDir": dir.path().join("repo"),
                "attachmentsDir": dir.path().join("attachments"),
                "artifactsDir": dir.path().join("artifacts"),
                "scratchDir": dir.path().join("scratch"),
                "logsDir": dir.path().join("logs"),
            }
        })
        .to_string();

        let error = execute(
            &serde_json::json!({ "command": "echo hi" }),
            Some(&manifest),
            None,
            None,
        )
        .await
        .expect_err("the web chat has no local executor to fall back to");
        let message = error.to_string();
        assert!(message.contains("blazer-runner"), "{message}");
        assert!(
            message.contains("down"),
            "it says the executor is down: {message}"
        );
        assert_eq!(
            std::fs::read_dir(dir.path().join("logs")).unwrap().count(),
            0,
            "nothing ran and nothing was recorded"
        );
    }
}
