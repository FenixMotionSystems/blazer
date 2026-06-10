//! Client-Server Handshake Protocol
//!
//! When a client (TUI, Editor, Web UI, external tool) connects to the server,
//! it sends a handshake message identifying:
//! - What application it is (TUI, Editor, Web UI)
//! - What device it's on (PC name for session routing)
//! - What project/workspace it's working on
//! - What capabilities it has (tools it can execute)
//!
//! The server uses this to:
//! 1. Load the correct permission config (security → app → project)
//! 2. Route to existing session or create new one
//! 3. Inject the appropriate system prompt
//! 4. Return session state (history, pending tasks)

use serde::{Deserialize, Serialize};

// =============================================================================
// Handshake Request (Client → Server)
// =============================================================================

/// Sent by the client immediately after WebSocket connection.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HandshakeRequest {
    /// Protocol version (for backward compatibility)
    pub protocol_version: u32,

    /// Client identification
    pub client: ClientInfo,

    /// Workspace/project context
    pub workspace: WorkspaceInfo,

    /// Requested session (resume existing or create new)
    pub session: SessionRequest,

    /// Client capabilities (what tools the client can execute locally)
    pub capabilities: ClientCapabilities,
}

/// Information about the connecting client.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ClientInfo {
    /// Application type: "tui", "editor", "web_ui", "claude_code", "open_code"
    pub app_id: String,

    /// Human-readable app name (e.g., "FenixPad Editor v0.1")
    pub app_name: String,

    /// Device/machine name (for session routing)
    /// e.g., "matebook", "desktop-windows", "server-linux"
    pub device_name: String,

    /// Operating system: "windows", "linux", "macos"
    pub os: String,

    /// Client version
    pub version: String,
}

/// Information about the workspace the client is working in.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WorkspaceInfo {
    /// Absolute path to the workspace root on the client machine
    pub root_path: String,

    /// Project name (usually the folder name)
    pub project_name: String,

    /// Git info (if available)
    pub git_info: Option<GitInfo>,

    /// Primary language detected (for system prompt customization)
    pub primary_language: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GitInfo {
    /// Current branch
    pub branch: String,
    /// Whether there are uncommitted changes
    pub has_changes: bool,
    /// Remote URL (if configured)
    pub remote_url: Option<String>,
}

/// How to handle the session.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum SessionRequest {
    /// Create a new session
    New {
        /// Optional name for the session
        name: Option<String>,
    },
    /// Resume the most recent session for this device+app+project
    ResumeLatest,
    /// Resume a specific session by ID
    ResumeById { session_id: String },
    /// List available sessions for this device+app+project
    ListSessions,
}

/// What the client can do locally.
/// The server uses this to know which tools to delegate to the client
/// vs. handle server-side.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ClientCapabilities {
    /// Tools the client can execute locally
    /// (ReadFile, WriteFile, EditFile, Bash, Git, Grep, Glob, WebFetch, WebSearch)
    pub local_tools: Vec<String>,

    /// Whether the client has a terminal for bash execution
    pub has_terminal: bool,

    /// Whether the client can access the internet (for WebFetch/WebSearch)
    pub has_internet: bool,

    /// Whether the client supports streaming responses
    pub supports_streaming: bool,

    /// Whether the client supports tool approval UI
    pub supports_tool_approval: bool,

    /// Whether the client supports diff/edit preview
    pub supports_diff_preview: bool,

    /// Maximum file size the client will read (for large file warnings)
    pub max_file_read_bytes: u64,
}

impl ClientCapabilities {
    /// Default capabilities for TUI client
    pub fn tui() -> Self {
        Self {
            local_tools: vec![
                "read_file".into(),
                "write_file".into(),
                "edit_file".into(),
                "bash".into(),
                "git".into(),
                "grep".into(),
                "glob".into(),
                "web_fetch".into(),
                "web_search".into(),
            ],
            has_terminal: true,
            has_internet: true,
            supports_streaming: true,
            supports_tool_approval: true,
            supports_diff_preview: true,
            max_file_read_bytes: 10 * 1024 * 1024, // 10MB
        }
    }

