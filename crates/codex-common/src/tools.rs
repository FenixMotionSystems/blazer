use serde::{Deserialize, Serialize};

// =============================================================================
// Tool Type — Every capability the agent has
// =============================================================================

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum ToolType {
    // --- File Operations ---
    /// Read file contents. Supports offset/limit for large files.
    /// Read-only, safe to auto-execute.
    ReadFile,

    /// Write/create a file (full content replacement).
    /// Destructive: overwrites existing content.
    WriteFile,

    /// Edit a file with precise string replacements (old_string → new_string).
    /// Safer than WriteFile: only changes what's specified.
    EditFile,

    // --- Search & Navigation ---
    /// Search file contents using ripgrep (regex patterns).
    /// Read-only.
    Grep,

    /// Find files by glob pattern (e.g., "**/*.rs", "src/**/mod.rs").
    /// Read-only.
    Glob,

    // --- Terminal ---
    /// Execute a shell command with timeout.
    /// Danger level varies by command (ls=safe, rm -rf=destructive).
    Bash,

    /// Execute git operations.
    /// Read ops (status/log/diff) are safe; write ops (commit/push) need approval.
    Git,

    // --- Internet (executed on client side) ---
    /// Fetch a URL and process its content.
    /// The client executes the fetch; server never touches the internet.
    WebFetch,

    /// Search the web and return results.
    /// Client-side execution, model processes results.
    WebSearch,

    // --- Vision ---
    /// Analyze an image using a vision model (loaded on-demand).
    /// Sends image to vision model with a descriptive prompt.
    ImageAnalysis,

    // --- Sub-Agent ---
    /// Spawn a specialized sub-agent for complex tasks.
    /// Same model, volatile session, structured output (XML contract).
    SubAgent,

    // --- Code Intelligence ---
    /// Query LSP for hover, definitions, references, diagnostics.
    /// Read-only.
    Lsp,

    // --- User Interaction ---
    /// Ask the user a question and get their response.
    /// This allows the LLM to ask questions without breaking its chain of thought.
    AskUser,

    // --- Planning & State ---
    /// Manage a structured todo list to track progress and plan tasks.
    ManageTodoList,

    // --- Backward compatibility alias ---
    /// Legacy alias for Grep. Will be removed in future.
    #[serde(alias = "search")]
    Search,
}

impl ToolType {
    pub fn name(&self) -> &str {
        match self {
            Self::ReadFile => "read_file",
            Self::WriteFile => "write_file",
            Self::EditFile => "edit_file",
            Self::Grep => "grep",
            Self::Glob => "glob",
            Self::Bash => "bash",
            Self::Git => "git",
            Self::WebFetch => "web_fetch",
            Self::WebSearch => "web_search",
            Self::ImageAnalysis => "image_analysis",
            Self::SubAgent => "sub_agent",
            Self::Lsp => "lsp",
            Self::AskUser => "ask_user",
            Self::ManageTodoList => "manage_todo_list",
            Self::Search => "grep", // Legacy → maps to grep
        }
    }

