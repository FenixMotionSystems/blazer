use crate::hooks::{AgentHook, HookPostModelTurnResult, HookPreToolUseResult, HookToolContext};
use blazer_common::sandbox::ShellKind;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;
#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

// ─── Config types ───────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct HooksConfig {
    #[serde(default)]
    pub hooks: HookTable,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct HookTable {
    #[serde(default)]
    pub pre_tool_use: Vec<HookEntry>,
    #[serde(default)]
    pub post_tool_use: Vec<HookEntry>,
    #[serde(default)]
    pub pre_turn: Vec<HookEntry>,
    #[serde(default)]
    pub post_model_turn: Vec<HookEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum HookEntry {
    Command { command: String },
    Http { url: String },
}

// ─── Context passed to hooks ─────────────────────────────────────────────────

pub struct HookContext<'a> {
    pub event: HookEvent,
    pub tool_name: Option<&'a str>,
    pub tool_args: Option<&'a serde_json::Value>,
    pub session_id: &'a str,
    pub workspace_dir: Option<&'a Path>,
}

#[derive(Clone, Copy, Debug)]
pub enum HookEvent {
    PreToolUse,
    PostToolUse,
    PreTurn,
    PostModelTurn,
}

impl HookEvent {
    pub fn as_str(&self) -> &str {
        match self {
            Self::PreToolUse => "pre_tool_use",
            Self::PostToolUse => "post_tool_use",
            Self::PreTurn => "pre_turn",
            Self::PostModelTurn => "post_model_turn",
        }
    }
}

// ─── Command hook execution ──────────────────────────────────────────────────

pub struct CommandHookResult {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
}

/// Run a shell command hook synchronously. Sets env vars for context.
pub fn run_command_hook(command: &str, ctx: &HookContext) -> CommandHookResult {
    let mut cmd = match ShellKind::detect() {
        ShellKind::Bash => {
            let mut c = std::process::Command::new("sh");
            c.args(["-c", command]);
            c
        }
        ShellKind::Pwsh => {
            let mut c = std::process::Command::new("pwsh");
            c.args(["-NoProfile", "-NonInteractive", "-Command", command]);
            c
        }
        ShellKind::PowerShell => {
            let mut c = std::process::Command::new("powershell");
            c.args(["-NoProfile", "-NonInteractive", "-Command", command]);
            c
        }
        ShellKind::Cmd => {
            let mut c = std::process::Command::new("cmd");
            c.args(["/C", command]);
            c
        }
    };

    cmd.env("BLAZER_EVENT", ctx.event.as_str());
    if let Some(name) = ctx.tool_name {
        cmd.env("BLAZER_TOOL_NAME", name);
    }
    if let Some(args) = ctx.tool_args {
        cmd.env(
            "BLAZER_TOOL_ARGS",
            serde_json::to_string(args).unwrap_or_default(),
        );
    }
    cmd.env("BLAZER_SESSION_ID", ctx.session_id);
    if let Some(dir) = ctx.workspace_dir {
        cmd.env("BLAZER_WORKSPACE_DIR", dir.to_string_lossy().as_ref());
    }
    #[cfg(target_os = "windows")]
    cmd.creation_flags(CREATE_NO_WINDOW);

    match cmd.output() {
        Ok(output) => CommandHookResult {
            exit_code: output.status.code().unwrap_or(-1),
            stdout: String::from_utf8_lossy(&output.stdout).trim().to_string(),
            stderr: String::from_utf8_lossy(&output.stderr).trim().to_string(),
        },
        Err(e) => CommandHookResult {
            exit_code: -1,
            stdout: String::new(),
            stderr: format!("Hook failed to launch: {}", e),
        },
    }
}

// ─── HTTP hook execution ─────────────────────────────────────────────────────

/// POST JSON context to a URL. Fire-and-forget (ignores errors).
async fn run_http_hook(url: &str, ctx_json: serde_json::Value) {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(5))
        .build()
        .unwrap_or_default();
    let _ = client.post(url).json(&ctx_json).send().await;
}

