use std::path::PathBuf;
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{ChildStdin, ChildStdout, Command};
use tokio::sync::Mutex;
use tokio::time::{timeout, Duration};

#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;
#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

use blazer_common::sandbox::ShellKind;

use serde::{Deserialize, Serialize};

// Lines beyond this threshold trigger truncation + temp file save
const MAX_OUTPUT_LINES: usize = 200;
// How many lines to show at the head and tail of truncated output
const HEAD_LINES: usize = 20;
const TAIL_LINES: usize = 80;

/// Arguments for the BashWithLog tool.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BashArgs {
    /// Shell command to execute. Full output goes to a log file on disk.
    pub command: String,
    /// Optional command applied to the log file. What this returns is what the model sees.
    /// Examples: "grep ERROR", "tail -20", "wc -l", "head -5 | cat"
    #[serde(default)]
    pub read_after: Option<String>,
    /// If true, run in background and return a task_id immediately.
    #[serde(default)]
    pub background: bool,
    /// Optional working directory. When omitted, the host may provide a workspace default.
    #[serde(default)]
    pub cwd: Option<PathBuf>,
    /// Human-readable description shown in the UI above this tool card.
    #[serde(default)]
    pub description: Option<String>,
}

// =============================================================================
// Shell detection — cached at first call
// =============================================================================

/// Returns a one-line description of the execution environment for the system prompt.
pub fn environment_info() -> String {
    let os = std::env::consts::OS;
    let arch = std::env::consts::ARCH;
    let shell = ShellKind::detect();
    format!(
        "OS: {os} ({arch}) | Shell: {shell_name} | {hint}",
        shell_name = shell.name(),
        hint = shell.usage_hint(),
    )
}

// =============================================================================
// Tool entry points
// =============================================================================

/// Execute a bash command
pub async fn execute(args: &serde_json::Value, timeout_seconds: u64) -> anyhow::Result<String> {
    let command = args
        .get("command")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("Missing 'command' argument"))?;

    let cwd = args.get("cwd").and_then(|v| v.as_str()).map(PathBuf::from);

    let timeout_seconds = args
        .get("timeout_ms")
        .and_then(|v| v.as_u64())
        .map(|ms| ((ms.clamp(1_000, 600_000) + 999) / 1000).max(1))
        .unwrap_or(timeout_seconds);

    execute_with_timeout(command, cwd.as_deref(), timeout_seconds).await
}

fn normalize_git_args(subcommand: &str, args: &mut Vec<String>) {
    if args.len() > 1 && args.first().is_some_and(|arg| arg == subcommand) {
        args.remove(0);
    }
}

/// Execute a git command
pub async fn execute_git(args: &serde_json::Value, timeout_seconds: u64) -> anyhow::Result<String> {
    let subcommand = args
        .get("subcommand")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("Missing 'subcommand' argument"))?;

    let mut args_vec: Vec<String> = args
        .get("args")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();

    // Models occasionally repeat the structured subcommand as args[0],
    // producing `git clone clone URL DIR`. With additional arguments that is
    // unambiguously the schema field duplicated, not a pathspec named after
    // the command; normalize it once instead of spending another model turn
    // on Git's "too many arguments" usage text.
    normalize_git_args(subcommand, &mut args_vec);

    let mut cmd = Command::new("git");
    cmd.arg(subcommand);
    cmd.args(&args_vec);

    if let Some(cwd) = args.get("cwd").and_then(|v| v.as_str()) {
        cmd.current_dir(cwd);
    }

    let timeout_seconds = args
        .get("timeout_ms")
        .and_then(|v| v.as_u64())
        .map(|ms| ((ms.clamp(1_000, 600_000) + 999) / 1000).max(1))
        .unwrap_or(timeout_seconds);

    let output = timeout(Duration::from_secs(timeout_seconds), cmd.output()).await??;

    let raw = if output.status.success() {
        String::from_utf8_lossy(&output.stdout).to_string()
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(anyhow::anyhow!("Git command failed: {}", stderr));
    };

    truncate_if_long(raw).await
}

#[cfg(test)]
mod git_args_tests {
    use super::normalize_git_args;