    /// Parse a tool name string back into a ToolType.
    /// Used when parsing LLM output that references tools by name.
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "read_file" | "read" | "Read" => Some(Self::ReadFile),
            "write_file" | "write" | "Write" => Some(Self::WriteFile),
            "edit_file" | "edit" | "Edit" => Some(Self::EditFile),
            "grep" | "search" | "Grep" | "Search" => Some(Self::Grep),
            "glob" | "find" | "Glob" => Some(Self::Glob),
            "bash" | "shell" | "Bash" | "terminal" => Some(Self::Bash),
            "git" | "Git" => Some(Self::Git),
            "web_fetch" | "fetch" | "WebFetch" => Some(Self::WebFetch),
            "web_search" | "WebSearch" => Some(Self::WebSearch),
            "image_analysis" | "vision" | "ImageAnalysis" => Some(Self::ImageAnalysis),
            "sub_agent" | "SubAgent" | "agent" => Some(Self::SubAgent),
            "lsp" | "Lsp" => Some(Self::Lsp),
            "ask_user" | "AskUser" | "question" => Some(Self::AskUser),
            "manage_todo_list" | "todo" | "Todo" => Some(Self::ManageTodoList),
            _ => None,
        }
    }

    pub fn description(&self) -> &str {
        match self {
            Self::ReadFile => "Read file contents with optional offset/limit for large files",
            Self::WriteFile => "Create or overwrite a file with full content",
            Self::EditFile => "Edit a file with precise string replacements (old_string → new_string)",
            Self::Grep => "Search file contents using regex patterns (ripgrep)",
            Self::Glob => "Find files by glob pattern (e.g., '**/*.rs', 'src/**/*.ts')",
            Self::Bash => "Execute a shell command with configurable timeout",
            Self::Git => "Execute git operations (status, diff, log, commit, etc.)",
            Self::WebFetch => "Fetch a URL and process its content (client-side)",
            Self::WebSearch => "Search the web and return results (client-side)",
            Self::ImageAnalysis => "Analyze an image using a vision model with a descriptive prompt",
            Self::SubAgent => "Spawn a specialized sub-agent for a focused task",
            Self::Lsp => "Query LSP for code intelligence (hover, definitions, references)",
            Self::Search => "Search file contents (legacy alias for grep)",
            Self::AskUser => "Ask the user a question and get their response",
            Self::ManageTodoList => "Manage a structured todo list to track progress and plan tasks",
        }
    }

    pub fn icon(&self) -> &str {
        match self {
            Self::ReadFile => "📄",
            Self::WriteFile => "✏️",
            Self::EditFile => "📝",
            Self::Grep => "🔍",
            Self::Glob => "📂",
            Self::Bash => "⚡",
            Self::Git => "🔀",
            Self::WebFetch => "🌐",
            Self::WebSearch => "🔎",
            Self::ImageAnalysis => "👁",
            Self::SubAgent => "🤖",
            Self::Lsp => "💡",
            Self::AskUser => "💬",
            Self::ManageTodoList => "✅",
            Self::Search => "🔍", // Legacy alias
        }
    }

    // =========================================================================
    // Classification — Used by permission system
    // =========================================================================

    /// Read-only tools that never modify state. Safe to auto-execute.
    pub fn is_read_only(&self) -> bool {
        matches!(self,
            Self::ReadFile | Self::Grep | Self::Glob |
            Self::Lsp | Self::Search | Self::WebFetch | Self::WebSearch |
            Self::ImageAnalysis | Self::AskUser | Self::ManageTodoList
        )
    }

    /// Tools that can modify or destroy files/state.
    pub fn is_destructive(&self) -> bool {
        matches!(self, Self::WriteFile | Self::EditFile | Self::Bash | Self::Git | Self::SubAgent)
    }

    /// Tools that require network access (executed on client side).
    pub fn is_network(&self) -> bool {
        matches!(self, Self::WebFetch | Self::WebSearch | Self::ImageAnalysis)
    }

    /// Tools that are internal (not directly callable by user, used by agent).
    pub fn is_internal(&self) -> bool {
        matches!(self, Self::SubAgent | Self::AskUser)
    }

    /// All tool types in canonical order (for schema generation, UI, etc.)
    pub fn all() -> &'static [ToolType] {
        &[
            Self::ReadFile,
            Self::WriteFile,
            Self::EditFile,
            Self::Grep,
            Self::Glob,
            Self::Bash,
            Self::Git,
            Self::WebFetch,
            Self::WebSearch,
            Self::ImageAnalysis,
            Self::SubAgent,
            Self::Lsp,
            Self::AskUser,
        ]
    }

    // =========================================================================
    // JSON Schema — For LLM tool calling
    // =========================================================================

    /// Returns JSON schema for tool parameters.
    /// This schema is injected into the system prompt so the LLM knows
    /// how to call each tool with the correct arguments.
    pub fn parameters_schema(&self) -> serde_json::Value {
        match self {
            Self::ReadFile => serde_json::json!({
                "type": "object",
                "properties": {
                    "path": {
                        "type": "string",
                        "description": "Absolute or relative path to the file"
                    },
                    "offset": {
                        "type": "integer",
                        "description": "Line number to start reading from (1-indexed). Optional, for large files."
                    },
                    "limit": {
                        "type": "integer",
                        "description": "Maximum number of lines to read. Optional, defaults to entire file."
                    }
                },
                "required": ["path"]
            }),

            Self::WriteFile => serde_json::json!({
                "type": "object",
                "properties": {
                    "path": {
                        "type": "string",
                        "description": "Path to the file to create or overwrite"
                    },
                    "content": {
                        "type": "string",
                        "description": "Full file content to write"
                    }
                },
                "required": ["path", "content"]
            }),

            Self::EditFile => serde_json::json!({
                "type": "object",
                "properties": {
                    "path": {
                        "type": "string",
                        "description": "Path to the file to edit"
                    },
                    "old_string": {
                        "type": "string",
                        "description": "Exact string to find and replace. Must be unique in the file."
                    },
                    "new_string": {
                        "type": "string",
                        "description": "Replacement string. Must be different from old_string."
                    },
                    "replace_all": {
                        "type": "boolean",
                        "description": "Replace all occurrences (default false, only first match).",
                        "default": false
                    }
                },
                "required": ["path", "old_string", "new_string"]
            }),

            Self::Grep | Self::Search => serde_json::json!({
                "type": "object",
                "properties": {
                    "pattern": {
                        "type": "string",
                        "description": "Regex pattern to search for in file contents"
                    },
                    "path": {
                        "type": "string",
                        "description": "Directory or file to search in. Defaults to workspace root."
                    },
                    "glob": {
                        "type": "string",
                        "description": "Glob filter for files (e.g., '*.rs', '*.{ts,tsx}')"
                    },
                    "case_sensitive": {
                        "type": "boolean",
                        "default": false
                    },
                    "context_lines": {
                        "type": "integer",
                        "description": "Lines of context before and after matches",
                        "default": 2
                    }
                },
                "required": ["pattern"]
            }),

            Self::Glob => serde_json::json!({
                "type": "object",
                "properties": {
                    "pattern": {
                        "type": "string",
                        "description": "Glob pattern to match files (e.g., '**/*.rs', 'src/**/*.ts')"
                    },
                    "path": {
                        "type": "string",
                        "description": "Base directory to search from. Defaults to workspace root."
                    }
                },
                "required": ["pattern"]
            }),

            Self::Bash => serde_json::json!({
                "type": "object",
                "properties": {
                    "command": {
                        "type": "string",
                        "description": "Shell command to execute. Use && for sequential, ; for independent."
                    },
                    "timeout_ms": {
                        "type": "integer",
                        "description": "Timeout in milliseconds (max 600000). Default 120000.",
                        "default": 120000
                    },
                    "description": {
                        "type": "string",
                        "description": "Brief description of what this command does (for user display)"
                    }
                },
                "required": ["command"]
            }),

            Self::Git => serde_json::json!({
                "type": "object",
                "properties": {
                    "subcommand": {
                        "type": "string",
                        "description": "Git subcommand (status, diff, log, add, commit, branch, checkout, etc.)"
                    },
                    "args": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Additional arguments for the git command"
                    }
                },
                "required": ["subcommand"]
            }),

            Self::WebFetch => serde_json::json!({
                "type": "object",
                "properties": {
                    "url": {
                        "type": "string",
                        "description": "URL to fetch (will be upgraded to HTTPS)"
                    },
                    "prompt": {
                        "type": "string",
                        "description": "What information to extract from the page content"
                    }
                },
                "required": ["url", "prompt"]
            }),

            Self::WebSearch => serde_json::json!({
                "type": "object",
                "properties": {
                    "query": {
                        "type": "string",
                        "description": "Search query"
                    },
                    "max_results": {
                        "type": "integer",
                        "description": "Maximum number of results to return",
                        "default": 5
                    }
                },
                "required": ["query"]
            }),

            Self::ImageAnalysis => serde_json::json!({
                "type": "object",
                "properties": {
                    "image_path": {
                        "type": "string",
                        "description": "Path to the image file to analyze"
                    },
                    "prompt": {
                        "type": "string",
                        "description": "Detailed prompt describing what to look for in the image. Be specific about areas of interest."
                    }
                },
                "required": ["image_path", "prompt"]
            }),

            Self::SubAgent => serde_json::json!({
                "type": "object",
                "properties": {
                    "role": {
                        "type": "string",
                        "description": "Specialist role (e.g., 'Rust Refactoring Agent', 'Test Writer', 'Build Verifier')"
                    },
                    "task": {
                        "type": "string",
                        "description": "Specific task with clear success criteria"
                    },
                    "context_files": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Files the sub-agent should read (minimal set for the task)"
                    },
                    "interface_files": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Files to include as signatures/interfaces only (not full content)"
                    },
                    "constraints": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Rules the sub-agent MUST follow (e.g., 'Do not create new files')"
                    },
                    "max_iterations": {
                        "type": "integer",
                        "description": "Max internal iterations before returning (includes compile/verify loops)",
                        "default": 5
                    }
                },
                "required": ["role", "task"]
            }),

            Self::Lsp => serde_json::json!({
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["hover", "definition", "references", "diagnostics", "completion"],
                        "description": "LSP action to perform"
                    },
                    "path": {
                        "type": "string",
                        "description": "File path for the LSP query"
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

            Self::AskUser => serde_json::json!({
                "type": "object",
                "properties": {
// Removed from this history: it came from another project and was rewritten later.
                        "items": { "type": "string" },
                        "description": "Predefined options for the user"
                    },
                    "allow_freeform": {
                        "type": "boolean",
                        "description": "Allow freeform text input"
                    }
                },
                "required": ["question"]
            }),

            Self::ManageTodoList => serde_json::json!({
                "type": "object",
                "properties": {
                    "todo_list": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "id": { "type": "integer" },
                                "title": { "type": "string" },
                                "status": { "type": "string", "enum": ["not-started", "in-progress", "completed"] }
                            },
                            "required": ["id", "title", "status"]
                        },
                        "description": "The complete list of todos"
                    }
                },
                "required": ["todo_list"]
            }),
        }
    }

    /// Generate the tool description for injection into the LLM system prompt.
    /// Format: tool_name(param1: type, param2: type) — description
    pub fn prompt_description(&self) -> String {
        let params = match self {
            Self::ReadFile => "path: str, offset?: int, limit?: int",
            Self::WriteFile => "path: str, content: str",
            Self::EditFile => "path: str, old_string: str, new_string: str, replace_all?: bool",
            Self::Grep | Self::Search => "pattern: str, path?: str, glob?: str, case_sensitive?: bool",
            Self::Glob => "pattern: str, path?: str",
            Self::Bash => "command: str, timeout_ms?: int, description?: str",
            Self::Git => "subcommand: str, args?: [str]",
            Self::WebFetch => "url: str, prompt: str",
            Self::WebSearch => "query: str, max_results?: int",
            Self::ImageAnalysis => "image_path: str, prompt: str",
            Self::SubAgent => "role: str, task: str, context_files?: [str], constraints?: [str]",
            Self::Lsp => "action: str, path: str, line?: int, column?: int",
            Self::AskUser => "question: str, options?: [str], allow_freeform?: bool",
            Self::ManageTodoList => "todo_list: [{id: int, title: str, status: str}]",
        };
        format!("{}({}) — {}", self.name(), params, self.description())
    }
}

