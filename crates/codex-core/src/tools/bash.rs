use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use tokio::process::Command;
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
async fn truncate_if_long(output: String) -> anyhow::Result<String> {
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
fn blazer_tmp_path() -> anyhow::Result<PathBuf> {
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