fn build_ctx_json(ctx: &HookContext) -> serde_json::Value {
    serde_json::json!({
        "event": ctx.event.as_str(),
        "tool_name": ctx.tool_name,
        "tool_args": ctx.tool_args,
        "session_id": ctx.session_id,
        "workspace_dir": ctx.workspace_dir.map(|p| p.to_string_lossy()),
    })
}

// ─── Config loader ───────────────────────────────────────────────────────────

/// Path search order:
/// 1. `.blazer/hooks.json` in current dir
/// 2. `~/.blazer/hooks.json` (global)
pub fn hooks_config_path() -> Option<PathBuf> {
    // Local project
    let local = PathBuf::from(".blazer").join("hooks.json");
    if local.exists() {
        return Some(local);
    }
    // Global
    dirs::home_dir()
        .map(|h| h.join(".blazer").join("hooks.json"))
        .filter(|p| p.exists())
}

/// Load hooks config from the discovered path, or return empty config.
pub fn load_hooks_config() -> HooksConfig {
    let Some(path) = hooks_config_path() else {
        return HooksConfig::default();
    };
    match std::fs::read_to_string(&path) {
        Ok(content) => serde_json::from_str(&content).unwrap_or_default(),
        Err(_) => HooksConfig::default(),
    }
}

// ─── AgentHook implementation ────────────────────────────────────────────────

pub struct UserConfigurableHook {
    config: HooksConfig,
    session_id: String,
    workspace_dir: Option<PathBuf>,
}

impl UserConfigurableHook {
    pub fn new(session_id: impl Into<String>, workspace_dir: Option<PathBuf>) -> Self {
        Self {
            config: load_hooks_config(),
            session_id: session_id.into(),
            workspace_dir,
        }
    }
}

impl AgentHook for UserConfigurableHook {
    fn name(&self) -> &str {
        "user_configurable"
    }

    fn pre_turn(&self, workspace_dir: Option<&Path>) -> Result<Option<String>> {
        let ctx = HookContext {
            event: HookEvent::PreTurn,
            tool_name: None,
            tool_args: None,
            session_id: &self.session_id,
            workspace_dir,
        };
        let mut reminder_parts = Vec::new();
        for entry in &self.config.hooks.pre_turn {
            match entry {
                HookEntry::Command { command } => {
                    let result = run_command_hook(command, &ctx);
                    if !result.stdout.is_empty() {
                        reminder_parts.push(result.stdout);
                    }
                }
                HookEntry::Http { .. } => {
                    // fire-and-forget; pre_turn is sync so skip HTTP hooks here
                }
            }
        }
        Ok(if reminder_parts.is_empty() {
            None
        } else {
            Some(reminder_parts.join("\n"))
        })
    }

    fn pre_tool_use(&self, context: HookToolContext) -> Result<HookPreToolUseResult> {
        let ws = self.workspace_dir.as_deref();
        let ctx = HookContext {
            event: HookEvent::PreToolUse,
            tool_name: Some(context.name),
            tool_args: Some(context.args),
            session_id: &self.session_id,
            workspace_dir: ws,
        };

        let mut system_reminder_parts = Vec::new();

        for entry in &self.config.hooks.pre_tool_use {
            match entry {
                HookEntry::Command { command } => {
                    let result = run_command_hook(command, &ctx);
                    if result.exit_code == 2 {
                        let reason = if result.stdout.is_empty() {
                            format!("Blocked by user hook: {}", command)
                        } else {
                            result.stdout.clone()
                        };
                        return Ok(HookPreToolUseResult {
                            system_reminder: None,
                            blocked: Some(reason),
                        });
                    }
                    if !result.stdout.is_empty() {
                        system_reminder_parts.push(result.stdout);
                    }
                }
                HookEntry::Http { .. } => {
                    // HTTP hooks in pre_tool_use are fire-and-forget (can't block)
                }
            }
        }

        Ok(HookPreToolUseResult {
            system_reminder: if system_reminder_parts.is_empty() {
                None
            } else {
                Some(system_reminder_parts.join("\n"))
            },
            blocked: None,
        })
    }