// =============================================================================
// Bash Command Permissions
// =============================================================================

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
            // Auto-approved: read-only, safe commands
            allowed_commands: vec![
                // File inspection
                "ls".into(), "dir".into(), "cat".into(), "type".into(),
                "echo".into(), "pwd".into(), "cd".into(),
                "which".into(), "where".into(), "file".into(),
                "wc".into(), "head".into(), "tail".into(),
                "stat".into(), "du".into(), "df".into(),
                // Search
                "grep".into(), "rg".into(), "find".into(), "fd".into(),
                // Git read-only
                "git status".into(), "git log".into(), "git diff".into(),
                "git show".into(), "git branch".into(), "git remote".into(),
                "git stash list".into(),
                // Build/check (non-destructive)
                "cargo check".into(), "cargo test".into(), "cargo clippy".into(),
                "cargo fmt -- --check".into(),
                "npm test".into(), "npm run lint".into(),
                "python -m pytest".into(), "go test".into(),
                // Info
                "node --version".into(), "rustc --version".into(),
                "python --version".into(), "go version".into(),
            ],

            // Require user approval: modifying but common
            requires_approval: vec![
                // File operations
                "rm".into(), "del".into(), "mv".into(), "move".into(),
                "cp".into(), "copy".into(), "mkdir".into(), "touch".into(),
                "chmod".into(), "chown".into(), "rename".into(),
                // Git write operations
                "git commit".into(), "git push".into(), "git pull".into(),
                "git merge".into(), "git rebase".into(), "git reset".into(),
                "git checkout".into(), "git stash".into(), "git tag".into(),
                "git cherry-pick".into(),
                // Build/run
                "cargo build".into(), "cargo run".into(), "cargo install".into(),
                "cargo add".into(), "cargo remove".into(),
                "npm install".into(), "npm uninstall".into(), "npm run build".into(),
                "pip install".into(), "pip uninstall".into(),
                // Network
                "curl".into(), "wget".into(), "ssh".into(), "scp".into(),
                // Docker
                "docker".into(), "docker-compose".into(),
            ],

            // NEVER allowed: destructive system commands
            forbidden_commands: vec![
                // Privilege escalation
                "sudo".into(), "su".into(), "runas".into(),
                // Disk destruction
                "dd".into(), "mkfs".into(), "fdisk".into(),
                "format".into(), "diskpart".into(),
                // System control
                "reboot".into(), "shutdown".into(), "halt".into(),
                "systemctl".into(), "service".into(),
                // Process killing (use with caution)
                "kill -9".into(), "killall".into(), "taskkill /f".into(),
                // Dangerous git
                "git push --force main".into(), "git push --force master".into(),
                "git push -f main".into(), "git push -f master".into(),
                // Fork bombs / recursive destruction
                ":(){ :|:& };:".into(),
                "rm -rf /".into(), "rm -rf ~".into(), "rm -rf /*".into(),
                "del /s /q C:\\".into(),
            ],

            timeout_seconds: 120,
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
        let cmd = command.trim();

        // Check forbidden first (highest priority)
        if self.forbidden_commands.iter().any(|c| cmd.starts_with(c)) {
            return BashPermission::Forbidden;
        }

        // Check requires approval
        if self.requires_approval.iter().any(|c| cmd.starts_with(c)) {
            return BashPermission::RequiresApproval;
        }

        // Check allowed
        if self.allowed_commands.iter().any(|c| cmd.starts_with(c)) {
            return BashPermission::Allowed;
        }

        // Default: unknown commands require approval
        BashPermission::RequiresApproval
    }
}