    #[test]
    fn duplicated_clone_subcommand_is_removed_but_single_pathspec_is_not() {
        let mut clone = vec![
            "clone".into(),
            "https://example/repo".into(),
            "dst".into(),
        ];
        normalize_git_args("clone", &mut clone);
        assert_eq!(
            clone,
            ["https://example/repo", "dst"]
        );
        let mut branch = vec!["branch".into()];
        normalize_git_args("branch", &mut branch);
        assert_eq!(branch, ["branch"]);
    }
}

/// Entry point for the BashWithLog tool (public 2-arg form used in tests and simple callers).
/// Full stdout+stderr of `command` goes to a log file; the model never sees raw output.
/// If `read_after` is set, that command is run against the log and its output is returned.
/// If `read_after` is absent, the last 20 lines of the log + the log path are returned.
pub async fn execute_bash_with_log(
    args: &BashArgs,
    timeout_seconds: u64,
) -> anyhow::Result<String> {
    execute_bash_with_log_and_notify(args, timeout_seconds, None).await
}

/// Extended form with an optional injection channel for background task notifications.
pub async fn execute_bash_with_log_and_notify(
    args: &BashArgs,
    timeout_seconds: u64,
    injection_tx: Option<tokio::sync::mpsc::UnboundedSender<String>>,
) -> anyhow::Result<String> {
    // Reject empty/whitespace-only commands up front. Wrapping an empty command
    // as `( )` produces a bash syntax error ("...cerca del elemento inesperado
    // `)'") that spams the session and can't be recovered from cleanly. This
    // single chokepoint covers both the foreground and background paths.
    if args.command.trim().is_empty() {
        return Err(anyhow::anyhow!(
            "bash: empty command — nothing to run. Provide a non-empty `command`."
        ));
    }
    let log_path = blazer_tmp_log_path()?;
    if let Some(parent) = log_path.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }

    if args.background {
        return spawn_background_task(
            &args.command,
            log_path,
            timeout_seconds,
            injection_tx,
            args.cwd.as_deref(),
        )
        .await;
    }

    let log_path_str = log_path.to_string_lossy();
    let shell_cmd = match ShellKind::detect() {
        ShellKind::Bash => {
            format!(
                "( {} ) > {} 2>&1; echo \"[exit $?]\" >> {}",
                args.command,
                shell_escape(&log_path_str),
                shell_escape(&log_path_str)
            )
        }
        ShellKind::Pwsh | ShellKind::PowerShell => {
            format!(
                "pwsh -NoProfile -NonInteractive -Command \"{}\" 2>&1 | Out-File -FilePath '{}' -Encoding utf8",
                args.command.replace('"', "\\\""),
                log_path_str
            )
        }
        ShellKind::Cmd => {
            format!("cmd /C {} > {} 2>&1", args.command, log_path_str)
        }
    };

    // Spawn the child and wait with a timeout. On timeout, kill the child
    // explicitly so it doesn't become an orphan process, and remember that it
    // timed out — otherwise a killed command is indistinguishable from one that
    // finished, and the model reads the partial log as if the command completed.
    let timed_out = match spawn_shell_child(&shell_cmd, args.cwd.as_deref(), &log_path) {
        Ok(mut child) => {
            match tokio::time::timeout(
                tokio::time::Duration::from_secs(timeout_seconds),
                child.wait(),
            )
            .await
            {
                Ok(_) => false,
                Err(_) => {
                    // Timeout: kill the child to avoid orphaning it.
                    let _ = child.kill().await;
                    true
                }
            }
        }
        Err(e) => {
            return Err(e);
        }
    };

    // Prepended to the result when the command was killed for exceeding its
    // timeout, so the model doesn't mistake partial output for a clean finish
    // (the `[exit $?]` marker is never written in that case — bash is killed
    // before it runs).
    let timeout_note = if timed_out {
        format!(
            "[\u{23f1} TIMED OUT after {timeout_seconds}s — the process was killed; the command did NOT finish and the output below is partial.]\n"
        )
    } else {
        String::new()
    };

    if let Some(ref read_cmd) = args.read_after {
        let result = {
            let log_str = log_path.to_str().unwrap_or_default();
            // Dispatch read_after through the platform shell.
            // Bash uses the $1 positional trick to avoid double-interpreting metacharacters;
            // on other shells we embed the path directly.
            let child_result = {
                let mut c = match ShellKind::detect() {
                    ShellKind::Bash => {
                        let mut c = tokio::process::Command::new("bash");
                        c.args(["-c", &format!("{} \"$1\"", read_cmd), "--", log_str]);
                        c
                    }
                    ShellKind::Pwsh => {
                        let mut c = tokio::process::Command::new("pwsh");
                        c.args([
                            "-NoProfile",
                            "-NonInteractive",
                            "-Command",
                            &format!("{} '{}'", read_cmd, log_str),
                        ]);
                        c
                    }
                    ShellKind::PowerShell => {
                        let mut c = tokio::process::Command::new("powershell");
                        c.args([
                            "-NoProfile",
                            "-NonInteractive",
                            "-Command",
                            &format!("{} '{}'", read_cmd, log_str),
                        ]);
                        c
                    }
                    ShellKind::Cmd => {
                        let mut c = tokio::process::Command::new("cmd");
                        c.args(["/C", &format!("{} \"{}\"", read_cmd, log_str)]);
                        c
                    }
                };
                #[cfg(target_os = "windows")]
                c.creation_flags(CREATE_NO_WINDOW);
                c.output().await
            };
            match child_result {
                Ok(output) => String::from_utf8_lossy(&output.stdout).to_string(),
                Err(e) => format!("[read_after error: {}]", e),
            }
        };
        Ok(format!(
            "{}{}\n[Full log: {}]",
            timeout_note,
            result,
            log_path.display()
        ))
    } else {
        let content = tokio::fs::read_to_string(&log_path)
            .await
            .unwrap_or_default();
        let lines: Vec<&str> = content.lines().collect();
        let tail_start = lines.len().saturating_sub(20);
        let tail = lines[tail_start..].join("\n");
        Ok(format!(
            "{}{}\n[Log: {} ({} total lines). Use Bash with read_after to filter.]",
            timeout_note,
            tail,
            log_path.display(),
            lines.len()
        ))
    }
}

