use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use anyhow::{bail, Context, Result};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::fs;
use uuid::Uuid;

#[derive(Debug, Clone)]
struct WorkspaceManifest {
    workspace_root: PathBuf,
    artifacts_dir: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ArtifactRecord {
    id: String,
    original_name: String,
    stored_name: String,
    relative_path: String,
    absolute_path: String,
    mime_type: String,
    kind: String,
    size_bytes: u64,
    created_at: String,
    text_preview: Option<String>,
    parse_status: String,
    label: Option<String>,
    source_path: Option<String>,
    publication_mode: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ArtifactListResponse {
    count: usize,
    artifacts_dir: String,
    artifacts: Vec<ArtifactRecord>,
}

fn normalize_path(path: &Path) -> anyhow::Result<PathBuf> {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !normalized.pop() {
                    return Err(anyhow::anyhow!(
                        "Path traversal detected: {} would escape the root",
                        path.display()
                    ));
                }
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    Ok(normalized)
}

fn path_is_within(path: &Path, root: &Path) -> bool {
    let canon_path =
        std::fs::canonicalize(path).unwrap_or_else(|_| normalize_path(path).unwrap_or_default());
    let canon_root =
        std::fs::canonicalize(root).unwrap_or_else(|_| normalize_path(root).unwrap_or_default());
    canon_path.starts_with(&canon_root)
}

/// A runner-backed workspace reference, mirrored from `workspace.rs`. When the
/// host manifest carries `workspace.runner = { baseUrl, workspaceId }` (web chat
/// with the blazer-runner sidecar) the artifact tools have no local `workspace.root`
/// to operate on — the real filesystem lives in the runner. In that case they
/// forward to the server, which fetches the file from the runner and registers it
/// in the session's download catalog.
struct RunnerRef {
    base_url: String,
    workspace_id: String,
}

fn parse_runner(manifest: Option<&str>) -> Option<RunnerRef> {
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
    })
}

fn session_id_from_manifest(manifest: Option<&str>) -> Option<String> {
    let value: Value = serde_json::from_str(manifest?).ok()?;
    value
        .get("workspace")?
        .get("sessionId")?
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// Forward an artifact tool to the server's `/api/tools/execute` (which holds the
/// session volume and can reach the runner). Mirrors `workspace.rs::put_attachment`:
/// the server URL comes from `BLAZER_SERVER_URL`; the bearer token is never read
/// from the manifest. `extra` carries the tool-specific args; session and runner
/// coordinates are injected here so the server can locate the file and the catalog.
/// Parse the body of a `/api/tools/execute` response. Split out from
/// `forward_to_server` so the failure path is unit-testable and, crucially,
/// surfaces the HTTP status + a body snippet when the body isn't JSON. The old
/// `resp.json().context("server returned non-JSON")` hid auth/proxy failures
/// (a 401 from the internal-token middleware, or an HTML error page from a
/// reverse proxy) behind a message that looked like a JSON-encoding bug.
fn parse_tool_execute_body(tool_name: &str, status: u16, body: &str) -> Result<Value> {
    match serde_json::from_str::<Value>(body) {
        Ok(value) => Ok(value),
        Err(_) => {
            let snippet: String = body.trim().chars().take(300).collect();
            if snippet.is_empty() {
                bail!("{tool_name} failed: server returned HTTP {status} with an empty, non-JSON body");
            }
            bail!(
                "{tool_name} failed: server returned HTTP {status} with non-JSON body: {snippet}"
            );
        }
    }
}

async fn forward_to_server(
    tool_name: &str,
    runner: &RunnerRef,
    session_id: &str,
    extra: Vec<(&str, Value)>,
) -> Result<String> {
    let server_base = std::env::var("BLAZER_SERVER_URL")
        .ok()
        .map(|v| v.trim().trim_end_matches('/').to_string())
        .filter(|v| !v.is_empty())
        .ok_or_else(|| {
            anyhow::anyhow!("BLAZER_SERVER_URL not set — cannot reach server to run {tool_name}")
        })?;

    let mut args = serde_json::Map::new();
    args.insert("session_id".into(), Value::String(session_id.to_string()));
    args.insert(
        "runner_base_url".into(),
        Value::String(runner.base_url.clone()),
    );
    args.insert(
        "runner_workspace_id".into(),
        Value::String(runner.workspace_id.clone()),
    );
    for (key, value) in extra {
        args.insert(key.to_string(), value);
    }

    let body = serde_json::json!({
        "tool_name": tool_name,
        "args": Value::Object(args),
    });

    let mut request = reqwest::Client::new()
        .post(format!("{server_base}/api/tools/execute"))
        .timeout(Duration::from_secs(120))
        .json(&body);
    if let Some(token) = crate::tools::internal_server_token() {
        request = request.bearer_auth(token);
    }
    let resp = request
        .send()
        .await
        .with_context(|| format!("failed to reach server for {tool_name}"))?;

    let status = resp.status();
    let raw = resp
        .text()
        .await
        .with_context(|| format!("failed to read response body for {tool_name}"))?;
    let payload: Value = parse_tool_execute_body(tool_name, status.as_u16(), &raw)?;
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
        bail!("{tool_name} failed: {err}");
    }
    Ok(payload
        .get("output")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string())
}