// =============================================================================
// Permission System — 3 Levels (Security → App → Project)
// =============================================================================

/// Level 1: Global security rules. NEVER overridable.
/// Loaded from server config. Blocks destructive system operations.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SecurityRules {
    /// Path patterns that are NEVER writable (regex or glob)
    pub blocked_paths: Vec<String>,
    /// Bash commands that are NEVER executable
    pub blocked_commands: Vec<String>,
    /// Git operations that are NEVER allowed
    pub blocked_git_ops: Vec<String>,
    /// Maximum file size the agent can write (bytes)
    pub max_write_size_bytes: u64,
}

impl Default for SecurityRules {
    fn default() -> Self {
        Self {
            blocked_paths: vec![
                // Unix system paths
                "/boot".into(), "/sys".into(), "/proc".into(),
                "/dev".into(), "/etc/passwd".into(), "/etc/shadow".into(),
                // Windows system paths
                "C:\\Windows".into(), "C:\\Program Files".into(),
                "C:\\Program Files (x86)".into(),
                // Server own paths (model files, config, data)
                "/server".into(), "/models".into(),
                // Version control internals
                ".git/objects".into(), ".git/refs".into(), ".git/HEAD".into(),
                ".git/config".into(), ".git/hooks".into(),
                // Secrets / credentials
                ".env".into(), ".env.local".into(), ".env.production".into(),
                "credentials.json".into(), "secrets.yaml".into(),
                "id_rsa".into(), "id_ed25519".into(),
                ".ssh/".into(),
            ],
            blocked_commands: vec![
                "sudo".into(), "su".into(), "runas".into(),
                "dd".into(), "mkfs".into(), "fdisk".into(), "format".into(),
                "reboot".into(), "shutdown".into(), "halt".into(),
                "rm -rf /".into(), "rm -rf /*".into(), "rm -rf ~".into(),
                "del /s /q C:\\".into(),
                ":(){ :|:& };:".into(),
            ],
            blocked_git_ops: vec![
                "push --force main".into(),
                "push --force master".into(),
                "push -f main".into(),
                "push -f master".into(),
                "reset --hard".into(),
            ],
            max_write_size_bytes: 10 * 1024 * 1024, // 10MB
        }
    }
}