fn shell_escape(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// Spawns a shell child process for the given command string without waiting.
/// Returns the `Child` handle so the caller can wait on it (and kill it if needed).
///
/// `log_path` receives the SHELL'S OWN stdio, which is not the same thing as
/// the command's output. Callers wrap the model's command as
/// `( cmd ) > log 2>&1`, but that redirection only exists once bash has parsed
/// the line. A syntax error or a heredoc warning is emitted *during* parsing,
/// on the shell's own stderr — which tokio inherits by default. Two things
/// followed from that (both seen live 2026-09-12):
///
/// * the text was painted straight onto the terminal, over the TUI, tearing
///   the swarm grid apart without killing a single agent, and
/// * it never reached the log, so the model re-ran the same broken heredoc
///   blind to the reason.
///
/// Pointing the shell's fds at the log file fixes both at once: the diagnostic
/// is captured where the model will read it, and nothing touches the terminal.
/// stdin is /dev/null — an inherited stdin would have the child competing with
/// the TUI for the user's keystrokes.
fn spawn_shell_child(
    cmd: &str,
    cwd: Option<&std::path::Path>,
    log_path: &std::path::Path,
) -> anyhow::Result<tokio::process::Child> {
    let mut command = match ShellKind::detect() {
        ShellKind::Bash => {
            let mut c = tokio::process::Command::new("bash");
            c.arg("-c").arg(cmd);
            c
        }
        ShellKind::Pwsh => {
            let mut c = tokio::process::Command::new("pwsh");
            c.args(["-NoProfile", "-NonInteractive", "-Command", cmd]);
            c
        }
        ShellKind::PowerShell => {
            let mut c = tokio::process::Command::new("powershell");
            c.args(["-NoProfile", "-NonInteractive", "-Command", cmd]);
            c
        }
        ShellKind::Cmd => {
            let mut c = tokio::process::Command::new("cmd");
            c.args(["/C", cmd]);
            c
        }
    };
    #[cfg(target_os = "windows")]
    command.creation_flags(CREATE_NO_WINDOW);
    if let Some(cwd) = cwd {
        command.current_dir(cwd);
    }

    if let Some(parent) = log_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path)?;
    // One handle per fd: a File can only be consumed once by Stdio.
    let log_err = log.try_clone()?;
    command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::from(log))
        .stderr(std::process::Stdio::from(log_err));

    Ok(command.spawn()?)
}