    fn post_tool_use(&self, tool_name: &str, success: bool, output: &str) -> Result<()> {
        let ws = self.workspace_dir.as_deref();
        // Truncate to ~200 bytes at a char boundary — slicing mid-character (e.g. a
        // 3-byte '—' in tool output like "Lines 1-250 of 450 …") panics and aborts.
        let output_preview = {
            let mut end = output.len().min(200);
            while end > 0 && !output.is_char_boundary(end) {
                end -= 1;
            }
            &output[..end]
        };
        let args_val = serde_json::json!({ "success": success, "output_preview": output_preview });
        let ctx = HookContext {
            event: HookEvent::PostToolUse,
            tool_name: Some(tool_name),
            tool_args: Some(&args_val),
            session_id: &self.session_id,
            workspace_dir: ws,
        };
        for entry in &self.config.hooks.post_tool_use {
            match entry {
                HookEntry::Command { command } => {
                    let _ = run_command_hook(command, &ctx);
                }
                HookEntry::Http { url } => {
                    let url = url.clone();
                    let json = build_ctx_json(&ctx);
                    tokio::spawn(async move { run_http_hook(&url, json).await });
                }
            }
        }
        Ok(())
    }

    fn post_model_turn(&self, session_id: &str) -> Result<HookPostModelTurnResult> {
        let ctx = HookContext {
            event: HookEvent::PostModelTurn,
            tool_name: None,
            tool_args: None,
            session_id,
            workspace_dir: self.workspace_dir.as_deref(),
        };
        let mut reminder_parts = Vec::new();
        for entry in &self.config.hooks.post_model_turn {
            match entry {
                HookEntry::Command { command } => {
                    let result = run_command_hook(command, &ctx);
                    if !result.stdout.is_empty() {
                        reminder_parts.push(result.stdout);
                    }
                }
                HookEntry::Http { url } => {
                    let url = url.clone();
                    let json = build_ctx_json(&ctx);
                    tokio::spawn(async move { run_http_hook(&url, json).await });
                }
            }
        }
        Ok(HookPostModelTurnResult {
            system_reminder: if reminder_parts.is_empty() {
                None
            } else {
                Some(reminder_parts.join("\n"))
            },
            force_new_turn: false,
        })
    }
}

// ─── Tests ───────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_empty_config() {
        let json = r#"{"hooks":{}}"#;
        let config: HooksConfig = serde_json::from_str(json).unwrap();
        assert!(config.hooks.pre_tool_use.is_empty());
        assert!(config.hooks.post_tool_use.is_empty());
    }

    #[test]
    fn parse_command_hook() {
        let json = r#"{
            "hooks": {
                "pre_tool_use": [
                    { "type": "command", "command": "echo test" }
                ]
            }
        }"#;
        let config: HooksConfig = serde_json::from_str(json).unwrap();
        assert_eq!(config.hooks.pre_tool_use.len(), 1);
        match &config.hooks.pre_tool_use[0] {
            HookEntry::Command { command } => assert_eq!(command, "echo test"),
            _ => panic!("Expected Command variant"),
        }
    }

    #[test]
    fn parse_http_hook() {
        let json = r#"{
            "hooks": {
                "post_model_turn": [
                    { "type": "http", "url": "http://localhost:9999/hook" }
                ]
            }
        }"#;
        let config: HooksConfig = serde_json::from_str(json).unwrap();
        match &config.hooks.post_model_turn[0] {
            HookEntry::Http { url } => assert_eq!(url, "http://localhost:9999/hook"),
            _ => panic!("Expected Http variant"),
        }
    }

    #[test]
    fn exit_code_2_means_blocked() {
        let ctx = HookContext {
            event: HookEvent::PreToolUse,
            tool_name: Some("bash"),
            tool_args: None,
            session_id: "test-session",
            workspace_dir: None,
        };
        let result = run_command_hook("exit 2", &ctx);
        assert_eq!(result.exit_code, 2);
    }

    #[test]
    fn exit_code_0_not_blocked() {
        let ctx = HookContext {
            event: HookEvent::PreToolUse,
            tool_name: Some("bash"),
            tool_args: None,
            session_id: "test-session",
            workspace_dir: None,
        };
        let result = run_command_hook("echo allowed", &ctx);
        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout, "allowed");
    }
}