impl SecurityRules {
    /// Check if a path is blocked by security rules
    pub fn is_path_blocked(&self, path: &str) -> bool {
        let normalized = path.replace('\\', "/").to_lowercase();
        self.blocked_paths.iter().any(|blocked| {
            let b = blocked.replace('\\', "/").to_lowercase();
            normalized.starts_with(&b) || normalized.contains(&b)
        })
    }

    /// Check if a bash command is blocked by security rules
    pub fn is_command_blocked(&self, command: &str) -> bool {
        let cmd = command.trim();
        self.blocked_commands.iter().any(|blocked| cmd.starts_with(blocked))
    }

    /// Check if a git operation is blocked
    pub fn is_git_op_blocked(&self, subcommand: &str, args: &[String]) -> bool {
        let full = format!("{} {}", subcommand, args.join(" "));
        self.blocked_git_ops.iter().any(|blocked| full.contains(blocked))
    }
}

/// Level 2: Per-application tool availability.
/// Defines which tools are enabled for each client app (TUI, Editor, Web UI).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppToolConfig {
    /// Application identifier
    pub app_id: String,
    /// Tools available in this application
    pub enabled_tools: Vec<ToolType>,
    /// Tools that auto-execute without approval in this app
    pub auto_approve: Vec<ToolType>,
    /// App-specific settings
    pub settings: AppSettings,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct AppSettings {
    /// Whether edits block until user accepts/rejects (TUI: true, Editor: false)
    pub edits_block_until_reviewed: bool,
    /// Whether to stream edit tokens in real-time (Editor: true, TUI: false)
    pub stream_edit_tokens: bool,
    /// Enable persistent memory across sessions (Web UI: true, others: false)
    pub persistent_memory: bool,
    /// Enable image analysis tool (Web UI: true, others: false)
    pub image_analysis_enabled: bool,
    /// Enable tree-sitter context for edits (Editor: true, TUI: optional)
    pub tree_sitter_context: bool,
}