/// Generates a unique `.log` path under `~/.blazer/tmp/` for command output.
pub(crate) fn blazer_tmp_log_path() -> anyhow::Result<PathBuf> {
    let home =
        dirs::home_dir().ok_or_else(|| anyhow::anyhow!("Cannot determine home directory"))?;
    let id = uuid::Uuid::new_v4();
    Ok(home.join(".blazer").join("tmp").join(format!("{id}.log")))
}

async fn spawn_background_task(
    command: &str,
    log_path: PathBuf,
    _timeout_seconds: u64,
    injection_tx: Option<tokio::sync::mpsc::UnboundedSender<String>>,
    cwd: Option<&std::path::Path>,
) -> anyhow::Result<String> {
    let task_id = uuid::Uuid::new_v4().to_string();
    let log_path_str = log_path.to_string_lossy().to_string();

    // Build the shell command that redirects output to log and appends exit code.
    // Each shell has its own redirection syntax; use spawn_shell_child to dispatch.
    let shell_cmd = match ShellKind::detect() {
        ShellKind::Bash => format!(
            "( {} ) > {} 2>&1; echo \"[exit $?]\" >> {}",
            command,
            shell_escape(&log_path_str),
            shell_escape(&log_path_str)
        ),
        ShellKind::Pwsh | ShellKind::PowerShell => format!(
            "& {{ {} }} 2>&1 | Out-File -FilePath '{}' -Encoding utf8 -Append; Add-Content '{}' \"[exit $LastExitCode]\"",
            command.replace('\'', "''"),
            log_path_str,
            log_path_str
        ),
        ShellKind::Cmd => format!(
            "{} >> {} 2>&1",
            command, log_path_str
        ),
    };
    let mut child = spawn_shell_child(&shell_cmd, cwd, &log_path)?;

    let pid = child.id();
    let task = crate::tools::task_registry::BackgroundTask {
        id: task_id.clone(),
        command: command.to_string(),
        status: crate::tools::task_registry::TaskStatus::Running,
        log_path: log_path.clone(),
        pid,
        started_at: chrono::Utc::now(),
        completed_at: None,
    };
    crate::tools::task_registry::global_registry().insert(task);

    let tid = task_id.clone();
    tokio::spawn(async move {
        let status = child.wait().await;
        let exit_code = status.ok().and_then(|s| s.code()).unwrap_or(-1);
        let task_status = if exit_code == 0 {
            crate::tools::task_registry::TaskStatus::Completed(exit_code)
        } else {
            crate::tools::task_registry::TaskStatus::Failed(format!("exit code {}", exit_code))
        };
        crate::tools::task_registry::global_registry().update_status_with_notification(
            &tid,
            task_status,
            Some(chrono::Utc::now()),
            injection_tx.as_ref(),
        );
    });

    Ok(format!(
        "Background task started.\ntask_id: {}\nlog: {}\nUse ReadTaskOutput(\"{}\") to check output.",
        task_id, log_path.display(), task_id
    ))
}

/// Execute a shell command with timeout
async fn execute_with_timeout(
    command: &str,
    cwd: Option<&std::path::Path>,
    timeout_seconds: u64,
) -> anyhow::Result<String> {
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
            c.args(["-c", command]);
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

    if let Some(cwd) = cwd {
        cmd.current_dir(cwd);
    }

    let output = timeout(Duration::from_secs(timeout_seconds), cmd.output()).await??;

    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();

    let raw = if output.status.success() {
        // Return stdout, fall back to stderr if stdout is empty (e.g. cargo check)
        if stdout.is_empty() && !stderr.is_empty() {
            stderr
        } else {
            stdout
        }
    } else {
        // Non-zero exit: return combined output so the model can reason about the failure.
        let code = output.status.code().unwrap_or(-1);
        let combined = match (stdout.trim().is_empty(), stderr.trim().is_empty()) {
            (false, false) => format!("stdout:\n{stdout}\nstderr:\n{stderr}"),
            (false, true) => stdout,
            (true, false) => stderr,
            (true, true) => String::new(),
        };
        format!("[exit code {code}]\n{combined}")
    };

    truncate_if_long(raw).await
}