/// Extract the session id for a runner-backed manifest, erroring with a clear
/// message when it is somehow absent (it should always be present in runner mode).
fn runner_session_id(manifest: Option<&str>) -> Result<String> {
    session_id_from_manifest(manifest)
        .ok_or_else(|| anyhow::anyhow!("artifact tools (runner): sessionId not found in manifest"))
}

/// Best-effort DELETE to the runner's `/workspace/:id/file` endpoint.
/// Used after a successful `move_source` publish to clean up the source file
/// inside the runner workspace. Failures are logged but do not fail the publish
/// (the artifact already landed on the server).
async fn runner_delete_file(runner: &RunnerRef, rel_path: &str) {
    let token = std::env::var("BLAZER_RUNNER_TOKEN")
        .ok()
        .filter(|t| !t.trim().is_empty());
    let url = format!(
        "{}/workspace/{}/file?path={}",
        runner.base_url,
        runner.workspace_id,
        urlencoding::encode(rel_path)
    );
    let client = reqwest::Client::new();
    let mut req = client.delete(&url).timeout(Duration::from_secs(10));
    if let Some(token) = token {
        req = req.bearer_auth(token);
    }
    match req.send().await {
        Ok(resp) if !resp.status().is_success() => {
            tracing::warn!(
                status = %resp.status(),
                path = rel_path,
                "runner delete_file failed (best-effort)"
            );
        }
        Err(e) => {
            tracing::warn!(error = %e, path = rel_path, "runner delete_file request failed (best-effort)");
        }
        _ => {}
    }
}

fn parse_workspace_manifest(manifest: Option<&str>) -> Result<WorkspaceManifest> {
    let manifest = manifest
        .ok_or_else(|| anyhow::anyhow!("artifact tools require a host capabilities manifest"))?;
    let value: Value =
        serde_json::from_str(manifest).context("parsing host capabilities manifest")?;
    let workspace = value
        .get("workspace")
        .ok_or_else(|| anyhow::anyhow!("host capabilities manifest is missing 'workspace'"))?;

    let workspace_root = workspace
        .get("root")
        .and_then(|value| value.as_str())
        .map(PathBuf::from)
        .filter(|path| !path.as_os_str().is_empty())
        .ok_or_else(|| anyhow::anyhow!("artifact tools require a session-bound workspace root"))?;
    let artifacts_dir = workspace
        .get("artifactsDir")
        .and_then(|value| value.as_str())
        .map(PathBuf::from)
        .ok_or_else(|| anyhow::anyhow!("workspace manifest is missing artifactsDir"))?;

    Ok(WorkspaceManifest {
        workspace_root,
        artifacts_dir,
    })
}

pub async fn list(args: &Value, manifest: Option<&str>) -> Result<String> {
    if let Some(runner) = parse_runner(manifest) {
        let session_id = runner_session_id(manifest)?;
        let mut extra = Vec::new();
        if let Some(v) = args.get("path_prefix").cloned() {
            extra.push(("path_prefix", v));
        }
        if let Some(v) = args.get("kind").cloned() {
            extra.push(("kind", v));
        }
        if let Some(v) = args.get("limit").cloned() {
            extra.push(("limit", v));
        }
        return forward_to_server("artifact_list", &runner, &session_id, extra).await;
    }

    let manifest = parse_workspace_manifest(manifest)?;
    fs::create_dir_all(&manifest.artifacts_dir).await?;

    let path_prefix = args
        .get("path_prefix")
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from);
    let kind_filter = args
        .get("kind")
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| value.to_ascii_lowercase());
    let limit = args
        .get("limit")
        .and_then(|value| value.as_u64())
        .unwrap_or(50)
        .clamp(1, 200) as usize;

    let target_dir = match path_prefix {
        Some(prefix) => {
            let candidate = if prefix.is_absolute() {
                prefix
            } else {
                manifest.artifacts_dir.join(prefix)
            };
            let normalized = normalize_path(&candidate)?;
            if !path_is_within(&normalized, &manifest.artifacts_dir) {
                return Err(anyhow::anyhow!(
                    "artifact_list path_prefix must stay within the artifacts directory"
                ));
            }
            normalized
        }
        None => manifest.artifacts_dir.clone(),
    };

    let mut files = Vec::new();
    collect_artifact_files(&target_dir, &mut files)?;
    let mut artifacts = Vec::new();
    for path in files {
        let sidecar = artifact_sidecar_path(&path);
        let record = if sidecar.exists() {
            let text = fs::read_to_string(&sidecar).await?;
            serde_json::from_str::<ArtifactRecord>(&text)?
        } else {
            let record =
                build_artifact_record(&manifest, &path, None, None, None, "detected").await?;
            persist_artifact_record(&path, &record).await?;
            record
        };
        if let Some(filter) = &kind_filter {
            if record.kind.to_ascii_lowercase() != *filter {
                continue;
            }
        }
        artifacts.push(record);
    }

    artifacts.sort_by(|left, right| right.created_at.cmp(&left.created_at));
    artifacts.truncate(limit);

    Ok(serde_json::to_string_pretty(&ArtifactListResponse {
        count: artifacts.len(),
        artifacts_dir: manifest.artifacts_dir.display().to_string(),
        artifacts,
    })?)
}