impl AppToolConfig {
    /// Default config for the TUI client
    pub fn tui() -> Self {
        Self {
            app_id: "tui".into(),
            enabled_tools: vec![
                ToolType::ReadFile, ToolType::WriteFile, ToolType::EditFile,
                ToolType::Grep, ToolType::Glob,
                ToolType::Bash, ToolType::Git,
                ToolType::WebFetch, ToolType::WebSearch,
                ToolType::SubAgent, ToolType::Lsp,
            ],
            auto_approve: vec![
                ToolType::ReadFile, ToolType::Grep, ToolType::Glob,
                ToolType::Lsp,
            ],
            settings: AppSettings {
                edits_block_until_reviewed: true,
                stream_edit_tokens: false,
                persistent_memory: false,
                image_analysis_enabled: false,
                tree_sitter_context: false,
                ..Default::default()
            },
        }
    }

    /// Default config for the code editor (ScalePad / Hyper-Link)
    pub fn editor() -> Self {
        Self {
            app_id: "editor".into(),
            enabled_tools: vec![
                ToolType::ReadFile, ToolType::WriteFile, ToolType::EditFile,
                ToolType::Grep, ToolType::Glob,
                ToolType::Bash, ToolType::Git,
                ToolType::WebFetch, ToolType::WebSearch,
                ToolType::SubAgent, ToolType::Lsp,
                // Editor-specific tools would go here (EditorControl, etc.)
            ],
            auto_approve: vec![
                ToolType::ReadFile, ToolType::Grep, ToolType::Glob,
                ToolType::Lsp, ToolType::EditFile, // Editor auto-applies edits
            ],
            settings: AppSettings {
                edits_block_until_reviewed: false,
                stream_edit_tokens: true,
                persistent_memory: false,
                image_analysis_enabled: false,
                tree_sitter_context: true,
                ..Default::default()
            },
        }
    }

