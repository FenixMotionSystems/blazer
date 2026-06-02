use std::path::{Component, Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result};
use chrono::Utc;
use serde::Serialize;
use serde_json::Value;
use tokio::fs;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use tokio::time::{timeout, Duration};
use uuid::Uuid;

#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;
#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

use super::bash::ShellKind;

const MAX_TIMEOUT_MS: u64 = 900_000;

#[derive(Debug, Clone)]
struct WorkspaceManifest {
    surface: Option<String>,
    workspace_root: PathBuf,
    repo_dir: Option<PathBuf>,
    attachments_dir: PathBuf,
    artifacts_dir: PathBuf,
    scratch_dir: PathBuf,
    logs_dir: PathBuf,
}

impl WorkspaceManifest {
    fn is_web_surface(&self) -> bool {
        self.surface.as_deref() == Some("web")
    }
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
    match (normalize_path(path), normalize_path(root)) {
        (Ok(normalized_path), Ok(normalized_root)) => normalized_path.starts_with(&normalized_root),
        _ => false,
    }
}

fn preview_text(value: &str, max_chars: usize) -> String {
    if value.is_empty() {
        return String::new();
    }
    let mut preview = value.chars().take(max_chars).collect::<String>();
    if value.chars().count() > max_chars {
        preview.push('…');
    }
    preview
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

fn build_workspace_command(command: &str) -> Command {
    let mut cmd = match ShellKind::detect() {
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
    #[cfg(target_os = "windows")]
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd
}

fn bubblewrap_supported() -> bool {
    #[cfg(not(target_os = "linux"))]
    {
        return false;
    }

    #[cfg(target_os = "linux")]
    std::process::Command::new("bwrap")
        .arg("--version")
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false)
}

fn build_bwrap_command(
    command: &str,
    cwd: &Path,
    manifest: &WorkspaceManifest,
    scratch_home: &Path,
    scratch_tmp: &Path,
    profile: &str,
) -> Command {
    let shell = ShellKind::detect();
    let mut cmd = Command::new("bwrap");
    cmd.arg("--die-with-parent")
        .arg("--new-session")
        .arg("--unshare-all")
        .arg("--share-net") // allow npm/pip/cargo to fetch packages
        .arg("--proc")
        .arg("/proc")
        .arg("--dev")
        .arg("/dev")
        .arg("--tmpfs")
        .arg("/tmp")
        .arg("--dir")
        .arg("/run");

    for path in ["/usr", "/bin", "/sbin", "/lib", "/lib64", "/etc", "/opt"] {
        if Path::new(path).exists() {
            cmd.arg("--ro-bind").arg(path).arg(path);
        }
    }

    if let Ok(path_value) = std::env::var("PATH") {
        for entry in path_value
            .split(':')
            .filter(|value| !value.trim().is_empty())
        {
            let entry_path = Path::new(entry);
            if entry_path.exists() {
                cmd.arg("--ro-bind").arg(entry).arg(entry);
            }
        }
    }

    cmd.arg("--ro-bind")
        .arg(&manifest.attachments_dir)
        .arg(&manifest.attachments_dir)
        .arg("--bind")
        .arg(&manifest.artifacts_dir)
        .arg(&manifest.artifacts_dir)
        .arg("--bind")
        .arg(&manifest.scratch_dir)
        .arg(&manifest.scratch_dir)
        .arg("--bind")
        .arg(&manifest.logs_dir)
        .arg(&manifest.logs_dir)
        .arg("--chdir")
        .arg(cwd)
        .arg("--setenv")
        .arg("PATH")
        .arg(sanitized_path_value())
        .arg("--setenv")
        .arg("LANG")
        .arg(
            std::env::var("LANG")
                .ok()
                .filter(|value| !value.trim().is_empty())
                .unwrap_or_else(|| "C.UTF-8".into()),
        )
        .arg("--setenv")
        .arg("HOME")
        .arg(scratch_home)
        .arg("--setenv")
        .arg("TMPDIR")
        .arg(scratch_tmp)
        .arg("--setenv")
        .arg("TMP")
        .arg(scratch_tmp)
        .arg("--setenv")
        .arg("TEMP")
        .arg(scratch_tmp)
        .arg("--setenv")
        .arg("BLAZER_WORKSPACE_ROOT")
        .arg(&manifest.workspace_root)
        .arg("--setenv")
        .arg("BLAZER_ATTACHMENTS_DIR")
        .arg(&manifest.attachments_dir)
        .arg("--setenv")
        .arg("BLAZER_ARTIFACTS_DIR")
        .arg(&manifest.artifacts_dir)
        .arg("--setenv")
        .arg("BLAZER_SCRATCH_DIR")
        .arg(&manifest.scratch_dir)
        .arg("--setenv")
        .arg("BLAZER_LOGS_DIR")
        .arg(&manifest.logs_dir)
        .arg("--setenv")
        .arg("BLAZER_WORKSPACE_EXEC_PROFILE")
        .arg(profile);

    match shell {
        ShellKind::Pwsh => {
            cmd.arg("pwsh")
                .arg("-NoProfile")
                .arg("-NonInteractive")
                .arg("-Command")
                .arg(command);
        }
        ShellKind::PowerShell => {
            cmd.arg("powershell")
                .arg("-NoProfile")
                .arg("-NonInteractive")
                .arg("-Command")
                .arg(command);
        }
        ShellKind::Bash => {
            cmd.arg("bash").arg("-lc").arg(command);
        }
        ShellKind::Cmd => {
            cmd.arg("cmd").arg("/C").arg(command);
        }
    }

    cmd
}

fn sanitized_path_value() -> String {
    std::env::var("PATH")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin".into())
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

pub async fn execute(args: &Value, timeout_seconds: u64, manifest: Option<&str>) -> Result<String> {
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
    let timeout_ms = args
        .get("timeout_ms")
        .and_then(|value| value.as_u64())
        .unwrap_or(timeout_seconds.saturating_mul(1000))
        .clamp(
            1_000,
            MAX_TIMEOUT_MS.max(timeout_seconds.saturating_mul(1000)),
        );

    let manifest = parse_workspace_manifest(manifest)?;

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
        build_bwrap_command(
            command,
            &cwd,
            &manifest,
            &scratch_home,
            &scratch_tmp,
            &profile,
        )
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
    cmd.kill_on_drop(true);

    let started = Instant::now();
    let output = timeout(Duration::from_millis(timeout_ms), cmd.output()).await;
    let duration_ms = started.elapsed().as_millis() as u64;

    let (status, exit_code, stdout, stderr, notes) = match output {
        Ok(Ok(output)) => {
            let stdout = String::from_utf8_lossy(&output.stdout).to_string();
            let stderr = String::from_utf8_lossy(&output.stderr).to_string();
            let exit_code = output.status.code();
            let status = if output.status.success() {
                "ok"
            } else {
                "failed"
            };
            let notes = vec![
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
            (status.to_string(), exit_code, stdout, stderr, notes)
        }
        Ok(Err(error)) => {
            let stderr = format!(
                "workspace_exec failed to spawn or collect process output: {}",
                error
            );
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
            let stderr = format!(
                "workspace_exec timed out after {} ms. The process was dropped with kill_on_drop enabled.",
                timeout_ms
            );
            (
                "timed_out".to_string(),
                None,
                String::new(),
                stderr,
                vec!["Consider a narrower command or a larger timeout_ms for long-running conversions.".to_string()],
            )
        }
    };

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
        relative_cwd: cwd
            .strip_prefix(&manifest.workspace_root)
            .unwrap_or(&cwd)
            .display()
            .to_string(),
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
        stdout_preview: preview_text(&stdout, 4000),
        stderr_preview: preview_text(&stderr, 4000),
        notes,
    };

    write_log_file(&record_path, &serde_json::to_string_pretty(&record)?).await?;
    Ok(serde_json::to_string_pretty(&record)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocked_prefixes_are_detected() {
        assert_eq!(blocked_workspace_command("sudo apt update"), Some("sudo "));
        assert_eq!(blocked_workspace_command("reboot"), Some("reboot"));
        assert!(blocked_workspace_command("python3 script.py").is_none());
    }

    #[test]
    fn within_check_rejects_parent_escape() {
        let root = PathBuf::from("/tmp/workspaces/root");
        let ok = PathBuf::from("/tmp/workspaces/root/scratch/job");
        let bad = PathBuf::from("/tmp/workspaces/root/scratch/../../etc");
        assert!(path_is_within(&ok, &root));
        assert!(!path_is_within(&bad, &root));
    }
}
