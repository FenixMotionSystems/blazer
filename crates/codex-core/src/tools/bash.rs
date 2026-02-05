use serde::{Deserialize, Serialize};
use tokio::process::Command;
use tokio::time::{timeout, Duration};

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
                "ls".into(), "cat".into(), "echo".into(),
                "pwd".into(), "which".into(), "file".into(),
                "grep".into(), "find".into(), "wc".into(),
                "head".into(), "tail".into(), "less".into(),
                "git status".into(), "git log".into(), "git diff".into(),
                "cargo check".into(), "cargo test".into(),
                "npm test".into(),
            ],
            
            // Require user approval (potentially modifying)
            requires_approval: vec![
                "rm".into(), "mv".into(), "cp".into(),
                "mkdir".into(), "touch".into(), "chmod".into(),
                "git commit".into(), "git push".into(), "git pull".into(),
                "cargo build".into(), "cargo run".into(),
                "npm install".into(), "npm uninstall".into(),
                "curl".into(), "wget".into(),
            ],
            
            // Never allowed
            forbidden_commands: vec![
                "sudo".into(), "su".into(),
                "dd".into(), "mkfs".into(),
                "reboot".into(), "shutdown".into(),
                "kill".into(), "killall".into(),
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
        if self.forbidden_commands.iter().any(|c| command.starts_with(c)) {
            return BashPermission::Forbidden;
        }
        
        // Check requires approval
        if self.requires_approval.iter().any(|c| command.starts_with(c)) {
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

/// Execute a bash command
pub async fn execute(args: &serde_json::Value, timeout_seconds: u64) -> anyhow::Result<String> {
    let command = args.get("command")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("Missing 'command' argument"))?;

    execute_with_timeout(command, timeout_seconds).await
}

/// Execute a git command
pub async fn execute_git(args: &serde_json::Value, timeout_seconds: u64) -> anyhow::Result<String> {
    let subcommand = args.get("subcommand")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("Missing 'subcommand' argument"))?;
    
    let args_vec: Vec<String> = args.get("args")
        .and_then(|v| v.as_array())
        .map(|arr| arr.iter()
            .filter_map(|v| v.as_str().map(String::from))
            .collect())
        .unwrap_or_default();
    
    let mut cmd = Command::new("git");
    cmd.arg(subcommand);
    cmd.args(&args_vec);
    
    let output = timeout(Duration::from_secs(timeout_seconds), cmd.output()).await??;
    
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).to_string())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        Err(anyhow::anyhow!("Git command failed: {}", stderr))
    }
}

/// Execute a shell command with timeout
async fn execute_with_timeout(command: &str, timeout_seconds: u64) -> anyhow::Result<String> {
    // Use bash -c to execute the command string
    let mut cmd = Command::new("bash");
    cmd.arg("-c").arg(command);
    
    let output = timeout(Duration::from_secs(timeout_seconds), cmd.output()).await??;
    
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).to_string())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        Err(anyhow::anyhow!("Command failed: {}", stderr))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_bash_config_defaults() {
        let config = BashConfig::default();
        assert_eq!(config.check_permission("ls"), BashPermission::Allowed);
        assert_eq!(config.check_permission("rm file.txt"), BashPermission::RequiresApproval);
        assert_eq!(config.check_permission("sudo apt-get update"), BashPermission::Forbidden);
    }

    #[test]
    fn test_bash_config_custom() {
        let config = BashConfig {
            allowed_commands: vec!["echo".into()],
            requires_approval: vec!["cat".into()],
            forbidden_commands: vec!["rm".into()],
            timeout_seconds: 10,
        };
        
        assert_eq!(config.check_permission("echo hello"), BashPermission::Allowed);
        assert_eq!(config.check_permission("cat file.txt"), BashPermission::RequiresApproval);
        assert_eq!(config.check_permission("rm -rf /"), BashPermission::Forbidden);
        assert_eq!(config.check_permission("unknown"), BashPermission::RequiresApproval);
    }
}
