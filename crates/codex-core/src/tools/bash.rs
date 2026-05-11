use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{ChildStdin, ChildStdout, Command};
use tokio::sync::Mutex;
use tokio::time::{timeout, Duration};

// Lines beyond this threshold trigger truncation + temp file save
const MAX_OUTPUT_LINES: usize = 200;
// How many lines to show at the head and tail of truncated output
const HEAD_LINES: usize = 20;
const TAIL_LINES: usize = 80;

/// Configuration for bash command execution
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BashConfig {
    pub allowed_commands: Vec<String>,
    pub requires_approval: Vec<String>,
    pub forbidden_commands: Vec<String>,
    pub timeout_seconds: u64,
}

impl Default for BashConfig {
    fn default() -> Self {
        Self {
            // Auto-approved (safe, read-only)
            allowed_commands: vec![
                "ls".into(),
                "cat".into(),
                "echo".into(),
                "pwd".into(),
                "which".into(),
                "file".into(),
                "grep".into(),
                "find".into(),
                "wc".into(),
                "head".into(),
                "tail".into(),
                "less".into(),
                "git status".into(),
                "git log".into(),
                "git diff".into(),
                "cargo check".into(),
                "cargo test".into(),
                "bun test".into(),
                "bun run lint".into(),
                "npm test".into(),
            ],

            // Require user approval (potentially modifying)
            requires_approval: vec![
                "rm".into(),
                "mv".into(),
                "cp".into(),
                "mkdir".into(),
                "touch".into(),
                "chmod".into(),
                "git commit".into(),
                "git push".into(),
                "git pull".into(),
                "cargo build".into(),
                "cargo run".into(),
                "bun install".into(),
                "bun remove".into(),
                "bun run build".into(),
                "npm install".into(),
                "npm uninstall".into(),
                "curl".into(),
                "wget".into(),
            ],

            // Never allowed
            forbidden_commands: vec![
                "sudo".into(),
                "su".into(),
                "dd".into(),
                "mkfs".into(),
                "reboot".into(),
                "shutdown".into(),
                "kill".into(),
                "killall".into(),
            ],

            timeout_seconds: 30,
        }
    }
}

/// Permission level for a bash command
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BashPermission {
    Allowed,
    RequiresApproval,
    Forbidden,
}

impl BashConfig {
    /// Check the permission level for a command
    pub fn check_permission(&self, command: &str) -> BashPermission {
        // Check forbidden first
        if self
            .forbidden_commands
            .iter()
            .any(|c| command.starts_with(c))
        {
            return BashPermission::Forbidden;
        }

        // Check requires approval
        if self
            .requires_approval
            .iter()
            .any(|c| command.starts_with(c))
        {
            return BashPermission::RequiresApproval;
        }

        // Check allowed
        if self.allowed_commands.iter().any(|c| command.starts_with(c)) {
            return BashPermission::Allowed;
        }

        // Default: requires approval
        BashPermission::RequiresApproval
    }
}

/// Rules for bash command permissions
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BashRules {
    pub auto_execute: Vec<String>,
    pub require_confirmation: Vec<String>,
    pub forbidden: Vec<String>,
}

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
    /// Human-readable description shown in the UI above this tool card.
    #[serde(default)]
    pub description: Option<String>,
}

/// A persistent bash shell process that keeps state between tool calls.
/// Variables, working directory, and background processes persist across calls.
pub struct PersistentShell {
    stdin: Arc<Mutex<ChildStdin>>,
    stdout: Arc<Mutex<BufReader<ChildStdout>>>,
}

