use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use tokio::process::Command;
use tokio::time::{timeout, Duration};

/// Tool definitions and execution trait
pub mod bash;
pub mod file;
pub mod search;

pub use bash::*;
pub use file::*;
pub use search::*;

/// Types of tools available
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum ToolType {
    ReadFile,
    WriteFile,
    EditFile,
    Bash,
    Search,
    Git,
    Lsp,
}

impl ToolType {
    pub fn name(&self) -> &str {
        match self {
            Self::ReadFile => "read_file",
            Self::WriteFile => "write_file",
            Self::EditFile => "edit_file",
            Self::Bash => "bash",
            Self::Search => "search",
            Self::Git => "git",
            Self::Lsp => "lsp",
        }
    }
    
    pub fn description(&self) -> &str {
        match self {
            Self::ReadFile => "Read the contents of a file",
            Self::WriteFile => "Write content to a file (creates or overwrites)",
            Self::EditFile => "Edit an existing file with precise changes",
            Self::Bash => "Execute a bash command",
            Self::Search => "Search for text in files using ripgrep",
            Self::Git => "Execute git commands",
            Self::Lsp => "Query LSP for code intelligence",
        }
    }
    
    pub fn icon(&self) -> &str {
        match self {
            Self::ReadFile => "🔧",
            Self::WriteFile => "✏️",
            Self::EditFile => "📝",
            Self::Bash => "⚡",
            Self::Search => "🔍",
            Self::Git => "🔀",
            Self::Lsp => "💡",
        }
    }
    
    /// Returns JSON schema for tool parameters
    pub fn parameters_schema(&self) -> serde_json::Value {
        match self {
            Self::ReadFile => serde_json::json!({
                "type": "object",
                "properties": {
                    "path": {
                        "type": "string",
                        "description": "Relative path from workspace root"
                    }
                },
                "required": ["path"]
            }),
            Self::WriteFile => serde_json::json!({
                "type": "object",
                "properties": {
                    "path": {
                        "type": "string",
                        "description": "Relative path from workspace root"
                    },
                    "content": {
                        "type": "string",
                        "description": "File content"
                    },
                    "create_dirs": {
                        "type": "boolean",
                        "description": "Create parent directories if they don't exist",
                        "default": true
                    }
                },
                "required": ["path", "content"]
            }),
            Self::EditFile => serde_json::json!({
                "type": "object",
                "properties": {
                    "path": {
                        "type": "string",
                        "description": "Relative path from workspace root"
                    },
                    "edits": {
                        "type": "array",
                        "description": "List of edits to apply",
                        "items": {
                            "type": "object",
                            "properties": {
                                "start_line": { "type": "integer" },
                                "end_line": { "type": "integer" },
                                "new_content": { "type": "string" }
                            },
                            "required": ["start_line", "end_line", "new_content"]
                        }
                    }
                },
                "required": ["path", "edits"]
            }),
            Self::Bash => serde_json::json!({
                "type": "object",
                "properties": {
                    "command": {
                        "type": "string",
                        "description": "Bash command to execute"
                    }
                },
                "required": ["command"]
            }),
            Self::Search => serde_json::json!({
                "type": "object",
                "properties": {
                    "pattern": {
                        "type": "string",
                        "description": "Pattern to search for"
                    },
                    "file_pattern": {
                        "type": "string",
                        "description": "Optional file glob pattern"
                    },
                    "case_sensitive": {
                        "type": "boolean",
                        "default": false
                    }
                },
                "required": ["pattern"]
            }),
            Self::Git => serde_json::json!({
                "type": "object",
                "properties": {
                    "subcommand": {
                        "type": "string",
                        "enum": ["status", "diff", "log", "add", "commit"],
                        "description": "Git subcommand to execute"
                    },
                    "args": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Additional arguments"
                    }
                },
                "required": ["subcommand"]
            }),
            Self::Lsp => serde_json::json!({
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["hover", "definition", "references", "diagnostics"],
                        "description": "LSP action to perform"
                    },
                    "path": {
                        "type": "string",
                        "description": "File path"
                    },
                    "line": {
                        "type": "integer",
                        "description": "Line number (0-indexed)"
                    },
                    "column": {
                        "type": "integer",
                        "description": "Column number (0-indexed)"
                    }
                },
                "required": ["action", "path"]
            }),
        }
    }
}