pub async fn read(args: &Value, manifest: Option<&str>) -> Result<String> {
    if let Some(runner) = parse_runner(manifest) {
        let session_id = runner_session_id(manifest)?;
        let mut extra = Vec::new();
        if let Some(v) = args.get("path").cloned() {
            extra.push(("path", v));
        }
        if let Some(v) = args.get("offset").cloned() {
            extra.push(("offset", v));
        }
        if let Some(v) = args.get("limit").cloned() {
            extra.push(("limit", v));
        }
        return forward_to_server("artifact_read", &runner, &session_id, extra).await;
    }

    let manifest = parse_workspace_manifest(manifest)?;

    let path_arg = args
        .get("path")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .ok_or_else(|| {
            anyhow::anyhow!(
                "Missing 'path' argument (filename or relative path within artifacts dir)"
            )
        })?;

    let candidate = PathBuf::from(path_arg);
    let resolved = if candidate.is_absolute() {
        candidate
    } else {
        manifest.artifacts_dir.join(candidate)
    };
    let resolved = normalize_path(&resolved)?;

    if !path_is_within(&resolved, &manifest.artifacts_dir) {
        return Err(anyhow::anyhow!(
            "artifact_read path must stay within the artifacts directory"
        ));
    }
    if !resolved.exists() {
        return Err(anyhow::anyhow!(
            "Artifact not found: {}. Use artifact_list to see available artifacts.",
            path_arg
        ));
    }

    let offset = args.get("offset").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
    let limit = args
        .get("limit")
        .and_then(|v| v.as_u64())
        .map(|v| v as usize);

    let content = fs::read_to_string(&resolved)
        .await
        .map_err(|e| anyhow::anyhow!("Cannot read artifact '{}': {}", path_arg, e))?;

    let lines: Vec<&str> = content.lines().collect();
    let total = lines.len();
    let start = offset.min(total);
    let end = limit.map(|l| (start + l).min(total)).unwrap_or(total);
    let slice = lines[start..end].join("\n");

    Ok(format!(
        "artifact: {}\nlines: {}-{} of {}\n\n{}",
        resolved.display(),
        start + 1,
        end,
        total,
        slice
    ))
}