impl PersistentShell {
    pub async fn new() -> anyhow::Result<Self> {
        let mut cmd = tokio::process::Command::new("bash");
        cmd.args(["--norc", "--noprofile"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        let mut child = cmd.spawn()?;
        let stdin = child.stdin.take().ok_or_else(|| anyhow::anyhow!("no stdin"))?;
        let stdout = child.stdout.take().ok_or_else(|| anyhow::anyhow!("no stdout"))?;
        tokio::spawn(async move { let _ = child.wait().await; });
        Ok(Self {
            stdin: Arc::new(Mutex::new(stdin)),
            stdout: Arc::new(Mutex::new(BufReader::new(stdout))),
        })
    }

    pub async fn run(&self, command: &str) -> anyhow::Result<String> {
        let sentinel = format!("__BLAZER_DONE_{}__", uuid::Uuid::new_v4().simple());
        let full_cmd = format!("{}\necho '{}'\n", command, sentinel);

        let mut stdin = self.stdin.lock().await;
        stdin.write_all(full_cmd.as_bytes()).await?;
        stdin.flush().await?;
        drop(stdin);

        let mut stdout = self.stdout.lock().await;
        let mut output = String::new();
        let mut line = String::new();
        loop {
            line.clear();
            let n = stdout.read_line(&mut line).await?;
            if n == 0 { break; }
            if line.trim() == sentinel { break; }
            output.push_str(&line);
        }
        Ok(output)
    }
}

// =============================================================================
// Shell detection — cached at first call
// =============================================================================

/// Which shell is available on this machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellKind {
    Pwsh,       // PowerShell 7+ (cross-platform)
    PowerShell, // Windows PowerShell 5
    Bash,       // Unix bash
    Cmd,        // Windows cmd fallback
}

impl ShellKind {
    /// Detect the best available shell for this platform.
    pub fn detect() -> Self {
        #[cfg(target_os = "windows")]
        {
            // Prefer pwsh (PS7) → powershell (PS5) → cmd
            if std::process::Command::new("pwsh")
                .arg("--version")
                .output()
                .map(|o| o.status.success())
                .unwrap_or(false)
            {
                return ShellKind::Pwsh;
            }
            if std::process::Command::new("powershell")
                .arg("-version")
                .output()
                .map(|o| o.status.success())
                .unwrap_or(false)
            {
                return ShellKind::PowerShell;
            }
            ShellKind::Cmd
        }
        #[cfg(not(target_os = "windows"))]
        {
            ShellKind::Bash
        }
    }

    /// Human-readable name for the system prompt.
    pub fn name(&self) -> &'static str {
        match self {
            ShellKind::Pwsh => "PowerShell 7 (pwsh)",
            ShellKind::PowerShell => "Windows PowerShell 5",
            ShellKind::Bash => "bash",
            ShellKind::Cmd => "cmd",
        }
    }

    /// Hint to include in the system prompt so the model generates correct commands.
    pub fn usage_hint(&self) -> &'static str {
        match self {
            ShellKind::Pwsh | ShellKind::PowerShell =>
                "Use native PowerShell cmdlets: Get-Content, Get-ChildItem, Copy-Item, \
                 Remove-Item, Get-Location, Select-String, Measure-Object, Get-Process. \
                 Avoid pure-Unix syntax (find, sed, awk, grep -r) — they don't exist here. \
                 For file search use the Glob/Grep tools instead. \
                 Paths: use / or \\. \
                 Cross-platform tools available: cargo, git, rg (ripgrep).",
            ShellKind::Bash =>
                "Use bash syntax. Standard Unix commands available (ls, cat, find, grep, sed, awk). \
                 Prefer rg over grep -r when available. \
                 For file search use the Glob/Grep tools instead of find/grep where possible.",
            ShellKind::Cmd =>
                "Use cmd.exe syntax. Prefer cross-platform tools: cargo, git, rustfmt.",
        }
    }
}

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

/// Execute a git command
pub async fn execute_git(args: &serde_json::Value, timeout_seconds: u64) -> anyhow::Result<String> {
    let subcommand = args
        .get("subcommand")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("Missing 'subcommand' argument"))?;

    let args_vec: Vec<String> = args
        .get("args")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();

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