/// Execution state of a tool
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolStatus {
    Pending,
    AwaitingApproval,
    Running { percent: u8, elapsed_ms: u64 },
    Success { duration_ms: u64 },
    Error { message: String },
    Rejected,
}

/// A single tool execution
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ToolExecution {
    pub id: String,
    pub tool: ToolType,
    pub args: serde_json::Value,
    pub status: ToolStatus,
    pub result: Option<ToolExecutionResult>,
}

/// Result of executing a tool
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ToolExecutionResult {
    pub success: bool,
    pub output: String,
    pub error: Option<String>,
    pub metadata: ToolMetadata,
}

/// Metadata about tool execution
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ToolMetadata {
    pub duration_ms: u64,
    pub bytes_read: Option<usize>,
    pub bytes_written: Option<usize>,
    pub files_affected: Vec<String>,
}

/// Permission configuration for tools
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolPermissions {
    pub version: String,
    pub auto_execute: PermissionGroup,
    pub require_confirmation: PermissionGroup,
    pub forbidden: PermissionGroup,
    pub bash_rules: BashRules,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PermissionGroup {
    pub tools: Vec<String>,
}

impl ToolPermissions {
    pub fn should_approve(&self, tool: &ToolType, args: &serde_json::Value) -> bool {
        let name = tool.name();
        
        if self.forbidden.tools.contains(&name.to_string()) {
            return true;
        }

        if tool == &ToolType::Bash {
            if let Some(command) = args.get("command").and_then(|v| v.as_str()) {
                let base_cmd = command.split_whitespace().next().unwrap_or("");
                if self.bash_rules.auto_execute.contains(&base_cmd.to_string()) 
                   || self.bash_rules.auto_execute.contains(&command.to_string()) {
                    return false;
                }
                return true;
            }
        }

        if self.auto_execute.tools.contains(&name.to_string()) {
            return false;
        }

        true
    }
}

/// Manages tool execution lifecycle
pub struct ToolExecutor {
    timeout_seconds: u64,
    pending_approvals: HashMap<String, ToolExecution>,
}

impl ToolExecutor {
    pub fn new(timeout_seconds: u64) -> Self {
        Self {
            timeout_seconds,
            pending_approvals: HashMap::new(),
        }
    }

    pub async fn execute(&self, tool: ToolType, args: serde_json::Value) -> anyhow::Result<ToolExecutionResult> {
        let start = std::time::Instant::now();
        
        let result = match tool {
            ToolType::ReadFile => file::read_file(&args).await,
            ToolType::WriteFile => file::write_file(&args).await,
            ToolType::EditFile => file::edit_file(&args).await,
            ToolType::Bash => bash::execute(&args, self.timeout_seconds).await,
            ToolType::Search => search::search(&args).await,
            ToolType::Git => bash::execute_git(&args, self.timeout_seconds).await,
            ToolType::Lsp => Err(anyhow::anyhow!("LSP tool not implemented")),
        };

        let duration_ms = start.elapsed().as_millis() as u64;
        
        result.map(|output| ToolExecutionResult {
            success: true,
            output,
            error: None,
            metadata: ToolMetadata {
                duration_ms,
                bytes_read: None,
                bytes_written: None,
                files_affected: vec![],
            },
        })
    }

    pub async fn approve_tool(&mut self, tool_id: &str) -> anyhow::Result<()> {
        if let Some(execution) = self.pending_approvals.remove(tool_id) {
            // Execute the approved tool
        }
        Ok(())
    }

    pub async fn reject_tool(&mut self, tool_id: &str) -> anyhow::Result<()> {
        self.pending_approvals.remove(tool_id);
        Ok(())
    }

    pub async fn cancel_all(&mut self) -> anyhow::Result<()> {
        self.pending_approvals.clear();
        Ok(())
    }
}