/// The file `artifact_publish` should publish, read from the tool args.
///
/// The schema advertises `source_path` and stays that way, but `path` is what
/// models write first (session `551fc2a6` lost a call to «Missing 'source_path'
/// argument» on an otherwise correct call). Both are read, and the documented
/// name wins when both arrive. Shared with the server, which resolves the very
/// same argument for runner-backed sessions.
pub fn source_path_arg(args: &Value) -> Option<String> {
    args.get("source_path")
        .or_else(|| args.get("path"))
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

pub async fn publish(args: &Value, manifest: Option<&str>) -> Result<String> {
    if let Some(runner) = parse_runner(manifest) {
        let session_id = runner_session_id(manifest)?;
        let move_source = args
            .get("move_source")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let source_path = source_path_arg(args);
        let mut extra = Vec::new();
        // Always forward under the advertised name: the server reads
        // `source_path` (or `path`), never an alias we invented here.
        if let Some(v) = source_path.clone() {
            extra.push(("source_path", Value::String(v)));
        }
        if let Some(v) = args.get("label").cloned() {
            extra.push(("label", v));
        }
        if let Some(v) = args.get("move_source").cloned() {
            extra.push(("move_source", v));
        }
        let result = forward_to_server("artifact_publish", &runner, &session_id, extra).await;
        // Best-effort: delete the source file in the runner after a successful move.
        if result.is_ok() && move_source {
            if let Some(src) = source_path {
                runner_delete_file(&runner, &src).await;
            }
        }
        return result;
    }

    let manifest = parse_workspace_manifest(manifest)?;
    fs::create_dir_all(&manifest.artifacts_dir).await?;

    let source_path =
        source_path_arg(args).ok_or_else(|| anyhow::anyhow!("Missing 'source_path' argument"))?;
    let label = args
        .get("label")
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let move_source = args
        .get("move_source")
        .and_then(|value| value.as_bool())
        .unwrap_or(false);

    let source_candidate = PathBuf::from(source_path);
    let source_path = if source_candidate.is_absolute() {
        source_candidate
    } else {
        manifest.workspace_root.join(source_candidate)
    };
    let source_path = std::fs::canonicalize(&source_path)
        .with_context(|| format!("Artifact source not found: {}", source_path.display()))?;
    if !path_is_within(&source_path, &manifest.workspace_root) {
        return Err(anyhow::anyhow!(
            "artifact_publish source_path must stay within the current session workspace"
        ));
    }
    if source_path.is_dir() {
        // Actionable on purpose: a bare "must be a file" sent one agent into a ~15-call
        // retry loop copying files around instead of archiving the directory once.
        return Err(anyhow::anyhow!(
            "artifact_publish source_path must be a file, not a directory. Archive it first \
             (e.g. `tar czf {name}.tgz {name}/` via workspace_exec), then publish the archive.",
            name = source_path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("dir")
        ));
    }

    let artifact_id = Uuid::new_v4().to_string();
    let target_path = if path_is_within(&source_path, &manifest.artifacts_dir) {
        source_path.clone()
    } else {
        let target_name = build_artifact_filename_unique(
            &artifact_id,
            &source_path,
            label,
            &manifest.artifacts_dir,
        );
        let target = manifest.artifacts_dir.join(target_name);
        if move_source {
            move_file_with_fallback(&source_path, &target).await?;
        } else {
            fs::copy(&source_path, &target).await?;
        }
        target
    };

    let publication_mode = if path_is_within(&source_path, &manifest.artifacts_dir) {
        "register"
    } else if move_source {
        "move"
    } else {
        "copy"
    };

    let record = build_artifact_record(
        &manifest,
        &target_path,
        Some(artifact_id),
        label,
        Some(source_path.display().to_string()),
        publication_mode,
    )
    .await?;
    persist_artifact_record(&target_path, &record).await?;
    Ok(serde_json::to_string_pretty(&record)?)
}

fn artifact_sidecar_path(path: &Path) -> PathBuf {
    let file_name = path
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("artifact");
    path.with_file_name(format!("{}.artifact.json", file_name))
}

async fn persist_artifact_record(path: &Path, record: &ArtifactRecord) -> Result<()> {
    let sidecar = artifact_sidecar_path(path);
    fs::write(&sidecar, serde_json::to_string_pretty(record)?).await?;
    Ok(())
}

fn collect_artifact_files(dir: &Path, files: &mut Vec<PathBuf>) -> Result<()> {
    if !dir.exists() {
        return Ok(());
    }
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() {
            collect_artifact_files(&path, files)?;
            continue;
        }
        let file_name = path
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or("");
        if file_name.ends_with(".artifact.json") {
            continue;
        }
        files.push(path);
    }
    Ok(())
}

fn build_artifact_filename(_artifact_id: &str, source_path: &Path, label: Option<&str>) -> String {
    let original_name = source_path
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("artifact.bin");
    let original_ext = preserved_extension(original_name).unwrap_or_default();
    let mut base = label
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(sanitize_filename)
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| sanitize_filename(original_name));
    // A label's punctuation lands AFTER its extension and sanitizes to `_`:
    // "Informe tecnico (.md)" published as `....md_`, the MIME guess then
    // reading `md_` (application/octet-stream, 2026-10-21). Trailing
    // underscores carry no information in a file name, so drop them before
    // deciding whether the extension is already there.
    while base.ends_with('_') {
        base.pop();
    }
    // Append the extension unless the name already carries it. The old guard was
    // `!base.contains('.')`, which silently dropped it from any label holding a
    // dot of its own: "informe v1.2" of a PDF published as `informe_v1.2`, and
    // the browser then had no idea what to open.
    let already_suffixed = base
        .to_ascii_lowercase()
        .ends_with(&format!(".{}", original_ext.to_ascii_lowercase()));
    if !original_ext.is_empty() && !already_suffixed {
        base.push('.');
        base.push_str(original_ext);
    }
    // Use the clean name. If it collides, append the first 8 chars of the UUID.
    // The UUID lives in the sidecar JSON as the logical ID, not in the filename.
    base
}