/// Entry point for the BashWithLog tool.
/// Full stdout+stderr of `command` goes to a log file; the model never sees raw output.
/// If `read_after` is set, that command is run against the log and its output is returned.
/// If `read_after` is absent, the last 20 lines of the log + the log path are returned.
pub async fn execute_bash_with_log(
    args: &BashArgs,
    timeout_seconds: u64,
    injection_tx: Option<tokio::sync::mpsc::UnboundedSender<String>>,
) -> anyhow::Result<String> {
    let log_path = blazer_tmp_log_path()?;
    if let Some(parent) = log_path.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }

    if args.background {
        return spawn_background_task(&args.command, log_path, timeout_seconds, injection_tx).await;
    }

    let log_path_str = log_path.to_string_lossy();
    let shell_cmd = match ShellKind::detect() {
        ShellKind::Bash => {
            format!(
                "{} > {} 2>&1; echo \"[exit $?]\" >> {}",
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

    let _ = tokio::time::timeout(
        tokio::time::Duration::from_secs(timeout_seconds),
        run_shell_command(&shell_cmd),
    ).await;

    if let Some(ref read_cmd) = args.read_after {
        let full_cmd = format!("{} < {}", read_cmd, shell_escape(&log_path_str));
        let result = execute_with_timeout(&full_cmd, None, timeout_seconds).await
            .unwrap_or_else(|e| format!("[read_after error: {}]", e));
        Ok(format!("{}\n[Full log: {}]", result, log_path.display()))
    } else {
        let content = tokio::fs::read_to_string(&log_path).await.unwrap_or_default();
        let lines: Vec<&str> = content.lines().collect();
        let tail_start = lines.len().saturating_sub(20);
        let tail = lines[tail_start..].join("\n");
        Ok(format!(
            "{}\n[Log: {} ({} total lines). Use Bash with read_after to filter.]",
            tail,
            log_path.display(),
            lines.len()
        ))
    }
}

fn shell_escape(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

async fn run_shell_command(cmd: &str) -> anyhow::Result<()> {
    let mut child = match ShellKind::detect() {
        ShellKind::Bash => {
            tokio::process::Command::new("bash")
                .arg("-c")
                .arg(cmd)
                .spawn()?
        }
        ShellKind::Pwsh => {
            tokio::process::Command::new("pwsh")
                .args(["-NoProfile", "-NonInteractive", "-Command", cmd])
                .spawn()?
        }
        ShellKind::PowerShell => {
            tokio::process::Command::new("powershell")
                .args(["-NoProfile", "-NonInteractive", "-Command", cmd])
                .spawn()?
        }
        ShellKind::Cmd => {
            tokio::process::Command::new("cmd")
                .args(["/C", cmd])
                .spawn()?
        }
    };
    let _ = child.wait().await;
    Ok(())
}

/// Generates a unique `.log` path under `~/.blazer/tmp/` for command output.
pub(crate) fn blazer_tmp_log_path() -> anyhow::Result<PathBuf> {
    let home = dirs::home_dir().ok_or_else(|| anyhow::anyhow!("Cannot determine home directory"))?;
    let id = uuid::Uuid::new_v4();
    Ok(home.join(".blazer").join("tmp").join(format!("{id}.log")))
}

async fn spawn_background_task(
    command: &str,
    log_path: PathBuf,
    _timeout_seconds: u64,
    injection_tx: Option<tokio::sync::mpsc::UnboundedSender<String>>,
) -> anyhow::Result<String> {
    let task_id = uuid::Uuid::new_v4().to_string();
    let log_path_str = log_path.to_string_lossy().to_string();

    let mut child = match ShellKind::detect() {
        ShellKind::Bash => tokio::process::Command::new("bash")
            .args(["-c", &format!("{} > {} 2>&1", command, &log_path_str)])
            .spawn()?,
        _ => anyhow::bail!("Background tasks only supported on bash (Linux/Mac)"),
    };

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

/// Generates a unique path under ~/.blazer/tmp/ for storing command output.
pub(crate) fn blazer_tmp_path() -> anyhow::Result<PathBuf> {
    let home =
        dirs::home_dir().ok_or_else(|| anyhow::anyhow!("Cannot determine home directory"))?;
    let id = uuid::Uuid::new_v4();
    Ok(home.join(".blazer").join("tmp").join(format!("{id}.txt")))
}

#[cfg(test)]
mod tests {
    use super::*;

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