    /// Default capabilities for code editor
    pub fn editor() -> Self {
        Self {
            local_tools: vec![
                "read_file".into(),
                "write_file".into(),
                "edit_file".into(),
                "bash".into(),
                "git".into(),
                "grep".into(),
                "glob".into(),
                "web_fetch".into(),
                "web_search".into(),
                "lsp".into(), // Editor has LSP access
            ],
            has_terminal: true,
            has_internet: true,
            supports_streaming: true,
            supports_tool_approval: true,
            supports_diff_preview: true,
            max_file_read_bytes: 50 * 1024 * 1024, // 50MB
        }
    }

    /// Default capabilities for web UI (restricted)
    pub fn web_ui() -> Self {
        Self {
            local_tools: vec![
                "read_file".into(),
                "grep".into(),
                "glob".into(),
                "web_fetch".into(),
                "web_search".into(),
            ],
            has_terminal: false,
            has_internet: true,
            supports_streaming: true,
            supports_tool_approval: false,
            supports_diff_preview: false,
            max_file_read_bytes: 5 * 1024 * 1024, // 5MB
        }
    }
}

// =============================================================================
// Handshake Response (Server → Client)
// =============================================================================

/// Sent by the server after processing the handshake.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HandshakeResponse {
    /// Whether the handshake was accepted
    pub accepted: bool,

    /// Server info
    pub server: ServerInfo,

    /// Session info (if accepted)
    pub session: Option<SessionInfo>,

    /// Resolved permissions for this client+project
    pub permissions: ResolvedPermissions,

    /// System prompt that will be used for this session
    /// (client can display this if desired)
    pub system_prompt_summary: String,

    /// Error message if not accepted
    pub error: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ServerInfo {
    /// Server version
    pub version: String,
    /// Model currently loaded
    pub model_name: String,
    /// Model size info
    pub model_size: String,
    /// Available VRAM (MB)
    pub vram_available_mb: u64,
    /// KV cache capacity (estimated tokens)
    pub max_context_tokens: usize,
    /// FIM model loaded (for autocompletion)
    pub fim_model: Option<String>,
    /// Vision model available
    pub vision_model: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SessionInfo {
    /// Session ID (UUID)
    pub session_id: String,
    /// Whether this is a new or resumed session
    pub is_new: bool,
    /// If resumed, the compaction summary (if any)
    pub compaction_summary: Option<String>,
    /// Number of messages in the session
    pub message_count: usize,
    /// Last activity timestamp
    pub last_activity: Option<String>,
}

/// The effective permissions after evaluating all 3 levels.
/// Sent to the client so it can pre-filter actions in the UI.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ResolvedPermissions {
    /// Tools the agent can use (after security + app + project filtering)
    pub available_tools: Vec<String>,
    /// Tools that auto-execute (no approval needed)
    pub auto_approved_tools: Vec<String>,
    /// Tools that require user approval
    pub approval_required_tools: Vec<String>,
    /// Tools that are blocked
    pub blocked_tools: Vec<String>,
}

// =============================================================================
// Session Storage Path Resolution
// =============================================================================

/// Given a handshake, resolve the session storage path on the server.
///
/// Structure: /data/{device_name}/{app_id}/{project_name}/
///
/// Examples:
/// - /data/matebook/tui/blazer-project/
/// - /data/desktop-windows/editor/my-web-app/
/// - /data/matebook/web_ui/general-chat/
pub fn resolve_session_path(req: &HandshakeRequest, data_root: &str) -> String {
    let device = sanitize_path_component(&req.client.device_name);
    let app = sanitize_path_component(&req.client.app_id);
    let project = sanitize_path_component(&req.workspace.project_name);

    format!("{}/{}/{}/{}", data_root, device, app, project)
}

/// Sanitize a string for use as a path component.
/// Replaces special characters with underscores.
fn sanitize_path_component(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect::<String>()
        .to_lowercase()
}