fn build_artifact_filename_unique(
    artifact_id: &str,
    source_path: &Path,
    label: Option<&str>,
    artifacts_dir: &Path,
) -> String {
    let name = build_artifact_filename(artifact_id, source_path, label);
    if !artifacts_dir.join(&name).exists() {
        return name;
    }
    // Collision: insert short UUID prefix before the extension (char-safe: a
    // short or non-ASCII id must not panic).
    let short_id = crate::char_safe_prefix(artifact_id, 8);
    // Split on the same extension the name was built with. `Path::file_stem`
    // would cut `backup.tar.gz` into `backup.tar` + `gz` and produce
    // `backup.tar-a1b2c3d4.gz`, which no longer reads as a tarball.
    match preserved_extension(&name) {
        Some(ext) => {
            let stem = &name[..name.len() - ext.len() - 1];
            format!("{stem}-{short_id}.{ext}")
        }
        None => format!("{name}-{short_id}"),
    }
}

async fn move_file_with_fallback(from: &Path, to: &Path) -> Result<()> {
    if let Some(parent) = to.parent() {
        fs::create_dir_all(parent).await?;
    }
    match fs::rename(from, to).await {
        Ok(()) => Ok(()),
        Err(_) => {
            fs::copy(from, to).await?;
            fs::remove_file(from).await?;
            Ok(())
        }
    }
}

async fn build_artifact_record(
    manifest: &WorkspaceManifest,
    path: &Path,
    preferred_id: Option<String>,
    label: Option<&str>,
    source_path: Option<String>,
    publication_mode: &str,
) -> Result<ArtifactRecord> {
    let file_name = path
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("artifact.bin")
        .to_string();
    let mime_type = guess_mime_type(&file_name).to_string();
    let kind = classify_file_kind(&file_name, &mime_type);
    let metadata = fs::metadata(path).await?;
    let created_at = metadata
        .modified()
        .ok()
        .map(chrono::DateTime::<Utc>::from)
        .unwrap_or_else(Utc::now)
        .to_rfc3339();
    let bytes = fs::read(path).await.unwrap_or_default();
    let (text_preview, parse_status) = extract_preview(&bytes, &file_name, &mime_type, &kind);
    let relative_path = path
        .strip_prefix(&manifest.workspace_root)
        .ok()
        .map(|value| value.display().to_string())
        .unwrap_or_else(|| path.display().to_string());
    let artifact_id = preferred_id.unwrap_or_else(|| Uuid::new_v4().to_string());

    Ok(ArtifactRecord {
        id: artifact_id,
        original_name: file_name.clone(),
        stored_name: file_name,
        relative_path,
        absolute_path: path.display().to_string(),
        mime_type,
        kind,
        size_bytes: metadata.len(),
        created_at,
        text_preview,
        parse_status,
        label: label.map(ToOwned::to_owned),
        source_path,
        publication_mode: publication_mode.to_string(),
    })
}

fn sanitize_filename(name: &str) -> String {
    // Still a whitelist — nothing unexpected reaches the filesystem. It just
    // stops being an ASCII-only one: `is_alphanumeric` covers Unicode letters
    // and digits, so "librería" survives instead of arriving as "librer_a".
    // Restricting to A-Z mangled every language that isn't English for no
    // safety benefit, since path separators and control characters are excluded
    // either way.
    let mut sanitized = name
        .chars()
        .map(|ch| {
            if ch.is_alphanumeric() || matches!(ch, '.' | '_' | '-') {
                ch
            } else {
                '_'
            }
        })
        .collect::<String>();
    // Dots survive the whitelist because real extensions need them, which means
    // ".." survives it too — and `artifacts_dir.join("..")` is the parent
    // directory, not a file. Anything that is only dots and underscores carries
    // no name, so treat it the same as an empty one.
    if sanitized
        .trim_matches(|ch| ch == '_' || ch == '.')
        .is_empty()
    {
        sanitized = "artifact.bin".to_string();
    }
    sanitized
}

/// Compound extensions kept whole. `Path::extension` returns only the segment
/// after the last dot, so a `.tar.gz` was published as `.gz` — which hides that
/// it is a tarball and makes the download open with the wrong tool.
const COMPOUND_EXTENSIONS: &[&str] = &[
    ".tar.gz", ".tar.bz2", ".tar.xz", ".tar.zst", ".tar.lz4", ".user.js", ".d.ts",
];

/// Extension to preserve for `name`, compound ones included, without the dot.
///
/// Borrowed from `name` rather than built from the table, so the caller's own
/// casing survives: `Backup.TAR.GZ` keeps `TAR.GZ` instead of being rewritten
/// to lowercase. The index arithmetic is safe because every entry in
/// [`COMPOUND_EXTENSIONS`] is ASCII, so lowercasing cannot change byte length.
fn preserved_extension(name: &str) -> Option<&str> {
    let lower = name.to_ascii_lowercase();
    if let Some(compound) = COMPOUND_EXTENSIONS
        .iter()
        .find(|ext| lower.ends_with(*ext) && lower.len() > ext.len())
    {
        // `+ 1` drops the leading dot, matching `Path::extension`.
        return Some(&name[name.len() - compound.len() + 1..]);
    }
    Path::new(name)
        .extension()
        .and_then(|value| value.to_str())
        .filter(|value| !value.is_empty())
}