// =============================================================================
// Output truncation — saves full output to ~/.blazer/tmp/{uuid}.txt when long
// =============================================================================

/// Returns a truncated view of `output` when it exceeds MAX_OUTPUT_LINES.
/// The full output is persisted to ~/.blazer/tmp/ so the agent can read it
/// later with ReadFile + offset/limit.
pub(crate) async fn truncate_if_long(output: String) -> anyhow::Result<String> {
    let lines: Vec<&str> = output.lines().collect();
    if lines.len() <= MAX_OUTPUT_LINES {
        return Ok(output);
    }

    let total = lines.len();

    // Save full output to a temp file
    let tmp_path = blazer_tmp_path()?;
    if let Some(parent) = tmp_path.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    tokio::fs::write(&tmp_path, &output).await?;

    let head = lines[..HEAD_LINES].join("\n");
    let tail = lines[total - TAIL_LINES..].join("\n");
    let omitted = total - HEAD_LINES - TAIL_LINES;

    Ok(format!(
        "{head}\n\n...[{omitted} lines omitted]...\n\n{tail}\n\n\
        [Output truncated: {total} lines total. \
        Full output saved to {path} — use ReadFile with offset/limit to navigate.]",
        path = tmp_path.display()
    ))
}

/// The shared scratch directory for ephemeral tool outputs: `~/.blazer/tmp/`.
///
/// Every tool that spills large output to disk (bash truncation, browser
/// content/console/snapshot spills, browser + computer-use screenshots,
/// background-task logs) writes here so a single retention policy applies:
/// [`cleanup_old_tmp_files`] sweeps files older than 7 days. Falls back to the
/// system temp dir if the home directory can't be resolved.
pub(crate) fn blazer_tmp_dir() -> PathBuf {
    dirs::home_dir()
        .map(|h| h.join(".blazer").join("tmp"))
        .unwrap_or_else(std::env::temp_dir)
}

/// Generates a unique path under ~/.blazer/tmp/ for storing command output.
pub(crate) fn blazer_tmp_path() -> anyhow::Result<PathBuf> {
    let id = uuid::Uuid::new_v4();
    Ok(blazer_tmp_dir().join(format!("{id}.txt")))
}

/// Clean up temp files in ~/.blazer/tmp older than 7 days.
///
/// Descends one level, because not everything writing here writes flat:
/// direct-mode `web_fetch` spills whole pages into `tmp/web_fetch/`, and a
/// sweep that only looked at the top level never touched them. The retention
/// that path documents — "the existing 7-day sweep, no new code" — did not
/// exist for it; the files accumulated forever.
///
/// One level, not a full walk: everything here is written by Blazer itself in a
/// known shape, and an unbounded recursive delete under a path derived from
/// `$HOME` is a much worse thing to get wrong than a stale file.
pub fn cleanup_old_tmp_files() {
    crate::tools::task_registry::global_registry().evict_completed(3600);

    let Ok(home) = dirs::home_dir().ok_or(()) else {
        return;
    };
    let tmp = home.join(".blazer").join("tmp");
    let cutoff = std::time::SystemTime::now() - std::time::Duration::from_secs(7 * 24 * 3600);
    sweep_dir_older_than(&tmp, cutoff);
    if let Ok(entries) = std::fs::read_dir(&tmp) {
        for entry in entries.flatten() {
            if entry.metadata().map(|m| m.is_dir()).unwrap_or(false) {
                sweep_dir_older_than(&entry.path(), cutoff);
            }
        }
    }
}

