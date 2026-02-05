use serde::{Deserialize, Serialize};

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

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BashPermission {
    Allowed,
    RequiresApproval,
    Forbidden,
}

impl BashConfig {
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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BashRules {
    pub auto_execute: Vec<String>,
    pub require_confirmation: Vec<String>,
    pub forbidden: Vec<String>,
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