fn guess_mime_type(name: &str) -> &'static str {
    match name
        .rsplit('.')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "pdf" => "application/pdf",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "md" => "text/markdown",
        "txt" | "log" => "text/plain",
        "json" => "application/json",
        "csv" => "text/csv",
        "html" => "text/html",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        // 3D / CAD
        "stl" => "model/stl",
        "step" | "stp" => "model/step",
        "obj" => "model/obj",
        "gltf" => "model/gltf+json",
        "glb" => "model/gltf-binary",
        "3mf" => "model/3mf",
        "dxf" => "image/vnd.dxf",
        "fcstd" => "application/x-freecad",
        // Archives
        "zip" => "application/zip",
        "tar" => "application/x-tar",
        "gz" => "application/gzip",
        "7z" => "application/x-7z-compressed",
        // Firmware / binary
        "bin" | "hex" | "elf" | "uf2" => "application/octet-stream",
        _ => "application/octet-stream",
    }
}

fn classify_file_kind(name: &str, mime_type: &str) -> String {
    let ext = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "svg" => "image",
        "mp3" | "wav" | "m4a" | "ogg" | "flac" => "audio",
        "mp4" | "mov" | "avi" | "mkv" | "webm" => "video",
        "pdf" => "pdf",
        "docx" => "docx",
        "xlsx" | "xls" | "csv" => "spreadsheet",
        "pptx" | "ppt" => "presentation",
        "md" => "markdown",
        "stl" | "step" | "stp" | "obj" | "gltf" | "glb" | "3mf" | "dxf" | "fcstd" => "3d",
        "zip" | "tar" | "gz" | "7z" => "archive",
        "bin" | "hex" | "elf" | "uf2" => "firmware",
        "rs" | "ts" | "tsx" | "js" | "jsx" | "py" | "go" | "java" | "c" | "cpp" | "h" | "hpp"
        | "json" | "toml" | "yaml" | "yml" | "xml" | "html" | "css" | "sql" | "sh" => "code",
        "txt" | "log" => "text",
        _ if mime_type.starts_with("image/") => "image",
        _ if mime_type.starts_with("audio/") => "audio",
        _ if mime_type.starts_with("video/") => "video",
        _ if mime_type.starts_with("text/") => "text",
        _ => "binary",
    }
    .to_string()
}

fn extract_preview(
    bytes: &[u8],
    name: &str,
    mime_type: &str,
    kind: &str,
) -> (Option<String>, String) {
    match kind {
        "text" | "markdown" | "code" | "spreadsheet" => match String::from_utf8(bytes.to_vec()) {
            Ok(text) => (Some(truncate_preview(&text)), "parsed_text".to_string()),
            Err(_) => (None, "binary_or_non_utf8".to_string()),
        },
        "pdf" => (
            Some(format!(
                "PDF artifact stored at {}. Use document tools or download it for full rendering.",
                name
            )),
            "pdf_stored".to_string(),
        ),
        "image" => (
            Some(format!(
                "Image artifact stored ({}). Download or preview it through the client surface.",
                mime_type
            )),
            "image_stored".to_string(),
        ),
        "audio" => (
            Some("Audio artifact stored.".to_string()),
            "audio_stored".to_string(),
        ),
        "video" => (
            Some("Video artifact stored.".to_string()),
            "video_stored".to_string(),
        ),
        "presentation" => (
            Some("Presentation artifact stored.".to_string()),
            "presentation_stored".to_string(),
        ),
        "docx" => (
            Some("DOCX artifact stored.".to_string()),
            "docx_stored".to_string(),
        ),
        "3d" => (
            Some(format!(
                "3D/CAD artifact stored ({}). Download to open in your 3D tool.",
                name
            )),
            "3d_stored".to_string(),
        ),
        "archive" => (
            Some(format!("Archive stored ({}).", name)),
            "archive_stored".to_string(),
        ),
        "firmware" => (
            Some(format!("Firmware/binary artifact stored ({}).", name)),
            "firmware_stored".to_string(),
        ),
        _ => (
            Some("Binary artifact stored.".to_string()),
            "binary_stored".to_string(),
        ),
    }
}