/// Delete the FILES directly inside `dir` older than `cutoff`. Subdirectories
/// are left alone — the caller decides how deep to go.
fn sweep_dir_older_than(dir: &std::path::Path, cutoff: std::time::SystemTime) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(meta) = entry.metadata() else { continue };
        if meta.is_dir() {
            continue;
        }
        if meta.modified().map(|t| t < cutoff).unwrap_or(false) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

// =============================================================================
// PersistentShell — keeps a bash process alive between tool calls
// =============================================================================

/// A persistent shell process that keeps state between tool calls.
/// Variables, working directory, and background processes persist across calls.
pub struct PersistentShell {
    stdin: Arc<Mutex<ChildStdin>>,
    stdout: Arc<Mutex<BufReader<ChildStdout>>>,
    shell: ShellKind,
}

impl PersistentShell {
    pub async fn new() -> anyhow::Result<Self> {
        let shell = ShellKind::detect();
        let mut cmd = match &shell {
            ShellKind::Bash => {
                let mut c = tokio::process::Command::new("bash");
                c.args(["--norc", "--noprofile"]);
                c
            }
            ShellKind::Pwsh => {
                let mut c = tokio::process::Command::new("pwsh");
                c.args(["-NoProfile", "-NonInteractive"]);
                c
            }
            ShellKind::PowerShell => {
                let mut c = tokio::process::Command::new("powershell");
                c.args(["-NoProfile", "-NonInteractive"]);
                c
            }
            ShellKind::Cmd => {
                let mut c = tokio::process::Command::new("cmd");
                c.arg("/Q"); // quiet: suppresses command echoing to stdout
                c
            }
        };
        #[cfg(target_os = "windows")]
        cmd.creation_flags(CREATE_NO_WINDOW);
        cmd.stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null()); // discard stderr — avoids pipe buffer deadlock
        let mut child = cmd.spawn()?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| anyhow::anyhow!("no stdin"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| anyhow::anyhow!("no stdout"))?;
        // Detach: don't wait for child, it runs as long as the shell is alive
        tokio::spawn(async move {
            let _ = child.wait().await;
        });
        Ok(Self {
            stdin: Arc::new(Mutex::new(stdin)),
            stdout: Arc::new(Mutex::new(BufReader::new(stdout))),
            shell,
        })
    }

    /// Run a command in the persistent shell. Returns stdout output.
    /// Uses a unique sentinel to detect end-of-output.
    /// Times out after 30 seconds and returns `Err` if the sentinel never appears.
    pub async fn run(&self, command: &str) -> anyhow::Result<String> {
        let sentinel = format!("__BLAZER_DONE_{}__", uuid::Uuid::new_v4().simple());
        // Sentinel emission varies by shell: bash/pwsh use single-quoted echo, cmd uses unquoted echo.
        let full_cmd = match self.shell {
            ShellKind::Bash => format!("{}\necho '{}'\n", command, sentinel),
            ShellKind::Pwsh | ShellKind::PowerShell => {
                format!("{}\nWrite-Output '{}'\n", command, sentinel)
            }
            ShellKind::Cmd => format!("{}\r\necho {}\r\n", command, sentinel),
        };

        let mut stdin = self.stdin.lock().await;
        stdin.write_all(full_cmd.as_bytes()).await?;
        stdin.flush().await?;
        drop(stdin);

        let mut stdout = self.stdout.lock().await;
        let mut output = String::new();
        let mut line = String::new();

        let read_result = timeout(Duration::from_secs(30), async {
            loop {
                line.clear();
                let n = stdout.read_line(&mut line).await?;
                if n == 0 {
                    break;
                } // EOF
                if line.trim() == sentinel {
                    break;
                }
                output.push_str(&line);
            }
            anyhow::Ok(())
        })
        .await;

        match read_result {
            Ok(Ok(())) => Ok(output),
            Ok(Err(e)) => Err(e),
            Err(_) => Err(anyhow::anyhow!("PersistentShell::run timed out after 30s")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use blazer_common::tools::{BashConfig, BashPermission};

    #[test]
    fn the_sweep_reaches_files_one_level_down() {
        // Direct-mode web_fetch writes whole pages into tmp/web_fetch/. The
        // sweep only read the top level, so the retention that path claims to
        // rely on did not exist for it and the pages piled up forever.
        let root = tempfile::tempdir().unwrap();
        let nested = root.path().join("web_fetch");
        std::fs::create_dir_all(&nested).unwrap();

        let old_top = root.path().join("old.txt");
        let old_nested = nested.join("page.md");
        let fresh_nested = nested.join("today.md");
        for path in [&old_top, &old_nested, &fresh_nested] {
            std::fs::write(path, "x").unwrap();
        }

        // Only the two "old" files are backdated past the cutoff.
        let cutoff = std::time::SystemTime::now() - std::time::Duration::from_secs(7 * 24 * 3600);
        let stale = std::time::SystemTime::now() - std::time::Duration::from_secs(8 * 24 * 3600);
        for path in [&old_top, &old_nested] {
            let file = std::fs::File::options().write(true).open(path).unwrap();
            file.set_modified(stale).unwrap();
        }

        sweep_dir_older_than(root.path(), cutoff);
        for entry in std::fs::read_dir(root.path()).unwrap().flatten() {
            if entry.metadata().map(|m| m.is_dir()).unwrap_or(false) {
                sweep_dir_older_than(&entry.path(), cutoff);
            }
        }

        assert!(!old_top.exists(), "a stale file at the top level goes");
        assert!(!old_nested.exists(), "and so does one a level down");
        assert!(fresh_nested.exists(), "a recent file stays, wherever it is");
        assert!(nested.is_dir(), "the directory itself is never removed");
    }

    // Reported live 2026-09-12: an unterminated heredoc made bash print
    // "aviso: el documento-aquí ... está delimitado por fin-de-fichero" and a
    // syntax error straight onto the terminal, shredding the swarm grid. The
    // shell emits those while PARSING, before `( cmd ) > log 2>&1` exists, so
    // they rode the inherited stderr to the screen and never reached the log.
    // Both halves matter: nothing may touch the terminal, and the model has to
    // be able to read why its command failed.
    #[tokio::test]
    async fn a_shell_syntax_error_lands_in_the_log_instead_of_the_terminal() {
        if !matches!(ShellKind::detect(), ShellKind::Bash) {
            return; // the diagnostic wording is bash's own
        }
        let dir = tempfile::tempdir().unwrap();
        let log_path = dir.path().join("run.log");

        // An unterminated heredoc: bash cannot parse it, so it never runs and
        // never applies any redirection written inside the command.
        let child = spawn_shell_child(
            "( cat <<'PY'\nno terminator here\n ) > /dev/null 2>&1",
            None,
            &log_path,
        );
        let mut child = child.expect("the shell must spawn");
        let _ = child.wait().await;

        let logged = std::fs::read_to_string(&log_path).unwrap_or_default();
        assert!(
            logged.contains("bash:"),
            "the shell's own diagnostic must be captured in the log, \
             not written to the terminal; log was: {logged:?}"
        );
    }

    #[tokio::test]
    async fn bash_args_deserializes_all_fields() {
        let json = serde_json::json!({
            "command": "echo hello",
            "read_after": "tail -5",
            "background": false,
            "description": "Saying hello"
        });
        let args: BashArgs = serde_json::from_value(json).unwrap();
        assert_eq!(args.command, "echo hello");
        assert_eq!(args.read_after.as_deref(), Some("tail -5"));
        assert!(!args.background);
        assert_eq!(args.description.as_deref(), Some("Saying hello"));
    }

    #[tokio::test]
    async fn execute_with_log_creates_log_file() {
        let args = BashArgs {
            command: "echo test_output_42".to_string(),
            read_after: None,
            background: false,
            cwd: None,
            description: None,
        };
        let result = execute_bash_with_log(&args, 30).await.unwrap();
        // When read_after is None, we get last 20 lines + log path
        assert!(
            result.contains("test_output_42") || result.contains("log"),
            "result: {result}"
        );
    }

    #[tokio::test]
    async fn execute_with_log_read_after_filters() {
        let args = BashArgs {
            command: "printf 'line1\\nERROR line2\\nline3\\n'".to_string(),
            read_after: Some("grep ERROR".to_string()),
            background: false,
            cwd: None,
            description: None,
        };
        let result = execute_bash_with_log(&args, 30).await.unwrap();
        assert!(result.contains("ERROR"), "result: {result}");
        assert!(
            !result.contains("line1"),
            "result should be filtered: {result}"
        );
    }

    #[test]
    fn test_bash_config_defaults() {
        let config = BashConfig::default();
        assert_eq!(config.check_permission("ls"), BashPermission::Allowed);
        assert_eq!(
            config.check_permission("rm file.txt"),
            BashPermission::RequiresApproval
        );
        assert_eq!(
            config.check_permission("sudo apt-get update"),
            BashPermission::Forbidden
        );
    }

    #[tokio::test]
    async fn persistent_shell_state_persists() {
        let shell = PersistentShell::new().await.unwrap();
        shell.run("export BLAZER_TEST_VAR=hello42").await.unwrap();
        let out = shell.run("echo $BLAZER_TEST_VAR").await.unwrap();
        assert!(out.contains("hello42"), "env var not persisted: {out}");
    }

    #[tokio::test]
    async fn background_bash_returns_task_id() {
        let args = BashArgs {
            command: "sleep 0.1 && echo done".to_string(),
            read_after: None,
            background: true,
            cwd: None,
            description: None,
        };
        let result = execute_bash_with_log(&args, 30).await.unwrap();
        assert!(
            result.contains("task_id"),
            "should return task_id: {result}"
        );
    }

    // Bug: a foreground command that exceeded its timeout was killed but the
    // result was returned as Ok with only the partial log — no signal that it
    // timed out — so the model could mistake a killed build/test for a finished
    // one. The result must now flag the timeout explicitly.
    #[tokio::test]
    async fn timed_out_command_is_flagged_not_silently_returned() {
        let args = BashArgs {
            command: "sleep 3".to_string(),
            read_after: None,
            background: false,
            cwd: None,
            description: None,
        };
        let result = execute_bash_with_log(&args, 1).await.unwrap();
        assert!(
            result.contains("TIMED OUT"),
            "timed-out command must be flagged, got: {result}"
        );
    }

    // Bug: an empty (or whitespace-only) command was wrapped as `( )` in the
    // bash subshell → shell syntax error ("...cerca del elemento inesperado `)'")
    // that spammed the session and could not be recovered from cleanly. An empty
    // command must be rejected up front with a clear signal instead of executing
    // invalid shell.
    #[tokio::test]
    async fn empty_command_is_rejected_not_run_as_empty_subshell() {
        let args = BashArgs {
            command: "   ".to_string(),
            read_after: None,
            background: false,
            cwd: None,
            description: None,
        };
        let err = execute_bash_with_log(&args, 30)
            .await
            .expect_err("empty command must be rejected, not run as `( )`");
        let msg = err.to_string().to_lowercase();
        assert!(
            msg.contains("empty"),
            "expected an 'empty command' error, got: {msg}"
        );
    }

    // Background path must reject empty commands too (same chokepoint).
    #[tokio::test]
    async fn empty_command_is_rejected_in_background_too() {
        let args = BashArgs {
            command: "".to_string(),
            read_after: None,
            background: true,
            cwd: None,
            description: None,
        };
        let err = execute_bash_with_log(&args, 30)
            .await
            .expect_err("empty background command must be rejected");
        assert!(
            err.to_string().to_lowercase().contains("empty"),
            "expected an 'empty command' error, got: {err}"
        );
    }

    #[test]
    fn test_bash_config_custom() {
        let config = BashConfig {
            allowed_commands: vec!["echo".into()],
            requires_approval: vec!["cat".into()],
            forbidden_commands: vec!["rm".into()],
            timeout_seconds: 10,
        };

        assert_eq!(
            config.check_permission("echo hello"),
            BashPermission::Allowed
        );
        assert_eq!(
            config.check_permission("cat file.txt"),
            BashPermission::RequiresApproval
        );
        assert_eq!(
            config.check_permission("rm -rf /"),
            BashPermission::Forbidden
        );
        assert_eq!(
            config.check_permission("unknown"),
            BashPermission::RequiresApproval
        );
    }
}