    /// Default config for the web UI (chat only, restricted)
    pub fn web_ui() -> Self {
        Self {
            app_id: "web_ui".into(),
            enabled_tools: vec![
                ToolType::ReadFile, ToolType::Grep, ToolType::Glob,
                ToolType::WebFetch, ToolType::WebSearch,
                ToolType::ImageAnalysis,
                ToolType::Lsp,
                // NO: WriteFile, EditFile, Bash, Git (security)
            ],
            auto_approve: vec![
                ToolType::ReadFile, ToolType::Grep, ToolType::Glob,
                ToolType::Lsp,
            ],
            settings: AppSettings {
                edits_block_until_reviewed: false,
                stream_edit_tokens: false,
                persistent_memory: true,
                image_analysis_enabled: true,
                tree_sitter_context: false,
                ..Default::default()
            },
        }
    }

    /// Check if a tool is enabled in this application
    pub fn is_tool_enabled(&self, tool: &ToolType) -> bool {
        self.enabled_tools.contains(tool)
    }

    /// Check if a tool is auto-approved in this application
    pub fn is_auto_approved(&self, tool: &ToolType) -> bool {
        self.auto_approve.contains(tool)
    }
}

/// Level 3: Per-project overrides.
/// Can ONLY restrict (disable tools or add approval), never enable beyond app config.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ProjectToolConfig {
    /// Project identifier (usually folder name)
    pub project_id: String,
    /// Tools explicitly disabled for this project
    pub disabled_tools: Vec<ToolType>,
    /// Tools that require approval even if app auto-approves them
    pub force_approval: Vec<ToolType>,
    /// Additional blocked paths specific to this project
    pub blocked_paths: Vec<String>,
    /// Pre-edit verification commands (e.g., "cargo clippy")
    pub pre_edit_checks: Vec<String>,
    /// Post-edit verification commands (e.g., "cargo build")
    pub post_edit_checks: Vec<String>,
}