fn truncate_preview(text: &str) -> String {
    let normalized = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if normalized.chars().count() <= 400 {
        return normalized;
    }
    format!(
        "{}…",
        normalized.chars().take(400).collect::<String>().trim()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_within_rejects_escape() {
        let root = PathBuf::from("/tmp/root");
        assert!(path_is_within(
            &PathBuf::from("/tmp/root/artifacts/x"),
            &root
        ));
        assert!(!path_is_within(
            &PathBuf::from("/tmp/root/../etc/passwd"),
            &root
        ));
    }

    #[test]
    fn parse_runner_detects_block_and_ignores_local() {
        // Runner-backed manifest (web chat with the sidecar): root is dropped, a
        // runner block is present → the artifact tools take the forwarding path.
        let runner_manifest = r#"{"workspace":{"sessionId":"sess-1","runner":{"baseUrl":"http://blazer-runner:5100/","workspaceId":"abc-123"}}}"#;
        let r = parse_runner(Some(runner_manifest)).expect("runner block present");
        assert_eq!(r.base_url, "http://blazer-runner:5100"); // trailing slash trimmed
        assert_eq!(r.workspace_id, "abc-123");
        assert_eq!(
            session_id_from_manifest(Some(runner_manifest)).as_deref(),
            Some("sess-1")
        );

        // A local (non-runner) manifest with a real root → no runner branch.
        let local = r#"{"workspace":{"root":"/srv/sessions/x","artifactsDir":"/srv/sessions/x/artifacts"}}"#;
        assert!(parse_runner(Some(local)).is_none());
        // Empty fields and a missing manifest also fall back to the local path.
        assert!(parse_runner(Some(
            r#"{"workspace":{"runner":{"baseUrl":"","workspaceId":""}}}"#
        ))
        .is_none());
        assert!(parse_runner(None).is_none());
    }

    #[test]
    fn source_path_arg_reads_both_names_and_prefers_the_advertised_one() {
        // Session 551fc2a6: the model wrote {"path": "scratch/solicitud.pdf"} and
        // was told "Missing 'source_path' argument", then burned a second call on
        // the same file. `path` is the name nearly every model reaches for first,
        // so both are read.
        let alias_only = serde_json::json!({ "path": "scratch/solicitud.pdf" });
        assert_eq!(
            source_path_arg(&alias_only).as_deref(),
            Some("scratch/solicitud.pdf")
        );
        let advertised = serde_json::json!({ "source_path": " scratch/informe.pdf " });
        assert_eq!(
            source_path_arg(&advertised).as_deref(),
            Some("scratch/informe.pdf"),
            "surrounding whitespace must not become part of the filename"
        );
        // With both, the schema name wins: a model that corrects itself mid-call
        // gets the file it named last under the documented name.
        let both =
            serde_json::json!({ "path": "scratch/uno.pdf", "source_path": "scratch/dos.pdf" });
        assert_eq!(source_path_arg(&both).as_deref(), Some("scratch/dos.pdf"));
        // An empty or non-string value is not a path, whatever its name.
        for args in [
            serde_json::json!({}),
            serde_json::json!({ "path": "   " }),
            serde_json::json!({ "source_path": "" }),
            serde_json::json!({ "path": 3 }),
        ] {
            assert_eq!(source_path_arg(&args), None, "{args}");
        }
    }

    #[tokio::test]
    async fn publish_accepts_path_as_an_alias_of_source_path() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("scratch")).unwrap();
        std::fs::write(root.join("scratch/solicitud.pdf"), b"%PDF-1.7").unwrap();
        let manifest = serde_json::json!({
            "workspace": { "root": root, "artifactsDir": root.join("artifacts") }
        })
        .to_string();

        let out = publish(
            &serde_json::json!({ "path": "scratch/solicitud.pdf" }),
            Some(&manifest),
        )
        .await
        .expect("`path` must publish like `source_path`");
        assert!(out.contains("solicitud.pdf"), "{out}");
        assert!(
            root.join("artifacts/solicitud.pdf").exists(),
            "the alias must resolve to the same published file: {out}"
        );

        // Both names at once: `source_path` is the one the schema advertises.
        let out = publish(
            &serde_json::json!({
                "path": "scratch/no-existe.pdf",
                "source_path": "scratch/solicitud.pdf",
            }),
            Some(&manifest),
        )
        .await
        .expect("`source_path` must win over the `path` alias");
        assert!(out.contains("solicitud.pdf"), "{out}");

        // And the error message still names the advertised argument, so a model
        // that sends neither is pointed at the documented spelling.
        let err = publish(&serde_json::json!({ "label": "x" }), Some(&manifest))
            .await
            .expect_err("no path at all must fail");
        assert!(err.to_string().contains("source_path"), "{err}");
    }

    #[test]
    fn parse_tool_execute_body_accepts_valid_json() {
        let v = parse_tool_execute_body("artifact_publish", 200, r#"{"success":true}"#).unwrap();
        assert_eq!(v.get("success").and_then(|b| b.as_bool()), Some(true));
    }

    #[test]
    fn parse_tool_execute_body_surfaces_status_and_snippet_on_non_json() {
        // A 401 with a plain/HTML body (auth middleware or a proxy error page)
        // must not be hidden behind a generic "non-JSON" message — the status
        // code and body are what tell you it's an auth/proxy failure.
        let err = parse_tool_execute_body("artifact_publish", 401, "Unauthorized").unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("401"), "status missing from error: {msg}");
        assert!(msg.contains("Unauthorized"), "body snippet missing: {msg}");
        assert!(msg.contains("artifact_publish"), "tool name missing: {msg}");
    }

    #[test]
    fn parse_tool_execute_body_handles_empty_body() {
        let err = parse_tool_execute_body("artifact_publish", 502, "   ").unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("502"), "status missing: {msg}");
        assert!(msg.contains("empty"), "expected 'empty' hint: {msg}");
    }

    #[test]
    fn sanitize_keeps_non_ascii_letters() {
        // The reason the whitelist was widened: an ASCII-only one renamed every
        // accented or non-Latin file, which is most of what this user publishes.
        assert_eq!(sanitize_filename("librería.pdf"), "librería.pdf");
        assert_eq!(sanitize_filename("año-2026.csv"), "año-2026.csv");
        assert_eq!(sanitize_filename("説明書.md"), "説明書.md");
    }

    #[test]
    fn sanitize_still_excludes_path_and_control_characters() {
        assert_eq!(sanitize_filename("../../etc/passwd"), ".._.._etc_passwd");
        assert_eq!(sanitize_filename("a\\b"), "a_b");
        assert_eq!(sanitize_filename("a\0b"), "a_b");
        assert_eq!(sanitize_filename("a b"), "a_b");
        // Not alphanumeric under Unicode either, so no separator sneaks back in
        // through a lookalike codepoint.
        assert_eq!(sanitize_filename("a\u{2215}b"), "a_b");
        assert_eq!(sanitize_filename("a\u{202E}b"), "a_b");
    }

    #[test]
    fn sanitize_rejects_names_that_are_only_dots() {
        // `artifacts_dir.join("..")` is a directory, not a file — a name with no
        // actual characters must not survive as one.
        for name in ["", "..", ".", "...", "._.", "/"] {
            assert_eq!(
                sanitize_filename(name),
                "artifact.bin",
                "{name:?} should have no usable name"
            );
        }
    }

    #[test]
    fn filename_keeps_compound_extensions() {
        // `Path::extension` sees only `gz`, which published a tarball as if it
        // were a plain gzip stream.
        let name = build_artifact_filename("id", Path::new("/tmp/backup.tar.gz"), None);
        assert_eq!(name, "backup.tar.gz");

        // ...and a label must not lose it either.
        let labelled =
            build_artifact_filename("id", Path::new("/tmp/backup.tar.gz"), Some("copia"));
        assert_eq!(labelled, "copia.tar.gz");

        // Casing is the caller's, not the table's.
        let upper = build_artifact_filename("id", Path::new("/tmp/Backup.TAR.GZ"), Some("copia"));
        assert_eq!(upper, "copia.TAR.GZ");
    }

    #[test]
    fn filename_keeps_extension_when_the_label_holds_a_dot() {
        // The regression the `!base.contains('.')` guard caused: a version number
        // in the label ate the extension.
        let name =
            build_artifact_filename("id", Path::new("/tmp/report.pdf"), Some("informe v1.2"));
        assert_eq!(name, "informe_v1.2.pdf");
    }

    #[test]
    fn filename_does_not_double_the_extension() {
        // A label that already ends in the extension must be left alone.
        let name = build_artifact_filename("id", Path::new("/tmp/report.pdf"), Some("informe.pdf"));
        assert_eq!(name, "informe.pdf");
        let compound =
            build_artifact_filename("id", Path::new("/tmp/b.tar.gz"), Some("copia.tar.gz"));
        assert_eq!(compound, "copia.tar.gz");
    }

    #[test]
    fn extensionless_source_stays_extensionless() {
        let name = build_artifact_filename("id", Path::new("/tmp/README"), None);
        assert_eq!(name, "README");
        // A leading dot is a hidden file, not an extension.
        let hidden = build_artifact_filename("id", Path::new("/tmp/.gitignore"), None);
        assert_eq!(hidden, ".gitignore");
    }

    #[test]
    fn collision_suffix_goes_before_the_whole_extension() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("backup.tar.gz"), b"x").unwrap();

        let name = build_artifact_filename_unique(
            "a1b2c3d4-e5f6",
            Path::new("/tmp/backup.tar.gz"),
            None,
            dir.path(),
        );
        // Not `backup.tar-a1b2c3d4.gz`, which would read as a gzip of a file
        // called `backup.tar-a1b2c3d4`.
        assert_eq!(name, "backup-a1b2c3d4.tar.gz");
    }

    #[test]
    fn no_collision_keeps_the_clean_name() {
        let dir = tempfile::tempdir().unwrap();
        let name = build_artifact_filename_unique(
            "a1b2c3d4",
            Path::new("/tmp/report.pdf"),
            None,
            dir.path(),
        );
        assert_eq!(name, "report.pdf");
    }
}