// =============================================================================
// Unified Permission Evaluator — 3-level cascade
// =============================================================================

/// Evaluates tool permissions through the 3-level cascade:
/// Security (global) → App (per-client) → Project (per-workspace)
pub struct PermissionEvaluator {
    pub security: SecurityRules,
    pub app: AppToolConfig,
    pub project: ProjectToolConfig,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PermissionResult {
    /// Tool can execute automatically
    AutoExecute,
    /// Tool needs user approval before execution
    RequiresApproval,
    /// Tool is blocked and cannot execute
    Blocked(String),
}

impl PermissionEvaluator {
    pub fn new(security: SecurityRules, app: AppToolConfig, project: ProjectToolConfig) -> Self {
        Self { security, app, project }
    }

    /// Evaluate whether a tool can execute with the given arguments.
    /// Cascade: Security → App → Project
    pub fn evaluate(&self, tool: &ToolType, args: &serde_json::Value) -> PermissionResult {
        // === Level 1: Global Security (NEVER overridable) ===

        // Check path-based security
        if let Some(path) = args.get("path").and_then(|v| v.as_str()) {
            if self.security.is_path_blocked(path) {
                return PermissionResult::Blocked(
                    format!("Security: path '{}' is blocked", path)
                );
            }
        }

        // Check bash command security
        if *tool == ToolType::Bash {
            if let Some(cmd) = args.get("command").and_then(|v| v.as_str()) {
                if self.security.is_command_blocked(cmd) {
                    return PermissionResult::Blocked(
                        format!("Security: command '{}' is blocked", cmd)
                    );
                }
            }
        }

        // Check git operation security
        if *tool == ToolType::Git {
            if let Some(subcmd) = args.get("subcommand").and_then(|v| v.as_str()) {
                let git_args: Vec<String> = args.get("args")
                    .and_then(|v| v.as_array())
                    .map(|arr| arr.iter().filter_map(|v| v.as_str().map(String::from)).collect())
                    .unwrap_or_default();
                if self.security.is_git_op_blocked(subcmd, &git_args) {
                    return PermissionResult::Blocked(
                        format!("Security: git {} is blocked", subcmd)
                    );
                }
            }
        }

        // Check write size
        if let Some(content) = args.get("content").and_then(|v| v.as_str()) {
            if content.len() as u64 > self.security.max_write_size_bytes {
                return PermissionResult::Blocked(
                    format!("Security: content exceeds max write size ({}MB)",
                        self.security.max_write_size_bytes / 1024 / 1024)
                );
            }
        }

        // === Level 2: Application (per-client) ===

        if !self.app.is_tool_enabled(tool) {
            return PermissionResult::Blocked(
                format!("App '{}': tool '{}' not enabled", self.app.app_id, tool.name())
            );
        }

        // === Level 3: Project (per-workspace) ===

        if self.project.disabled_tools.contains(tool) {
            return PermissionResult::Blocked(
                format!("Project '{}': tool '{}' disabled", self.project.project_id, tool.name())
            );
        }

        // Check project-specific blocked paths
        if let Some(path) = args.get("path").and_then(|v| v.as_str()) {
            if self.project.blocked_paths.iter().any(|bp| path.contains(bp)) {
                return PermissionResult::Blocked(
                    format!("Project: path '{}' blocked", path)
                );
            }
        }

        // Check if project forces approval
        if self.project.force_approval.contains(tool) {
            return PermissionResult::RequiresApproval;
        }

        // If app auto-approves this tool
        if self.app.is_auto_approved(tool) {
            return PermissionResult::AutoExecute;
        }

        // Default: read-only tools auto-execute, others require approval
        if tool.is_read_only() {
            PermissionResult::AutoExecute
        } else {
            PermissionResult::RequiresApproval
        }
    }
}

// =============================================================================
// Legacy compatibility
// =============================================================================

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

        if *tool == ToolType::Bash {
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
