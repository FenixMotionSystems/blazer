pub mod utils;
pub use self::utils::*;

pub mod models;
pub use self::models::*;

pub mod modals;
pub use self::modals::*;

pub mod session_state;

pub mod subagent_names;

pub mod render;

mod agents_config_io;
mod app_agents_modal;
mod app_click;
mod app_client_config;
mod app_command_menu;
mod app_compaction;
mod app_compaction_helpers;
mod app_context_metrics;
mod app_history;
mod app_input;
mod app_llm_config;
mod app_mcp_client;
mod app_mcp_picker;
mod app_message_state;
mod app_model_picker;
mod app_model_selection;
mod app_provider_picker;
mod app_revert_picker;
mod app_scroll;
mod app_server_backend;
mod app_session_meta;
mod app_session_picker;
mod app_session_state;
mod app_tool_approval;
mod app_undo_redo;
pub mod chrome;
mod clipboard;
mod config_paths;
mod image_utils;
pub mod messages;
mod session_sync;
mod text_utils;
pub mod theme;
pub mod tools_ui;

use crate::tui::messages::wrap_char_ranges;
use crate::tui::theme::Theme;
use crate::tui::tools_ui::{DiffLine, DiffType, ToolModal};
use anyhow::Result;
use blazer_common::llm::{
    create_provider, fetch_openai_compat_models, resolve_direct_provider, server_relay_base_url,
    server_relay_provider_config, valid_efforts_for_provider, ChatInput,
    ChatMessage as LlmChatMessage, ProviderConfig, ProviderKind, StreamEvent,
};
use blazer_common::ClientSurface;
use blazer_common::{
    auth_lookup_namespaces, remove_provider_credential, resolve_provider_api_key,
    store_provider_api_key,
};
use blazer_common::{
    build_memory_prompt_with_roots, build_system_prompt_with_workspace, ChatMessage, ClientMessage,
    MemoryRoot, MemoryScope, MessageRole, PromptExecutionMode, PromptProfile, PromptWorkload,
    Session, ToolExecution, ToolExecutionResult, ToolMetadata, ToolPermissions, ToolStatus,
    ToolType,
};
use blazer_common::{expand_env_placeholders, load_dotenv_for_path};
use blazer_core::lsp::hook::LspDiagnosticsHook;
use blazer_core::{
    build_away_summary, estimate_conversation_tokens, load_entries_from_path, now_ts,
    parse_compaction_output, session_file_path, AgentBuilder, AgentMessage, CommandPriority,
    CommandQueue, HostMessage, McpToolEntry, PermissionMode, QueuedCommand, SessionEntry,
    SessionIndexEntry, SessionStore, WorkspaceChangeHook, AWAY_SUMMARY_PREFIX, COMPACTION_PROMPT,
    DEFAULT_AUTO_COMPACT_THRESHOLD_PCT,
};
use clipboard::{clipboard_has_image, try_copy_to_clipboard, try_paste_from_clipboard};
use config_paths::{find_client_config_path, find_server_config_path};
use crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers, MouseEventKind};
use futures::{SinkExt, StreamExt};
use image_utils::is_image_path;
use ratatui::{backend::Backend, layout::Rect, Terminal};
use regex::RegexBuilder;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use text_utils::{
    agent_message_kind, delete_range, next_char_boundary, next_word_boundary, prev_char_boundary,
    previous_word_boundary,
};
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_util::sync::CancellationToken;

fn tool_verb(tool_name: &str) -> &'static str {
    match tool_name {
        "edit_file" | "write_file" => "editing",
        "read_file" => "reading",
        "bash" => "running",
        "grep" | "glob" | "list_dir" => "searching",
        "web_fetch" | "web_search" => "fetching",
        "git" => "git",
        "sub_agent" | "swarm_spawn" => "spawning",
        "swarm_message" => "messaging",
        _ => "calling",
    }
}

/// Load ~/.blazer/mcp.json, connect all servers, return (manager, tool entries, summary text).
/// Returns None if no config found or all servers fail to connect.
async fn init_mcp() -> Option<(
    Arc<blazer_mcp::McpConnectionManager>,
    Vec<McpToolEntry>,
    String,
)> {
    let config = match blazer_mcp::McpConfig::load_default() {
        Ok(c) => c,
        Err(_) => return None,
    };
    if config.mcp_servers.is_empty() {
        return None;
    }
    let manager = Arc::new(blazer_mcp::McpConnectionManager::new(config.mcp_servers));
    // Non-fatal — partial success is fine
    let _ = manager.connect_all().await;

    // Collect tool entries from all connected clients
    let mut entries: Vec<McpToolEntry> = Vec::new();
    for server_name in manager.server_names() {
        if let Some(client) = manager.client(&server_name) {
            for tool in &client.tools {
                entries.push(McpToolEntry {
                    server_name: server_name.clone(),
                    tool_name: tool.name.clone(),
                    description: tool
                        .description
                        .clone()
                        .unwrap_or_else(|| tool.name.clone()),
                });
            }
        }
    }

    if entries.is_empty() {
        return None;
    }

    // Build compact summary block for system prompt
    let mut summary = "## MCP Servers\n".to_string();
    let mut by_server: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for e in &entries {
        by_server
            .entry(&e.server_name)
            .or_default()
            .push(&e.tool_name);
    }
    for (server, tools) in &by_server {
        summary.push_str(&format!("- {}: {}\n", server, tools.join(", ")));
    }
    summary.push_str("Use mcp_call(server_name, tool_name, arguments?) to invoke these tools.");

    Some((manager, entries, summary))
}

// =============================================================================
// Session metadata — stored in ~/.config/blazer/blazer/sessions/{uuid}.json
// Only metadata, never message content. Messages come from the JSONL.
// =============================================================================

/// Slim metadata file stored in ~/.config/blazer/blazer/sessions/{uuid}.json.
/// The JSONL at ~/.blazer/workspaces/.../sessions/{uuid}/conversation.jsonl
/// is the authoritative source of messages.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, Default)]
struct SessionMetadata {
    session_id: String,
    title: String,
    #[serde(default)]
    preview: Option<String>,
    #[serde(default)]
    last_opened: Option<chrono::DateTime<chrono::Utc>>,
    #[serde(default)]
    message_count: usize,
    /// Pre-computed away summary text; injected on resume if the session was
    /// idle for more than 10 minutes when it was last saved.
    #[serde(default)]
    away_summary: Option<String>,
    workspace: String,
}

/// The only thing stored in current_session.json — just the active session ID.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct CurrentSessionRef {
    session_id: String,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum SubAgentView {
    Coordinator,
    SubAgents,
    SubAgentFull(String), // session_id of the focused sub-agent
}

/// Application state
pub struct App {
    // Connection state
    status: AppStatus,

    // Theme
    theme: Theme,

    // Animation state
    frame_count: u64,
    /// Wall-clock-driven input cursor blink phase. Toggled by the run loop on a
    /// fixed cadence so the blink is independent of the (event-driven) redraw rate.
    cursor_blink_on: bool,
    /// Whether the terminal window/pane currently has OS focus.
    /// Set via crossterm FocusGained/FocusLost events.
    terminal_focused: bool,
    startup_complete: bool,
    startup_frame: usize,

    /// Tilde-abbreviated project root where the TUI was launched, shown in the
    /// top bar so the user can tell which repo this agent is operating on.
    /// Computed once at startup; subagent-specific paths are future work.
    project_label: String,

    // Clickable regions for mouse interaction
    clickable_regions: Vec<ClickableRegion>,

    // Chat area bounds
    chat_area: Option<Rect>,
    selectable_chat_area: Option<Rect>,

    // Scroll area info for click handling
    scroll_area: Option<ScrollArea>,

    // Modal state
    modal: Option<AppModal>,
    modal_scroll: usize,
    modal_rendered_area: Option<Rect>,

    // Permissions
    permissions: Option<ToolPermissions>,

    // Command menu (open with /, selected index)
    command_menu_selected: Option<usize>,

    // @ mentions popup
    mention_popup_selected: Option<usize>,
    file_index: Vec<String>,

    // WebSocket command sender for server mode (used to forward approvals/rejections)
    server_ws_tx: Option<tokio::sync::mpsc::UnboundedSender<WsMessage>>,

    // Exit confirmation: set on first Ctrl+C, exit on second within 2 s
    exit_prompt_until: Option<Instant>,

    // Shared command queue for deferred user messages and slash commands.
    command_queue: CommandQueue,

    // Last usage reported by the backend/model for the completed response.
    last_response_tokens_used: usize,
    // Real token counts from the last LLM call (from API usage field).
    last_input_tokens: u64,
    last_output_tokens: u64,

    // Cached backend state while running in server mode
    server_backend_state: Option<ServerBackendStateView>,

    // Cached sync folder listing (fetched on server-mode startup)
    sync_folders: Vec<blazer_common::session_sync::SyncFolder>,

    // Shared-memory index entries fetched from the server's /api/memory
    memory_entries: Vec<blazer_common::RemoteMemoryEntry>,

    // Approval panel navigation (0=Allow once, 1=Allow session, 2=Deny)
    approval_selected: usize,

    // "Explain why not" input box when option 3 is chosen
    deny_input: Option<String>,
    deny_input_cursor: usize,

    // Approval option clicked via mouse; processed async in main loop
    pending_approval_click: Option<usize>,
    pending_modal_click: Option<ClickAction>,

    // Mouse text selection / copy
    selection_anchor: Option<(u16, u16)>,
    selection_focus: Option<(u16, u16)>,
    selection_text: String,
    pending_selection_copy: bool,
    mouse_dragged: bool,
    input_selection_anchor: Option<usize>,
    mode_menu_selected: Option<usize>,
    // Last known available width of the input text area (set each render frame)
    last_input_available_width: usize,

    // Tool executor for client-side tool execution in server mode
    tool_executor: Arc<blazer_core::ToolExecutor>,

    // Undo/redo stacks for the input field: (text, cursor)
    undo_stack: Vec<(String, usize)>,
    redo_stack: Vec<(String, usize)>,

    // --- Parallel session management ---
    pub(crate) sessions: std::collections::HashMap<String, session_state::TuiSessionState>,
    pub(crate) active_session_id: Option<String>,
    /// Unified channel: every running agent forwards (session_id, AgentMessage) here.
    /// The event loop drains this each frame instead of polling a single agent_rx.
    pub(crate) session_events_tx:
        tokio::sync::mpsc::UnboundedSender<(String, blazer_core::protocol::AgentMessage)>,
    pub(crate) session_events_rx:
        tokio::sync::mpsc::UnboundedReceiver<(String, blazer_core::protocol::AgentMessage)>,
    pub(crate) session_metadata_inflight: std::collections::HashSet<String>,

    /// Receives SuperShell lifecycle events for auto-wakeup (blocking detector, exit)
    supershell_event_rx: tokio::sync::broadcast::Receiver<blazer_core::tools::SuperShellEvent>,

    // --- Swarm mode ---
    /// true when the active session's coordinator is in swarm mode.
    pub(crate) swarm_mode: bool,
    /// session_id of the swarm coordinator (the agent whose permission_mode == Swarm).
    pub(crate) swarm_coordinator_id: Option<String>,

    // --- Sub-agent view state ---
    pub(crate) sub_agent_view: SubAgentView,
    pub(crate) sub_agent_focus: Option<String>, // session_id with keyboard focus in SubAgents grid
    pub(crate) image_preview_cache: Option<(
        String,
        Box<dyn ratatui_image::protocol::StatefulProtocol>,
        u32,
        u32,
    )>,

    // --- Render perf caches ---
    /// Cached result of `resolved_max_context_tokens()`. Invalidated when model/provider changes.
    cached_max_context_tokens: Option<usize>,
    /// Cached result of `context_usage_text()`. Invalidated when token counts change.
    cached_context_usage_text: Option<String>,
    /// Hash of (last_input_tokens, last_output_tokens, last_response_tokens_used) to detect changes.
    cached_context_usage_hash: u64,
    /// Cached session entries for context estimation. Invalidated when messages change.
    cached_session_entries: Option<Vec<blazer_core::SessionEntry>>,
    /// Number of messages when session_entries was last computed (for invalidation).
    cached_session_entries_msg_count: usize,
    /// Cached system prompt for metrics. Invalidated when mode/connection changes.
    cached_system_prompt_for_metrics: Option<String>,
    /// Connection mode string when system prompt was last computed (for invalidation).
    cached_system_prompt_connection_mode: Option<String>,
    /// Session mode when system prompt was last computed (for invalidation).
    cached_system_prompt_session_mode: Option<String>,
    pub(crate) backend_refresh_tx: Option<
        tokio::sync::mpsc::UnboundedSender<std::result::Result<ServerBackendStateView, String>>,
    >,
    pub(crate) refreshing_backend: bool,
}

/// Resolve the project root for the current working directory and render it as
/// a compact, tilde-abbreviated label for the top bar. Falls back to the raw
/// cwd when no project root is found, and to an empty string when the cwd is
/// unavailable (the top bar then simply omits the path).
fn compute_project_label() -> String {
    let root = effective_workspace_dir();
    let display = root.display().to_string();
    if let Some(home) = std::env::var_os("HOME") {
        let home = home.to_string_lossy();
        if !home.is_empty() {
            if let Some(rest) = display.strip_prefix(home.as_ref()) {
                return format!("~{}", rest);
            }
        }
    }
    display
}

fn effective_workspace_dir() -> PathBuf {
    let cwd = std::env::var_os("PWD")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute() && path.is_dir())
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("."));
    let detected = blazer_core::find_project_root(Some(&cwd)).unwrap_or_else(|| cwd.clone());

    // ~/.blazer/config.toml is a global client config, not a project marker. If
    // root detection climbed all the way to HOME from a child cwd (for example
    // ~/proyectos), keep the launch cwd as the TUI workspace.
    if let Some(home) = dirs::home_dir() {
        if detected == home && cwd != home && cwd.starts_with(&home) {
            return cwd;
        }
    }

    detected
}

impl Default for App {
    fn default() -> Self {
        let (session_events_tx, session_events_rx) = tokio::sync::mpsc::unbounded_channel();
        // Create the initial default session
        let initial_id = uuid::Uuid::new_v4().to_string();
        let mut sessions = std::collections::HashMap::new();
        sessions.insert(
            initial_id.clone(),
            session_state::TuiSessionState::new(initial_id.clone()),
        );
        Self {
            mode_menu_selected: None,
            status: AppStatus::Starting,
            theme: Theme::default(),
            frame_count: 0,
            cursor_blink_on: true,
            terminal_focused: true,
            startup_complete: false,
            startup_frame: 0,
            project_label: compute_project_label(),
            clickable_regions: vec![],
            chat_area: None,
            selectable_chat_area: None,
            scroll_area: None,
            modal: None,
            modal_scroll: 0,
            modal_rendered_area: None,
            permissions: None,
            command_menu_selected: None,
            mention_popup_selected: None,
            file_index: vec![],
            server_ws_tx: None,
            exit_prompt_until: None,
            command_queue: CommandQueue::new(),
            last_response_tokens_used: 0,
            last_input_tokens: 0,
            last_output_tokens: 0,
            server_backend_state: None,
            sync_folders: Vec::new(),
            memory_entries: Vec::new(),
            approval_selected: 0,
            deny_input: None,
            deny_input_cursor: 0,
            pending_approval_click: None,
            pending_modal_click: None,
            selection_anchor: None,
            selection_focus: None,
            selection_text: String::new(),
            pending_selection_copy: false,
            mouse_dragged: false,
            input_selection_anchor: None,
            last_input_available_width: 0,
            tool_executor: Arc::new(blazer_core::ToolExecutor::new(30)),
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            sessions,
            active_session_id: Some(initial_id),
            session_events_tx,
            session_events_rx,
            session_metadata_inflight: std::collections::HashSet::new(),
            supershell_event_rx: blazer_core::tools::global_shell_registry().subscribe(),
            swarm_mode: false,
            swarm_coordinator_id: None,
            sub_agent_view: SubAgentView::Coordinator,
            sub_agent_focus: None,
            image_preview_cache: None,
            cached_max_context_tokens: None,
            cached_context_usage_text: None,
            cached_context_usage_hash: 0,
            cached_session_entries: None,
            cached_session_entries_msg_count: 0,
            cached_system_prompt_for_metrics: None,
            cached_system_prompt_connection_mode: None,
            cached_system_prompt_session_mode: None,
            backend_refresh_tx: None,
            refreshing_backend: false,
        }
    }
}

impl App {
    pub fn new() -> Self {
        let mut app = Self::default();
        app.load_permissions();
        load_dotenv_for_path(None);
        if let Some(key) = std::env::var("EXA_API_KEY").ok() {
            app.tool_executor.set_exa_api_key(Some(key));
        }
        // Sessions are only loaded explicitly (--resume flag or session picker).
        // Silently auto-loading the last session causes the LLM to start fresh
        // while the token counter shows stale history — confusing and misleading.
        let mode = Self::normalize_mode_value("chat");
        if let Some(s) = app.active_session_mut() {
            s.mode = mode;
        }
        app
    }

    pub(super) fn current_workspace_dir() -> PathBuf {
        effective_workspace_dir()
    }

    pub(super) fn sessions_dir_for_workspace(workspace_dir: &Path) -> PathBuf {
        blazer_core::blazer_sessions_dir_for_project(workspace_dir)
    }

    pub(super) fn all_known_session_dirs() -> Vec<PathBuf> {
        let mut dirs = vec![Self::local_sessions_dir()];
        let workspaces = blazer_core::blazer_workspaces_dir();
        if let Ok(entries) = std::fs::read_dir(workspaces) {
            for entry in entries.flatten() {
                let sessions = entry.path().join("sessions");
                if sessions.is_dir() && !dirs.iter().any(|dir| dir == &sessions) {
                    dirs.push(sessions);
                }
            }
        }
        dirs
    }

    pub(crate) fn active_session(&self) -> Option<&session_state::TuiSessionState> {
        self.active_session_id
            .as_deref()
            .and_then(|id| self.sessions.get(id))
    }

    pub(crate) fn active_session_mut(&mut self) -> Option<&mut session_state::TuiSessionState> {
        self.active_session_id
            .as_deref()
            .and_then(|id| self.sessions.get_mut(id))
    }

    pub(crate) fn new_session(&mut self) {
        let id = uuid::Uuid::new_v4().to_string();
        let mut state = session_state::TuiSessionState::new(id.clone());
        state.mode = self
            .active_session()
            .map_or("chat".into(), |s| s.mode.clone());
        self.sessions.insert(id.clone(), state);
        self.active_session_id = Some(id);
        // Reset global token counters so the header reflects the fresh session
        // immediately instead of showing the previous session's token counts.
        self.last_input_tokens = 0;
        self.last_output_tokens = 0;
        self.last_response_tokens_used = 0;
        self.update_context_caches();
        self.status = AppStatus::Ready;
    }

    pub(crate) fn switch_to_session(&mut self, index: usize) {
        let ids: Vec<String> = {
            let mut v: Vec<String> = self.sessions.keys().cloned().collect();
            v.sort();
            v
        };
        if let Some(id) = ids.get(index) {
            self.active_session_id = Some(id.clone());
            let running = self.active_session().map_or(false, |s| s.is_agent_running);
            self.status = if running {
                AppStatus::Generating
            } else {
                AppStatus::Ready
            };
        }
    }

    /// Returns sub-agent session IDs sorted by spawn time (earliest first).
    pub(crate) fn sub_agents_ordered(&self) -> Vec<String> {
        // V1-a: only the current coordinator/parent's own sub-agents — don't bleed into others/new.
        let parent_id = self.sub_agent_parent_session_id();
        let mut pairs: Vec<(String, std::time::Instant)> = self
            .sessions
            .iter()
            .filter(|(_, s)| {
                s.is_subagent && s.parent_session_id.as_deref() == parent_id.as_deref()
            })
            .map(|(id, s)| {
                (
                    id.clone(),
                    s.spawned_at.unwrap_or(std::time::Instant::now()),
                )
            })
            .collect();
        pairs.sort_by_key(|(_, t)| *t);
        pairs.into_iter().map(|(id, _)| id).collect()
    }

    pub(crate) fn sub_agent_parent_session_id(&self) -> Option<String> {
        let active_id = self.active_session_id.as_deref()?;
        let active = self.sessions.get(active_id)?;
        if active.is_subagent {
            active.parent_session_id.clone()
        } else {
            Some(active_id.to_string())
        }
    }

    pub(crate) fn return_to_sub_agent_parent(&mut self) {
        let parent_id = self
            .active_session()
            .and_then(|s| s.parent_session_id.clone())
            .or_else(|| self.swarm_coordinator_id.clone());
        if let Some(parent_id) = parent_id {
            self.active_session_id = Some(parent_id);
        }
    }

    /// Returns only sub-agent session IDs that still need live bottom-strip space.
    pub(crate) fn active_sub_agents_ordered(&self) -> Vec<String> {
        self.sub_agents_ordered()
            .into_iter()
            .filter(|id| {
                self.sessions.get(id).map_or(false, |s| {
                    s.is_agent_running
                        || s.streaming_response.is_some()
                        || !s.pending_approvals.is_empty()
                        || s.pending_user_question.is_some()
                })
            })
            .collect()
    }

    /// Returns true if the Alt+W shortcut should be active (at least one sub-agent session).
    pub(crate) fn has_subagents(&self) -> bool {
        !self.sub_agents_ordered().is_empty()
    }
}

/// Returns a human-readable relative time string for an RFC3339 timestamp.
/// E.g. "hace 2h", "hace 3d", "hace 1s", "ahora mismo".

impl App {
    async fn handle_submit(&mut self) {
        // In swarm mode, input to a sub-agent panel goes via sub_agent_inject on the coordinator.
        if self.swarm_mode {
            let active_id = match &self.active_session_id {
                Some(id) => id.clone(),
                None => return,
            };
            if let Some(ref coordinator_id) = self.swarm_coordinator_id.clone() {
                if active_id != *coordinator_id {
                    let input = self
                        .active_session()
                        .map(|s| s.input.trim().to_string())
                        .unwrap_or_default();
                    if !input.is_empty() {
                        if let Some(s) = self.active_session_mut() {
                            s.input_history.push(input.clone());
                            s.input_history_index = None;
                            s.input_draft.clear();
                            s.input.clear();
                            s.input_cursor = 0;
                        }
                        if let Some(coord_state) = self.sessions.get(coordinator_id) {
                            if let Some(tx) = &coord_state.agent_host_tx {
                                let inject_msg = format!(
                                    "[User wrote directly to sub-agent {}]: {}",
                                    &active_id[..active_id.len().min(8)],
                                    input
                                );
                                let _ = tx.send(HostMessage::UserInput {
                                    content: inject_msg,
                                    context: vec![],
                                });
                            }
                        }
                    }
                    return;
                }
            }
        }

        // Detect !reminder / !steer prefix and route accordingly
        let raw = self
            .active_session()
            .map(|s| s.input.trim().to_string())
            .unwrap_or_default();
        if !raw.is_empty() {
            let lower = raw.to_lowercase();
            if lower.starts_with("!reminder ")
                || lower.starts_with("!reminder\n")
                || lower == "!reminder"
            {
                let clean = strip_type_prefix(&raw);
                let is_busy = matches!(
                    self.status,
                    AppStatus::Generating | AppStatus::WaitingApproval
                );
                if is_busy {
                    if let Some(s) = self.active_session() {
                        if let Some(tx) = &s.agent_host_tx {
                            let _ = tx.send(HostMessage::Reminder { text: clean });
                        }
                    }
                    if let Some(s) = self.active_session_mut() {
                        s.input.clear();
                        s.input_cursor = 0;
                    }
                    return;
                } else {
                    // Agent is idle: strip prefix and fall through to normal submit
                    if let Some(s) = self.active_session_mut() {
                        s.input = clean;
                        s.input_cursor = s.input.len();
                    }
                }
            }
            if lower.starts_with("!steer ") || lower.starts_with("!steer\n") || lower == "!steer" {
                let clean = strip_type_prefix(&raw);
                let steer_msg = format!(
                    "[User has steered the task. This is a direction change, not an error.\n\
                     Stop the current approach. New instruction follows.]\n{}",
                    clean
                );
                if let Some(s) = self.active_session_mut() {
                    s.input = steer_msg;
                    s.input_cursor = s.input.len();
                }
                // Fall through to normal submit — the wrapped text is the message
            }
        }

        // Stage 1: extract input data from session
        let (user_input, pending_images) = {
            let s = match self.active_session_mut() {
                Some(s) => s,
                None => return,
            };
            if s.input.trim().is_empty() {
                return;
            }
            let user_input = s.input.trim().to_string();
            s.input_history.push(user_input.clone());
            s.input_history_index = None;
            s.input_draft.clear();
            s.input.clear();
            s.input_cursor = 0;
            let pending_images = std::mem::take(&mut s.pending_images);
            (user_input, pending_images)
        };

        let first_token = user_input.split_whitespace().next().unwrap_or_default();
        if resolve_command_token(first_token).is_some() {
            self.execute_or_queue_command(user_input);
            return;
        }

        // If the model is busy, queue the message and return
        if matches!(
            self.status,
            AppStatus::Generating | AppStatus::WaitingApproval | AppStatus::WaitingUserInput
        ) {
            self.command_queue.push(
                QueuedCommand::UserMessage(user_input),
                CommandPriority::Normal,
            );
            return;
        }

        // Finalize any orphaned streaming response before starting a new turn
        {
            let has_stream = self
                .active_session()
                .map_or(false, |s| s.streaming_response.is_some());
            if has_stream {
                self.finalize_streaming_message();
            }
        }

        let connection_mode = Self::resolved_connection_mode();

        if connection_mode == "offline" {
            self.status = AppStatus::Error("Modo offline activo".to_string());
            return;
        }

        if let Some((level, current_tokens, max_tokens)) = self.should_auto_compact(&user_input) {
            match self
                .compact_current_session(true, Some(current_tokens), Some(max_tokens), Some(level))
                .await
            {
                Ok(_) => {}
                Err(error) => self.push_system_message(format!(
                    "No se pudo compactar automáticamente: {}",
                    error
                )),
            }
        }

        // Push user message, including any image attachments for display
        if let Some(s) = self.active_session_mut() {
            let mut msg = ChatMessage::new_user(user_input.clone());
            for img in &pending_images {
                let name = std::path::Path::new(&img.path)
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| img.path.clone());
                let size = std::fs::metadata(&img.path).map(|m| m.len()).ok();
                msg.attachments.push(blazer_common::ChatAttachment {
                    id: uuid::Uuid::new_v4().to_string(),
                    name,
                    mime_type: Some(img.mime_type.clone()),
                    kind: Some("image".to_string()),
                    relative_path: Some(img.path.clone()),
                    size_bytes: size,
                });
            }
            s.messages.push(msg);
        }

        let session_id = self.ensure_session().id.clone();

        self.status = AppStatus::Generating;
        if let Some(s) = self.active_session_mut() {
            s.streaming_response = Some(StreamingResponse {
                thinking: String::new(),
                content: String::new(),
                tool_results: vec![],
                partial_tool: None,
            });
        }

        // Create event channel shared by real agent or mock forwarder
        let (tx, mut rx) = tokio::sync::mpsc::channel::<AgentMessage>(256);
        self.server_ws_tx = None;
        let llm = match if connection_mode == "server" {
            self.llm_for_server_relay()
        } else {
            Self::llm_from_env()
        } {
            Ok(cfg) => cfg,
            Err(err) => {
                self.status = AppStatus::Error(format!("LLM no configurado: {}", err));
                if let Some(s) = self.active_session_mut() {
                    s.streaming_response = None;
                }
                return;
            }
        };

        let config = if connection_mode == "server" {
            match server_relay_provider_config(&llm.endpoint, llm.model.clone()) {
                // The relay endpoint (`/v1/chat/completions`) is behind the
                // accounts auth layer, so the relay provider must carry the
                // logged-in token (JWT/API key). `server_relay_provider_config`
                // is intentionally keyless transport; thread the token here or
                // every server-mode turn 401s.
                Ok(mut config) => {
                    config.api_key = llm.api_key.clone();
                    config
                }
                Err(err) => {
                    self.status = AppStatus::Error(format!("LLM no configurado: {}", err));
                    if let Some(s) = self.active_session_mut() {
                        s.streaming_response = None;
                    }
                    return;
                }
            }
        } else {
            ProviderConfig {
                provider: Self::resolved_provider_kind(),
                base_url: llm.endpoint,
                api_key: llm.api_key,
                model_name: Some(llm.model.clone()),
                reasoning_effort: llm.reasoning_effort,
                ..ProviderConfig::default()
            }
        };
        let native_vision_supported = config.vision_supported;
        let provider = create_provider(config);
        let workspace_dir = Self::current_workspace_dir();
        let mode_str = self
            .active_session()
            .map_or("chat".to_string(), |s| s.mode.clone());
        let permission_mode = match mode_str.as_str() {
            "auto" => PermissionMode::BypassPermissions,
            "plan" => PermissionMode::Plan,
            "edit" => PermissionMode::AcceptEdits,
            "ask" => PermissionMode::Ask,
            _ => PermissionMode::Default,
        };
        // Set up memory directories
        let global_memory_dir = dirs::home_dir()
            .map(|h| h.join(".blazer").join("memory"))
            .unwrap_or_else(|| std::path::PathBuf::from(".blazer/memory"));
        let _ = std::fs::create_dir_all(&global_memory_dir);
        let workspace_memory_dir = blazer_core::blazer_workspaces_dir()
            .join(blazer_core::workspace_id_from_path(&workspace_dir))
            .join("memory");
        let _ = std::fs::create_dir_all(&workspace_memory_dir);

        let base_system_prompt = build_system_prompt_with_workspace(
            &Self::current_prompt_profile(connection_mode.as_str()),
            Some(workspace_dir.as_path()),
        );

        // Build memory prompt from all memory roots
        let memory_prompt = build_memory_prompt_with_roots(
            Some(workspace_dir.as_path()),
            &[
                MemoryRoot::new(workspace_memory_dir.clone(), MemoryScope::Workspace),
                MemoryRoot::new(
                    global_memory_dir.join("platform").join("tui"),
                    MemoryScope::Platform,
                ),
                MemoryRoot::new(global_memory_dir.clone(), MemoryScope::Global),
            ],
            &self.memory_entries,
        );
        let system_prompt = if memory_prompt.is_empty() {
            base_system_prompt
        } else {
            format!("{}\n\n{}", base_system_prompt, memory_prompt)
        };

        let server_tool_base_url = (connection_mode == "server")
            .then(|| Self::resolved_server_url())
            .filter(|url| !url.trim().is_empty());

        let session_store_dir = Self::sessions_dir_for_workspace(&workspace_dir);
        let local_host_manifest = build_local_host_manifest(
            &workspace_dir,
            &global_memory_dir,
            &session_store_dir,
            &session_id,
            &pending_images,
            native_vision_supported,
        );
        let workspace_root = session_store_dir
            .parent()
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| session_store_dir.clone());
        let (host_tx, host_rx) = tokio::sync::mpsc::unbounded_channel::<HostMessage>();
        // Initialize MCP (non-blocking failures are ignored)
        let mcp_init = init_mcp().await;
        let user_hooks =
            blazer_core::UserConfigurableHook::new(session_id.clone(), Some(workspace_dir.clone()));
        let lsp_hook_dir = workspace_dir.clone();
        // Give the agent the model's REAL context window so its mid-loop compaction
        // (CompactionConfig at 90%) fires near the actual limit — not at 70% of the
        // tiny 8192 default, which made it compact (and error) at ~12k tokens.
        let agent_context_window = self.resolved_max_context_tokens();
        let exa_api_key = {
            let namespace = Self::current_client_connection()
                .ok()
                .and_then(|connection| connection.auth_namespace)
                .unwrap_or_else(|| "tui".to_string());
            let namespaces = blazer_common::auth_lookup_namespaces(Some(namespace.as_str()));
            blazer_common::resolve_provider_api_key(&namespaces, blazer_common::EXA_PROVIDER_ID)
                .or_else(|| std::env::var("EXA_API_KEY").ok())
                .filter(|v| !v.trim().is_empty())
        };
        let mut builder = AgentBuilder::new()
            .main_provider(provider)
            .context_window_tokens(agent_context_window)
            .system_prompt(system_prompt)
            .host_capabilities_manifest(local_host_manifest)
            .session_id(session_id.clone())
            .exa_api_key(exa_api_key)
            .model_name(llm.model.clone())
            .native_vision_supported(native_vision_supported)
            .session_store_dir(session_store_dir.clone())
            .workspace_root(workspace_root)
            .workspace_dir(workspace_dir.clone())
            .host_message_receiver(host_rx)
            .with_auto_approve_read_only(self.is_chat_mode())
            .permission_mode(permission_mode)
            .user_generation({
                let config_path = if connection_mode == "server" {
                    find_server_config_path()
                } else {
                    find_client_config_path()
                        .or_else(|| dirs::home_dir().map(|h| h.join(".blazer").join("config.toml")))
                };
                config_path
                    .as_deref()
                    .map(|p| App::generation_config_from_toml(p))
                    .unwrap_or_default()
            })
            .server_tool_base_url(server_tool_base_url.clone())
            .with_hook(Arc::new(WorkspaceChangeHook::new(
                session_store_dir,
                session_id.clone(),
            )))
            .with_hook(LspDiagnosticsHook::new(lsp_hook_dir, 3, 3000))
            .with_hook(Arc::new(user_hooks));
        if let Some(url) = server_tool_base_url {
            builder = builder.tool_runtime_hint(format!(
                "Current local TUI workspace/project root: {}. Treat this as the default directory for file, bash, git, memory, and sub-agent work unless the user explicitly gives another path. When connected in server mode, web_search and web_fetch execute on the remote blazer-server runtime at {}. Other tools continue using the local runtime unless a tool description says otherwise.",
                workspace_dir.display(),
                url
            ));
        } else {
            builder = builder.tool_runtime_hint(format!(
                "Current local TUI workspace/project root: {}. Treat this as the default directory for file, bash, git, memory, and sub-agent work unless the user explicitly gives another path.",
                workspace_dir.display()
            ));
        }
        let builder_mode = self
            .active_session()
            .map_or("chat".to_string(), |s| s.mode.clone());
        builder = match builder_mode.as_str() {
            "auto" => builder.use_builtin_agent("build"),
            "plan" => builder.use_builtin_agent("plan"),
            "edit" => builder.permission_mode(PermissionMode::AcceptEdits),
            "ask" => builder.permission_mode(PermissionMode::Ask),
            "chat" | "question" => builder.permission_mode(PermissionMode::Default),
            _ => builder,
        };
        if let Some((mcp_manager, mcp_entries, mcp_summary)) = mcp_init {
            builder = builder
                .mcp_executor(mcp_manager)
                .mcp_tools(mcp_entries)
                .mcp_summary_hint(mcp_summary);
        }
        builder = builder.swarm_events_tx(self.session_events_tx.clone());
        match builder.build(tx) {
            Ok(mut agent) => {
                // Gate that lets us silence this generation's trailing events the
                // instant it is cancelled (see agent_run_active doc on the session).
                let run_active = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
                // Store host_tx in the session state
                if let Some(s) = self.active_session_mut() {
                    s.agent_host_tx = Some(host_tx);
                    s.agent_run_active = Some(run_active.clone());
                    s.is_agent_running = true;
                }
                let input = user_input.clone();
                let images = pending_images.clone();
                tokio::spawn(async move {
                    let _ = agent.run_with_images(input, images).await;
                });
                // Spawn forwarder: agent_rx -> session_events_tx tagged with session_id
                let events_tx = self.session_events_tx.clone();
                let sid = self.active_session_id.clone().unwrap_or_default();
                tokio::spawn(async move {
                    while let Some(msg) = rx.recv().await {
                        // Stop forwarding once this generation has been cancelled, so
                        // trailing events can't resurrect status or pending approvals.
                        if !run_active.load(std::sync::atomic::Ordering::Relaxed) {
                            break;
                        }
                        if events_tx.send((sid.clone(), msg)).is_err() {
                            break;
                        }
                    }
                });
            }
            Err(e) => {
                self.status = AppStatus::Error(e.to_string());
                if let Some(s) = self.active_session_mut() {
                    s.streaming_response = None;
                }
                return;
            }
        }

        // agent_rx no longer exists on App; events come through session_events_rx
        self.scroll_to_bottom();
    }

    /// Process a single AgentMessage and update TUI state accordingly.
    fn handle_session_agent_message(&mut self, session_id: &str, msg: AgentMessage) {
        // Route to the correct session; if it doesn't exist, silently drop
        if !self.sessions.contains_key(session_id) {
            tracing::warn!(session_id = %session_id, "received agent event for unknown session, dropping");
            return;
        }
        let is_active = self.active_session_id.as_deref() == Some(session_id);
        tracing::debug!(session_id = %session_id, is_active, msg_type = agent_message_kind(&msg), "agent event received");

        match msg {
            AgentMessage::ThinkingChunk(content) => {
                // Check if we need to roll the stream (inspect the target session, not active)
                let should_roll = self
                    .sessions
                    .get(session_id)
                    .and_then(|s| s.streaming_response.as_ref())
                    .is_some_and(|stream| {
                        !stream.tool_results.is_empty()
                            && stream.thinking.trim().is_empty()
                            && stream.content.trim().is_empty()
                    });
                if should_roll {
                    if is_active {
                        self.finalize_streaming_message();
                    } else {
                        // Finalize streaming for this background session directly
                        let stream = self
                            .sessions
                            .get_mut(session_id)
                            .and_then(|s| s.streaming_response.take());
                        if let Some(stream) = stream {
                            if let Some(s) = self.sessions.get_mut(session_id) {
                                let id = uuid::Uuid::new_v4().to_string();
                                s.collapsed_thinking.insert(id.clone());
                                for tool in &stream.tool_results {
                                    if !matches!(tool.status, ToolStatus::AwaitingApproval) {
                                        s.collapsed_tools.insert(tool.id.clone());
                                    }
                                }
                                s.messages.push(ChatMessage {
                                    id,
                                    role: MessageRole::Assistant,
                                    content: stream.content,
                                    thinking: if stream.thinking.is_empty() {
                                        None
                                    } else {
                                        Some(stream.thinking)
                                    },
                                    tools: stream.tool_results,
                                    attachments: vec![],
                                    timestamp: chrono::Local::now().into(),
                                });
                                s.active_tool_catalog.clear();
                                s.tool_start_times.clear();
                            }
                        }
                    }
                }
                if let Some(s) = self.sessions.get_mut(session_id) {
                    if s.streaming_response.is_none() {
                        s.streaming_response = Some(StreamingResponse {
                            thinking: String::new(),
                            content: String::new(),
                            tool_results: vec![],
                            partial_tool: None,
                        });
                    }
                    if let Some(ref mut stream) = s.streaming_response {
                        stream.thinking.push_str(&content);
                    }
                }
            }
            AgentMessage::ResponseChunk(content) => {
                let should_roll = self
                    .sessions
                    .get(session_id)
                    .and_then(|s| s.streaming_response.as_ref())
                    .is_some_and(|stream| {
                        !stream.tool_results.is_empty()
                            && stream.thinking.trim().is_empty()
                            && stream.content.trim().is_empty()
                    });
                if should_roll {
                    if is_active {
                        self.finalize_streaming_message();
                    } else {
                        let stream = self
                            .sessions
                            .get_mut(session_id)
                            .and_then(|s| s.streaming_response.take());
                        if let Some(stream) = stream {
                            if let Some(s) = self.sessions.get_mut(session_id) {
                                let id = uuid::Uuid::new_v4().to_string();
                                s.collapsed_thinking.insert(id.clone());
                                for tool in &stream.tool_results {
                                    if !matches!(tool.status, ToolStatus::AwaitingApproval) {
                                        s.collapsed_tools.insert(tool.id.clone());
                                    }
                                }
                                s.messages.push(ChatMessage {
                                    id,
                                    role: MessageRole::Assistant,
                                    content: stream.content,
                                    thinking: if stream.thinking.is_empty() {
                                        None
                                    } else {
                                        Some(stream.thinking)
                                    },
                                    tools: stream.tool_results,
                                    attachments: vec![],
                                    timestamp: chrono::Local::now().into(),
                                });
                                s.active_tool_catalog.clear();
                                s.tool_start_times.clear();
                            }
                        }
                    }
                }
                if let Some(s) = self.sessions.get_mut(session_id) {
                    if s.streaming_response.is_none() {
                        s.streaming_response = Some(StreamingResponse {
                            thinking: String::new(),
                            content: String::new(),
                            tool_results: vec![],
                            partial_tool: None,
                        });
                    }
                    if let Some(ref mut stream) = s.streaming_response {
                        stream.content.push_str(&content);
                    }
                }
            }
            AgentMessage::ToolRequest {
                tool_id,
                tool_name,
                args,
                requires_approval,
                risk_warning,
            } => {
                // Update sub-agent activity display
                if let Some(s) = self.sessions.get_mut(session_id) {
                    if s.is_subagent {
                        let verb = tool_verb(&tool_name);
                        let hint = args
                            .get("description")
                            .and_then(|v| v.as_str())
                            .or_else(|| args.get("path").and_then(|v| v.as_str()))
                            .or_else(|| args.get("command").and_then(|v| v.as_str()))
                            .unwrap_or("")
                            .lines()
                            .next()
                            .unwrap_or("")
                            .chars()
                            .take(50)
                            .collect::<String>();
                        s.current_tool_activity = Some(if hint.is_empty() {
                            verb.to_string()
                        } else {
                            format!("{} {}", verb, hint)
                        });
                    }
                }

                let (mode, session_approved_contains) = {
                    let s = match self.sessions.get(session_id) {
                        Some(s) => s,
                        None => return,
                    };
                    (
                        Self::normalize_mode_value(&s.mode),
                        s.session_approved.contains(&tool_name),
                    )
                };
                tracing::debug!(
                    tool = %tool_name,
                    id = %tool_id,
                    requires_approval,
                    mode = %mode,
                    "ToolRequest received"
                );
                let tt = ToolType::from_name(&tool_name).unwrap_or(ToolType::Bash);
                // is_chat_mode is based on the target session's mode, not the active one
                let is_chat_mode = matches!(mode.as_str(), "chat" | "question");
                let needs_approval = match mode.as_str() {
                    // Risk-graded approval for bash: defer to the agent-provided
                    // requires_approval (now risk-aware via classify_bash_command).
                    _ if matches!(tt, ToolType::Bash) => requires_approval,
                    // Ask mode means every normal tool asks every time. ask_user itself
                    // must remain executable or the model cannot ask the user anything.
                    "ask" => !matches!(tt, ToolType::AskUser),
                    "auto" => false,
                    "edit" => {
                        if session_approved_contains {
                            false
                        } else {
                            !matches!(
                                tt,
                                ToolType::ReadFile
                                    | ToolType::ListDir
                                    | ToolType::Grep
                                    | ToolType::Glob
                                    | ToolType::Search
                                    | ToolType::Lsp
                                    | ToolType::ToolSearch
                                    | ToolType::HostCapabilities
                                    | ToolType::ArtifactList
                                    | ToolType::ArtifactRead
                                    | ToolType::TodoRead
                                    | ToolType::WriteFile
                                    | ToolType::EditFile
                                    | ToolType::MoveFile
                                    | ToolType::CopyFile
                            )
                        }
                    }
                    "plan" => !matches!(
                        tt,
                        ToolType::ReadFile
                            | ToolType::ListDir
                            | ToolType::Grep
                            | ToolType::Glob
                            | ToolType::Search
                            | ToolType::Lsp
                            | ToolType::ToolSearch
                            | ToolType::HostCapabilities
                            | ToolType::ArtifactList
                            | ToolType::ArtifactRead
                            | ToolType::TodoRead
                            | ToolType::AskUser
                    ),
                    _ if session_approved_contains => false,
                    _ if is_chat_mode => {
                        if tt.is_read_only() {
                            false
                        } else if let Some(perms) = &self.permissions {
                            perms.should_approve(&tt, &args)
                        } else {
                            requires_approval
                        }
                    }
                    _ => requires_approval,
                };

                // Roll stream before tool if needed (for the target session)
                let should_roll = self
                    .sessions
                    .get(session_id)
                    .and_then(|s| s.streaming_response.as_ref())
                    .is_some_and(|stream| {
                        !stream.thinking.trim().is_empty() || !stream.content.trim().is_empty()
                    });
                if should_roll {
                    if is_active {
                        self.finalize_streaming_message();
                        self.begin_streaming_segment();
                    } else {
                        let stream = self
                            .sessions
                            .get_mut(session_id)
                            .and_then(|s| s.streaming_response.take());
                        if let Some(stream) = stream {
                            if let Some(s) = self.sessions.get_mut(session_id) {
                                let id = uuid::Uuid::new_v4().to_string();
                                s.collapsed_thinking.insert(id.clone());
                                for tool in &stream.tool_results {
                                    if !matches!(tool.status, ToolStatus::AwaitingApproval) {
                                        s.collapsed_tools.insert(tool.id.clone());
                                    }
                                }
                                s.messages.push(ChatMessage {
                                    id,
                                    role: MessageRole::Assistant,
                                    content: stream.content,
                                    thinking: if stream.thinking.is_empty() {
                                        None
                                    } else {
                                        Some(stream.thinking)
                                    },
                                    tools: stream.tool_results,
                                    attachments: vec![],
                                    timestamp: chrono::Local::now().into(),
                                });
                                s.active_tool_catalog.clear();
                                s.tool_start_times.clear();
                                // Begin a new streaming segment for the tool
                                s.streaming_response = Some(StreamingResponse {
                                    thinking: String::new(),
                                    content: String::new(),
                                    tool_results: vec![],
                                    partial_tool: None,
                                });
                            }
                        }
                    }
                }

                if let Some(s) = self.sessions.get_mut(session_id) {
                    s.active_tool_catalog.insert(
                        tool_id.clone(),
                        ToolStub {
                            tool_name: tool_name.clone(),
                            args: args.clone(),
                        },
                    );
                    s.tool_start_times.insert(tool_id.clone(), Instant::now());

                    if let Some(ref mut stream) = s.streaming_response {
                        let tool =
                            Self::ensure_tool_entry(stream, &tool_id, &tool_name, args.clone());
                        tool.status = if needs_approval {
                            ToolStatus::AwaitingApproval
                        } else {
                            ToolStatus::Running {
                                percent: 0,
                                elapsed_ms: 0,
                            }
                        };
                    }

                    tracing::debug!(
                        tool = %tool_name,
                        needs_approval,
                        is_chat_mode,
                        "ToolRequest needs_approval decision"
                    );
                    if needs_approval {
                        if is_active {
                            s.scroll_offset = usize::MAX;
                        }
                        if tool_name == "swarm_spawn" {
                            let agent_type = args
                                .get("agent_type")
                                .and_then(|v| v.as_str())
                                .unwrap_or("execute")
                                .to_string();
                            let objective = args
                                .get("objective")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string();
                            let workspace = args
                                .get("workspace")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string();
                            let description = args
                                .get("description")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string();
                            self.modal =
                                Some(AppModal::SwarmSpawnApproval(SwarmSpawnApprovalModal {
                                    tool_id: tool_id.clone(),
                                    agent_type,
                                    objective,
                                    workspace,
                                    description,
                                    session_id: session_id.to_string(),
                                }));
                            return;
                        }
                        s.pending_approvals.push(PendingApproval {
                            id: tool_id,
                            tool_name,
                            args,
                            risk_warning,
                        });
                    } else {
                        let tool_id2 = tool_id.clone();
                        let tool_name2 = tool_name.clone();
                        let args2 = args.clone();
                        drop(s);
                        self.auto_execute_or_approve_tool(
                            tool_id2,
                            tool_name2,
                            args2,
                            requires_approval,
                        );
                    }
                }
                if is_active {
                    self.status = if needs_approval {
                        AppStatus::WaitingApproval
                    } else {
                        AppStatus::Generating
                    };
                }
                self.approval_selected = 0;
                self.deny_input = None;
                self.deny_input_cursor = 0;
            }
            AgentMessage::ToolProgress {
                tool_id, percent, ..
            } => {
                if let Some(s) = self.sessions.get_mut(session_id) {
                    if let Some(ref mut stream) = s.streaming_response {
                        let fallback = s.active_tool_catalog.get(&tool_id).cloned();
                        let tool = Self::ensure_tool_entry_from_stub(stream, &tool_id, fallback);
                        let elapsed = match &tool.status {
                            ToolStatus::Running { elapsed_ms, .. } => *elapsed_ms,
                            _ => 0,
                        };
                        tool.status = ToolStatus::Running {
                            percent,
                            elapsed_ms: elapsed,
                        };
                    }
                }
            }
            AgentMessage::ToolCompleted { tool_id, result } => {
                // The agent emits a synthetic "auto-read-<id>" completion when it
                // grounds an edit_file/write_file by reading the target first.
                // It has no preceding ToolRequest, so it would render as a generic
                // unnamed "tool" dumping ~250 raw lines. It's internal context for
                // the model (fed via the tool-results block, not this UI event) —
                // suppress it from the timeline.
                if tool_id.starts_with("auto-read-") {
                    return;
                }
                if let Some(s) = self.sessions.get_mut(session_id) {
                    // V1-d: do NOT blank current_tool_activity on each tool completion —
                    // between tools the sub-agent card would flash to black. Keep the
                    // last activity until the next tool starts (cleared on agent completion).
                    if s.denied_tool_ids.contains(&tool_id) {
                        s.active_tool_catalog.remove(&tool_id);
                        s.tool_start_times.remove(&tool_id);
                        return;
                    }
                    let duration_ms = s
                        .tool_start_times
                        .remove(&tool_id)
                        .map(|t| {
                            let elapsed = t.elapsed();
                            let millis = elapsed.as_millis() as u64;
                            if millis == 0 && elapsed.as_nanos() > 0 {
                                1
                            } else {
                                millis
                            }
                        })
                        .unwrap_or(0);
                    let status = if result.success {
                        ToolStatus::Success { duration_ms }
                    } else {
                        ToolStatus::Error {
                            message: result.error.clone().unwrap_or_default(),
                        }
                    };
                    if let Some(ref mut stream) = s.streaming_response {
                        let fallback = s.active_tool_catalog.get(&tool_id).cloned();
                        let tool = Self::ensure_tool_entry_from_stub(stream, &tool_id, fallback);
                        tool.status = status;
                        tool.result = Some(ToolExecutionResult {
                            success: result.success,
                            output: result.output,
                            error: result.error,
                            metadata: ToolMetadata {
                                duration_ms,
                                bytes_read: None,
                                bytes_written: None,
                                files_affected: vec![],
                            },
                        });
                    }
                    s.active_tool_catalog.remove(&tool_id);
                }
            }
            AgentMessage::SubAgentResult {
                session_id: child_session_id,
                output,
                status,
                tool_name,
            } => {
                let success = status != "error";
                let tool_name = tool_name.unwrap_or_else(|| "sub_agent_result".to_string());
                let description = if tool_name == "swarm_member_result" {
                    "Swarm member result"
                } else {
                    "Async sub-agent result"
                };
                let tool_id = format!("{}-{}", tool_name.replace('_', "-"), child_session_id);
                if let Some(s) = self.sessions.get_mut(session_id) {
                    let tool = ToolExecution {
                        id: tool_id.clone(),
                        tool_name,
                        args: serde_json::json!({
                            "session_id": child_session_id,
                            "description": description,
                            "status": status,
                        }),
                        status: if success {
                            ToolStatus::Success { duration_ms: 0 }
                        } else {
                            ToolStatus::Error {
                                message: "sub-agent failed".to_string(),
                            }
                        },
                        result: Some(ToolExecutionResult {
                            success,
                            output,
                            error: if success {
                                None
                            } else {
                                Some("sub-agent failed".to_string())
                            },
                            metadata: ToolMetadata {
                                duration_ms: 0,
                                bytes_read: None,
                                bytes_written: None,
                                files_affected: vec![],
                            },
                        }),
                    };
                    s.collapsed_tools.insert(tool_id);
                    s.messages.push(ChatMessage {
                        id: uuid::Uuid::new_v4().to_string(),
                        role: MessageRole::Assistant,
                        content: String::new(),
                        thinking: None,
                        tools: vec![tool],
                        attachments: vec![],
                        timestamp: chrono::Local::now().into(),
                    });
                    s.scroll_offset = usize::MAX;
                }
            }
            AgentMessage::SwarmNotification {
                sender_id,
                target_session_id,
                description,
            } => {
                let tool_id = format!("swarm-message-{}-{}", sender_id, target_session_id);
                if let Some(s) = self.sessions.get_mut(session_id) {
                    let tool = ToolExecution {
                        id: tool_id.clone(),
                        tool_name: "swarm_message".to_string(),
                        args: serde_json::json!({
                            "sender_id": sender_id.clone(),
                            "target_session_id": target_session_id.clone(),
                            "description": description.clone(),
                        }),
                        status: ToolStatus::Success { duration_ms: 0 },
                        result: Some(ToolExecutionResult {
                            success: true,
                            output: description,
                            error: None,
                            metadata: ToolMetadata {
                                duration_ms: 0,
                                bytes_read: None,
                                bytes_written: None,
                                files_affected: vec![],
                            },
                        }),
                    };
                    s.collapsed_tools.insert(tool_id);
                    s.messages.push(ChatMessage {
                        id: uuid::Uuid::new_v4().to_string(),
                        role: MessageRole::Assistant,
                        content: String::new(),
                        thinking: None,
                        tools: vec![tool],
                        attachments: vec![],
                        timestamp: chrono::Local::now().into(),
                    });
                    s.scroll_offset = usize::MAX;
                }
            }
            AgentMessage::AskUserQuestion {
                question,
                options,
                allow_freeform,
            } => {
                if let Some(s) = self.sessions.get_mut(session_id) {
                    // Cap predefined options: up to 7 when freeform is present (8th slot),
                    // or up to 8 when there's no freeform entry.
                    let max_pred = if allow_freeform { 7 } else { 8 };
                    let options: Vec<String> = options.into_iter().take(max_pred).collect();
                    // freeform virtual index = options.len(); initial selection = 0 (first option,
                    // or the freeform slot itself when there are no predefined options).
                    let initial_selected = Some(0);
                    s.pending_user_question = Some(PendingUserQuestion {
                        question,
                        selected_option: initial_selected,
                        options,
                        allow_freeform,
                        freeform_input: String::new(),
                        freeform_cursor: 0,
                    });
                    s.input.clear();
                    s.input_cursor = 0;
                }
                self.clear_input_selection();
                self.command_menu_selected = None;
                self.mention_popup_selected = None;
                if is_active {
                    self.status = AppStatus::WaitingUserInput;
                }
            }
            AgentMessage::ResponseComplete {
                tokens_used,
                last_input_tokens,
                last_output_tokens,
                ..
            } => {
                self.last_response_tokens_used = tokens_used;
                if last_input_tokens > 0 {
                    self.last_input_tokens = last_input_tokens;
                    self.last_output_tokens = last_output_tokens;
                }
                if let Some(s) = self.sessions.get_mut(session_id) {
                    s.agent_host_tx = None;
                    s.pending_user_question = None;
                    s.is_agent_running = false;
                    s.current_tool_activity = None;
                    s.completed_at = Some(std::time::Instant::now());
                }
                // Auto-return to coordinator if all sub-agents are done
                let parent_id = self.sub_agent_parent_session_id();
                let all_done = self
                    .sessions
                    .values()
                    .filter(|s| {
                        s.is_subagent && s.parent_session_id.as_deref() == parent_id.as_deref()
                    })
                    .all(|s| !s.is_agent_running && s.streaming_response.is_none());
                if all_done && !matches!(self.sub_agent_view, SubAgentView::Coordinator) {
                    self.return_to_sub_agent_parent();
                    self.sub_agent_view = SubAgentView::Coordinator;
                }
                if is_active {
                    self.finalize_streaming_message();
                    self.status = AppStatus::Ready;
                } else {
                    // Finalize streaming for background session directly
                    let stream = self
                        .sessions
                        .get_mut(session_id)
                        .and_then(|s| s.streaming_response.take());
                    if let Some(mut stream) = stream {
                        if stream.content.trim().is_empty() && !stream.tool_results.is_empty() {
                            stream.content = Self::summarize_tool_activity(&stream.tool_results);
                        }
                        let has_visible_payload = !stream.content.trim().is_empty()
                            || stream.thinking.chars().any(|ch| !ch.is_whitespace())
                            || !stream.tool_results.is_empty();
                        if has_visible_payload {
                            if let Some(s) = self.sessions.get_mut(session_id) {
                                let id = uuid::Uuid::new_v4().to_string();
                                s.collapsed_thinking.insert(id.clone());
                                for tool in &stream.tool_results {
                                    if !matches!(tool.status, ToolStatus::AwaitingApproval) {
                                        s.collapsed_tools.insert(tool.id.clone());
                                    }
                                }
                                s.messages.push(ChatMessage {
                                    id,
                                    role: MessageRole::Assistant,
                                    content: stream.content,
                                    thinking: if stream.thinking.is_empty() {
                                        None
                                    } else {
                                        Some(stream.thinking)
                                    },
                                    tools: stream.tool_results,
                                    attachments: vec![],
                                    timestamp: chrono::Local::now().into(),
                                });
                                s.active_tool_catalog.clear();
                                s.tool_start_times.clear();
                            }
                        }
                    }
                }
            }
            AgentMessage::Error { message } => {
                if let Some(s) = self.sessions.get_mut(session_id) {
                    s.agent_host_tx = None;
                    s.pending_user_question = None;
                    s.is_agent_running = false;
                    s.current_tool_activity = None;
                    s.completed_at = Some(std::time::Instant::now());
                    if s.is_subagent {
                        s.agent_errored = true;
                    }
                }
                // Auto-return to coordinator if all sub-agents are done
                let parent_id = self.sub_agent_parent_session_id();
                let all_done = self
                    .sessions
                    .values()
                    .filter(|s| {
                        s.is_subagent && s.parent_session_id.as_deref() == parent_id.as_deref()
                    })
                    .all(|s| !s.is_agent_running && s.streaming_response.is_none());
                if all_done && !matches!(self.sub_agent_view, SubAgentView::Coordinator) {
                    self.return_to_sub_agent_parent();
                    self.sub_agent_view = SubAgentView::Coordinator;
                }
                if is_active {
                    self.finalize_streaming_message();
                    self.status = AppStatus::Error(message);
                } else {
                    // Discard any partial streaming state for the background session
                    if let Some(s) = self.sessions.get_mut(session_id) {
                        s.streaming_response = None;
                        s.active_tool_catalog.clear();
                        s.tool_start_times.clear();
                    }
                }
            }
            AgentMessage::SessionMetadataUpdated {
                session_id: meta_session_id,
                name,
                preview,
            } => {
                self.session_metadata_inflight.remove(&meta_session_id);
                if self.apply_session_metadata(&meta_session_id, Some(name), preview)
                    && self
                        .active_session()
                        .and_then(|s| s.session.as_ref())
                        .map_or(false, |sess| sess.id == meta_session_id)
                {
                    self.save_history();
                }
            }
            AgentMessage::SkillNotice { text } => {
                self.push_system_message(text);
            }
            // The TUI surfaces compaction through its own app_compaction path
            // (markers + idle levels); the core-loop's events are a no-op here.
            AgentMessage::Compacting => {}
            AgentMessage::Compacted { .. } => {}
            AgentMessage::SwarmModeActivated {
                coordinator_session_id,
            } => {
                self.swarm_mode = true;
                self.swarm_coordinator_id = Some(coordinator_session_id);
            }
            AgentMessage::SwarmMemberAdded {
                session_id: child_session_id,
                agent_type,
                objective,
            } => {
                if !self.sessions.contains_key(&child_session_id) {
                    let mut child_state =
                        session_state::TuiSessionState::new(child_session_id.clone());
                    child_state.mode = agent_type.clone();
                    child_state.is_subagent = true;
                    // V1-a: scope this sub-agent's card to the session that spawned it.
                    child_state.parent_session_id = Some(session_id.to_string());
                    child_state.sub_agent_name =
                        Some(crate::tui::subagent_names::pick_name().to_string());
                    child_state.spawned_at = Some(std::time::Instant::now());
                    child_state.agent_type_name = Some(agent_type.clone());
                    let now = chrono::Utc::now().to_rfc3339();
                    // char-safe truncate (byte slicing panics on multibyte objectives)
                    let obj_short: String = objective.chars().take(40).collect();
                    child_state.session = Some(SessionIndexEntry {
                        id: child_session_id.clone(),
                        title: Some(format!("[{}] {}", agent_type, obj_short)),
                        preview: None,
                        project_dir: None,
                        created_at: now.clone(),
                        last_updated: now,
                    });
                    self.sessions.insert(child_session_id.clone(), child_state);
                }
            }
            AgentMessage::SwarmModeDeactivated => {
                self.swarm_mode = false;
                self.swarm_coordinator_id = None;
            }
        }
    }

    /// Get the active model name across modes.
    fn active_model_name(&self) -> Option<String> {
        match Self::resolved_connection_mode().as_str() {
            "server" => {
                if let Some(state) = &self.server_backend_state {
                    state
                        .providers
                        .iter()
                        .find(|p| p.id == state.active_provider_id)
                        .and_then(|p| p.active_model.clone())
                        .or_else(|| state.active_model.clone())
                } else {
                    None
                }
            }
            _ => {
                let (_, config) = Self::load_client_toml_for_write().ok()?;
                let conn = config.connection?;
                conn.model_name
                    .or(conn.model)
                    .map(|m| m.trim().to_string())
                    .filter(|m| !m.is_empty())
            }
        }
    }

    /// Move the current streaming_response into messages list.
    fn handle_command(&mut self, cmd: &str) {
        let parts: Vec<&str> = cmd.split_whitespace().collect();
        let command = parts.first().copied().unwrap_or("");

        match command {
            "/clear" | "/c" => {
                if let Some(s) = self.active_session_mut() {
                    s.messages.clear();
                    s.streaming_response = None;
                }
                self.last_response_tokens_used = 0;
                self.push_system_message("Buffer visual limpiado. El agente conserva su contexto.");
            }
            "/new" | "/n" => {
                self.start_new_session(Some("Sesión nueva lista."));
            }
            "/compact" | "/cmp" => {
                self.command_queue.push(
                    QueuedCommand::SlashCommand(cmd.to_string()),
                    CommandPriority::High,
                );
            }
            "/mode" | "/m" => {
                let msg = match parts.get(1) {
                    Some(&"ask") | Some(&"plan") | Some(&"auto") | Some(&"edit")
                    | Some(&"question") | Some(&"chat") => {
                        let icons = [
                            ("chat", "💬 chat con autoaprobación según tool_permissions"),
                            ("ask", "✋ pide confirmación UI para cada tool"),
                            (
                                "edit",
                                "✍ lecturas y ediciones automáticas; bash/git con revisión UI",
                            ),
                            ("auto", "⚡ bypass permissions"),
                            ("plan", "📋 solo lectura y planificación"),
                        ];
                        let new_mode = if parts[1] == "question" {
                            "chat"
                        } else {
                            parts[1]
                        };
                        if let Some(s) = self.active_session_mut() {
                            s.mode = new_mode.to_string();
                        }
                        let desc = icons
                            .iter()
                            .find(|(n, _)| *n == new_mode)
                            .map(|(_, d)| *d)
                            .unwrap_or("");
                        format!("Modo activado: {}  —  {}", self.display_mode_name(), desc)
                    }
                    Some(other) => format!(
                        "Modo '{}' inválido. Opciones: chat | ask | edit | auto | plan",
                        other
                    ),
                    None => {
                        self.open_mode_picker();
                        String::new()
                    }
                };
                if !msg.trim().is_empty() {
                    if let Some(s) = self.active_session_mut() {
                        s.messages.push(ChatMessage {
                            id: uuid::Uuid::new_v4().to_string(),
                            role: MessageRole::System,
                            content: msg,
                            thinking: None,
                            tools: vec![],
                            attachments: vec![],
                            timestamp: chrono::Local::now().into(),
                        });
                    }
                }
            }
            "/model" | "/lm" => {
                let msg = match parts.get(1) {
                    Some(model) if !model.trim().is_empty() => {
                        self.set_model_for_current_connection(model.trim())
                    }
                    _ => self.open_model_picker(),
                };
                self.push_system_message(msg);
            }
            "/effort" | "/e" => {
                let msg = match parts.get(1).copied() {
                    Some(value) if !value.trim().is_empty() => {
                        self.set_reasoning_effort_for_current_connection(Some(value))
                    }
                    _ => self.open_effort_picker(),
                };
                self.push_system_message(msg);
            }
            "/provider" | "/p" => {
                let connection_mode = Self::resolved_connection_mode();
                let msg = match (connection_mode.as_str(), parts.get(1).copied()) {
                    ("server", None) => self.open_provider_picker(),
                    ("server", Some("models")) => {
                        let server_url = Self::resolved_server_url();
                        let active_provider_id = self
                            .server_backend_state
                            .as_ref()
                            .map(|state| state.active_provider_id.clone())
                            .or_else(|| {
                                self.refresh_server_backend_state()
                                    .ok()
                                    .map(|state| state.active_provider_id)
                            });
                        match active_provider_id
                            .ok_or_else(|| {
                                "No se pudo resolver el provider activo del server.".to_string()
                            })
                            .and_then(|provider_id| {
                                Self::refresh_server_backend_models(&server_url, &provider_id)
                                    .or_else(|_| Self::fetch_server_backend_state(&server_url))
                            }) {
                            Ok(state) => {
                                self.update_server_backend_cache(state.clone());
                                if let Some(provider) = state
                                    .providers
                                    .iter()
                                    .find(|provider| provider.id == state.active_provider_id)
                                {
                                    let preview = provider
                                        .models
                                        .iter()
                                        .take(30)
                                        .map(|model| format!("  - {}", model))
                                        .collect::<Vec<_>>()
                                        .join("\n");
                                    let suffix = if provider.models.len() > 30 {
                                        format!("\n  … y {} más", provider.models.len() - 30)
                                    } else {
                                        String::new()
                                    };
                                    format!(
                                        "Modelos anunciados por {}\nBase URL: {}\n{}{}\n\nUsa /model <id> para activar uno.",
                                        provider_kind_label(&provider.provider),
                                        provider.base_url,
                                        preview,
                                        suffix
                                    )
                                } else {
                                    "No se encontró el provider activo en la respuesta del server."
                                        .into()
                                }
                            }
                            Err(error) => {
                                format!("No se pudieron leer los modelos del server: {}", error)
                            }
                        }
                    }
                    ("server", Some("oracle")) => {
                        let server_url = Self::resolved_server_url();
                        let oracle_id = parts.get(2).copied();
                        // Current oracle info from cached state
                        let current = self
                            .server_backend_state
                            .as_ref()
                            .and_then(|s| s.configured_oracle_provider_id.clone());
                        let available = self
                            .server_backend_state
                            .as_ref()
                            .map(|s| {
                                s.providers
                                    .iter()
                                    .map(|p| format!("  • {} ({})", p.label, p.id))
                                    .collect::<Vec<_>>()
                                    .join("\n")
                            })
                            .unwrap_or_default();
                        match oracle_id {
                            None => {
                                // Status display
                                let status = match current {
                                    Some(ref id) => format!("Oracle provider: {}", id),
                                    None => {
                                        "Oracle provider: no configurado (deshabilitado)".into()
                                    }
                                };
                                if available.is_empty() {
                                    status
                                } else {
                                    format!(
                                        "{}\n\nProviders disponibles:\n{}\n\n/provider oracle <id>  — activar\n/provider oracle clear — deshabilitar",
                                        status, available
                                    )
                                }
                            }
                            Some("clear") | Some("none") | Some("disable") => {
                                match Self::update_server_backend_routes(&server_url, None) {
                                    Ok(updated) => {
                                        self.update_server_backend_cache(updated);
                                        "Oracle provider deshabilitado.".into()
                                    }
                                    Err(error) => {
                                        format!("No se pudo deshabilitar el oracle: {}", error)
                                    }
                                }
                            }
                            Some(id) if !id.trim().is_empty() => {
                                match Self::update_server_backend_routes(
                                    &server_url,
                                    Some(id.trim()),
                                ) {
                                    Ok(updated) => {
                                        self.update_server_backend_cache(updated.clone());
                                        let configured = updated
                                            .configured_oracle_provider_id
                                            .as_deref()
                                            .unwrap_or(id.trim());
                                        format!("Oracle provider configurado: {}", configured)
                                    }
                                    Err(error) => {
                                        format!("No se pudo configurar el oracle: {}", error)
                                    }
                                }
                            }
                            _ => {
                                "Usa /provider oracle <provider_id> o /provider oracle clear".into()
                            }
                        }
                    }
                    ("server", Some("api-key")) => {
                        let api_key = parts.iter().skip(2).copied().collect::<Vec<_>>().join(" ");
                        if api_key.trim().is_empty() {
                            "Usa /provider api-key <token|clear>".to_string()
                        } else {
                            let server_url = Self::resolved_server_url();
                            let provider_id = self
                                .server_backend_state
                                .as_ref()
                                .map(|state| state.active_provider_id.clone())
                                .or_else(|| {
                                    self.refresh_server_backend_state()
                                        .ok()
                                        .map(|state| state.active_provider_id)
                                });
                            match provider_id {
                                Some(provider_id) => {
                                    let key = if matches!(
                                        api_key.trim().to_lowercase().as_str(),
                                        "clear" | "none" | "remove"
                                    ) {
                                        ""
                                    } else {
                                        api_key.trim()
                                    };
                                    match Self::update_server_backend_api_key(
                                        &server_url,
                                        &provider_id,
                                        key,
                                    ) {
                                        Ok(()) => {
                                            if let Ok(updated) = self.refresh_server_backend_state()
                                            {
                                                self.update_server_backend_cache(updated);
                                            }
                                            if key.is_empty() {
                                                format!(
                                                    "API key eliminada del provider '{}'.",
                                                    provider_id
                                                )
                                            } else {
                                                format!(
                                                    "API key actualizada para el provider '{}'.",
                                                    provider_id
                                                )
                                            }
                                        }
                                        Err(error) => {
                                            format!("No se pudo actualizar la API key: {}", error)
                                        }
                                    }
                                }
                                None => "No se pudo resolver el provider activo del server.".into(),
                            }
                        }
                    }
                    ("server", Some("disconnect" | "remove")) => {
                        let server_url = Self::resolved_server_url();
                        let provider_id = parts
                            .get(2)
                            .map(|value| value.trim().to_string())
                            .filter(|value| !value.is_empty())
                            .or_else(|| {
                                self.server_backend_state
                                    .as_ref()
                                    .map(|state| state.active_provider_id.clone())
                            })
                            .or_else(|| {
                                self.refresh_server_backend_state()
                                    .ok()
                                    .map(|state| state.active_provider_id)
                            });
                        match provider_id {
                            Some(provider_id) => {
                                match Self::remove_server_provider(&server_url, &provider_id) {
                                    Ok(updated) => {
                                        self.update_server_backend_cache(updated);
                                        format!(
                                            "Provider '{}' desconectado del server.",
                                            provider_id
                                        )
                                    }
                                    Err(error) => {
                                        format!(
                                            "No se pudo desconectar '{}': {}",
                                            provider_id, error
                                        )
                                    }
                                }
                            }
                            None => "No se pudo resolver el provider a desconectar.".into(),
                        }
                    }
                    ("server", Some(provider_id)) if !provider_id.trim().is_empty() => {
                        let server_url = Self::resolved_server_url();
                        match Self::select_server_backend(&server_url, provider_id.trim(), None) {
                            Ok(updated) => {
                                self.update_server_backend_cache(updated.clone());
                                let _ = self.remember_server_backend_selection(
                                    &updated.active_provider_id,
                                    updated.active_model.as_deref(),
                                );
                                format!(
                                    "Provider activo en server: {}\nModelo: {}",
                                    Self::server_provider_display_name(&updated),
                                    updated.active_model.unwrap_or_else(|| "—".into())
                                )
                            }
                            Err(error) => {
                                format!("No se pudo cambiar el provider del server: {}", error)
                            }
                        }
                    }
                    (_, None) => self.open_provider_picker(),
                    (_, Some("models")) => match Self::active_provider_config() {
                        Ok(provider_config) => {
                            match tokio::task::block_in_place(|| {
                                tokio::runtime::Handle::current()
                                    .block_on(fetch_openai_compat_models(&provider_config))
                            }) {
                                Ok(models) => {
                                    let preview = models
                                        .iter()
                                        .take(20)
                                        .map(|model| format!("  - {}", model))
                                        .collect::<Vec<_>>()
                                        .join("\n");
                                    let suffix = if models.len() > 20 {
                                        format!("\n  … y {} más", models.len() - 20)
                                    } else {
                                        String::new()
                                    };
                                    format!(
                                        "Modelos disponibles en {}:\n{}{}\n\nUsa /model <id> para cambiar.",
                                        provider_config.base_url,
                                        preview,
                                        suffix
                                    )
                                }
                                Err(error) => {
                                    format!("No se pudieron consultar modelos: {}", error)
                                }
                            }
                        }
                        Err(error) => format!("Configura primero el provider: {}", error),
                    },
                    (_, Some("endpoint")) | (_, Some("base-url")) => {
                        let endpoint = parts.iter().skip(2).copied().collect::<Vec<_>>().join(" ");
                        if endpoint.trim().is_empty() {
                            "Usa /provider endpoint <url>".to_string()
                        } else {
                            match self.update_client_connection(|connection| {
                                connection.mode = Some("direct".into());
                                connection.base_url = Some(endpoint.trim().to_string());
                            }) {
                                Ok(path) => {
                                    format!(
                                        "Endpoint directo guardado en {}: {}",
                                        path,
                                        endpoint.trim()
                                    )
                                }
                                Err(error) => {
                                    format!("No se pudo guardar el endpoint: {}", error)
                                }
                            }
                        }
                    }
                    (_, Some("api-key")) => {
                        let api_key = parts.iter().skip(2).copied().collect::<Vec<_>>().join(" ");
                        if api_key.trim().is_empty() {
                            "Usa /provider api-key <token>".to_string()
                        } else {
                            match Self::current_client_connection() {
                                Err(error) => {
                                    format!("No se pudo leer la config actual: {}", error)
                                }
                                Ok(connection) => {
                                    if let Some(provider_id) = connection
                                        .provider
                                        .clone()
                                        .filter(|value| !value.trim().is_empty())
                                    {
                                        let auth_namespace = connection
                                            .auth_namespace
                                            .clone()
                                            .unwrap_or_else(|| "tui".into());
                                        let result = if matches!(
                                            api_key.trim().to_lowercase().as_str(),
                                            "clear" | "none" | "remove"
                                        ) {
                                            remove_provider_credential(
                                                &auth_namespace,
                                                &provider_id,
                                            )
                                        } else {
                                            store_provider_api_key(
                                                &auth_namespace,
                                                &provider_id,
                                                api_key.trim(),
                                            )
                                        };

                                        match result {
                                            Ok(auth_path) => {
                                                match self.update_client_connection(|connection| {
                                                    connection.mode = Some("direct".into());
                                                    connection.api_key = None;
                                                    connection.api_key_env = None;
                                                }) {
                                                    Ok(config_path) => {
                                                        if matches!(
                                                            api_key.trim().to_lowercase().as_str(),
                                                            "clear" | "none" | "remove"
                                                        ) {
                                                            format!(
                                                        "Credencial eliminada de {} para {}. Config actualizada en {}",
                                                        auth_path.display(),
                                                        provider_id,
                                                        config_path
                                                    )
                                                        } else {
                                                            format!(
                                                        "API key guardada en {} bajo {}:{} y activada desde {}",
                                                        auth_path.display(),
                                                        auth_namespace,
                                                        provider_id,
                                                        config_path
                                                    )
                                                        }
                                                    }
                                                    Err(error) => {
                                                        format!("La credencial se guardó en {}, pero no se pudo actualizar la config: {}", auth_path.display(), error)
                                                    }
                                                }
                                            }
                                            Err(error) => {
                                                format!("No se pudo guardar la API key: {}", error)
                                            }
                                        }
                                    } else {
                                        "Configura primero /provider <id> antes de guardar la API key."
                                            .to_string()
                                    }
                                }
                            }
                        }
                    }
                    (_, Some("api-key-env")) => match parts.get(2) {
                        Some(var_name) if !var_name.trim().is_empty() => {
                            match self.update_client_connection(|connection| {
                                connection.mode = Some("direct".into());
                                connection.api_key = None;
                                connection.api_key_env = Some(var_name.trim().to_string());
                            }) {
                                Ok(path) => format!(
                                    "API key via env var {} guardada en {}",
                                    var_name.trim(),
                                    path
                                ),
                                Err(error) => {
                                    format!("No se pudo guardar api_key_env: {}", error)
                                }
                            }
                        }
                        _ => "Usa /provider api-key-env <ENV_VAR>".to_string(),
                    },
                    (_, Some("remote")) => match (parts.get(2), parts.get(3)) {
                        (Some(provider), Some(api_key))
                            if !provider.trim().is_empty() && !api_key.trim().is_empty() =>
                        {
                            let provider_trimmed = provider.trim().to_string();
                            let catalog = std::env::current_dir().ok().and_then(|cwd| {
                                resolve_direct_provider(Some(&cwd), &provider_trimmed)
                            });
                            let auth_namespace = Self::current_client_connection()
                                .ok()
                                .and_then(|connection| connection.auth_namespace)
                                .unwrap_or_else(|| "tui".into());
                            match store_provider_api_key(&auth_namespace, &provider_trimmed, api_key.trim()) {
                                Ok(auth_path) => match self.update_client_connection(|connection| {
                                    connection.mode = Some("direct".into());
                                    connection.provider = Some(provider_trimmed.clone());
                                    connection.api_key = None;
                                    connection.api_key_env = None;
                                    if let Some(entry) = catalog {
                                        connection.base_url = Some(entry.base_url);
                                        if connection
                                            .model
                                            .as_deref()
                                            .map(str::trim)
                                            .filter(|value| !value.is_empty())
                                            .is_none()
                                        {
                                            connection.model = entry.default_model;
                                            connection.model_name = None;
                                        }
                                    }
                                }) {
                                    Ok(config_path) => format!(
                                        "Provider remoto {} guardado en {} y credencial almacenada en {} bajo {}:{}",
                                        provider.trim(),
                                        config_path,
                                        auth_path.display(),
                                        auth_namespace,
                                        provider_trimmed
                                    ),
                                    Err(error) => {
                                        format!("La credencial se guardó en {}, pero no se pudo actualizar la config: {}", auth_path.display(), error)
                                    }
                                },
                                Err(error) => {
                                    format!("No se pudo guardar provider remoto: {}", error)
                                }
                            }
                        }
                        _ => "Usa /provider remote <provider> <api-key>".to_string(),
                    },
                    (_, Some("local")) => match parts.get(2) {
                        Some(provider) if !provider.trim().is_empty() => {
                            let provider_trimmed = provider.trim().to_string();
                            let catalog = std::env::current_dir().ok().and_then(|cwd| {
                                resolve_direct_provider(Some(&cwd), &provider_trimmed)
                            });
                            match self.update_client_connection(|connection| {
                                connection.mode = Some("direct".into());
                                connection.provider = Some(provider_trimmed.clone());
                                connection.api_key = None;
                                if let Some(entry) = catalog {
                                    connection.base_url = Some(entry.base_url);
                                    if connection
                                        .model
                                        .as_deref()
                                        .map(str::trim)
                                        .filter(|value| !value.is_empty())
                                        .is_none()
                                    {
                                        connection.model = entry.default_model;
                                        connection.model_name = None;
                                    }
                                }
                            }) {
                                Ok(path) => format!(
                                    "Provider local {} guardado en {}",
                                    provider.trim(),
                                    path
                                ),
                                Err(error) => {
                                    format!("No se pudo guardar provider local: {}", error)
                                }
                            }
                        }
                        _ => "Usa /provider local <provider>".to_string(),
                    },
                    (_, Some(provider_name)) => {
                        let provider_trimmed = provider_name.trim().to_string();
                        let catalog = std::env::current_dir()
                            .ok()
                            .and_then(|cwd| resolve_direct_provider(Some(&cwd), &provider_trimmed));
                        match self.update_client_connection(|connection| {
                            connection.mode = Some("direct".into());
                            connection.provider = Some(provider_trimmed.clone());
                            if let Some(entry) = catalog {
                                connection.base_url = Some(entry.base_url);
                                if connection
                                    .api_key
                                    .as_deref()
                                    .map(str::trim)
                                    .filter(|value| !value.is_empty())
                                    .is_none()
                                    && connection
                                        .api_key_env
                                        .as_deref()
                                        .map(str::trim)
                                        .filter(|value| !value.is_empty())
                                        .is_none()
                                {
                                    connection.api_key_env = entry.api_key_env;
                                }
                                if connection
                                    .model
                                    .as_deref()
                                    .map(str::trim)
                                    .filter(|value| !value.is_empty())
                                    .is_none()
                                {
                                    connection.model = entry.default_model;
                                    connection.model_name = None;
                                }
                            }
                        }) {
                            Ok(path) => format!(
                                "Provider activo: {}  —  guardado en {}",
                                provider_name.trim(),
                                path
                            ),
                            Err(error) => format!("No se pudo guardar el provider: {}", error),
                        }
                    }
                };
                if let Some(s) = self.active_session_mut() {
                    s.messages.push(ChatMessage {
                        id: uuid::Uuid::new_v4().to_string(),
                        role: MessageRole::System,
                        content: msg,
                        thinking: None,
                        tools: vec![],
                        attachments: vec![],
                        timestamp: chrono::Local::now().into(),
                    });
                }
            }
            "/apiformat" | "/af" => {
                let msg = match parts.get(1).copied() {
                    Some(fmt) if matches!(fmt.to_lowercase().as_str(), "openai" | "anthropic") => {
                        let fmt_lower = fmt.to_lowercase();
                        match self.update_client_connection(|connection| {
                            connection.api_format = Some(fmt_lower.clone());
                        }) {
                            Ok(path) => {
                                format!("Formato de API: {}  —  guardado en {}", fmt_lower, path)
                            }
                            Err(error) => format!("No se pudo guardar el formato: {}", error),
                        }
                    }
                    Some(other) => format!(
                        "Formato '{}' desconocido. Opciones: openai | anthropic",
                        other
                    ),
                    None => {
                        let current = Self::resolved_api_format();
                        format!(
                            "Formato actual: {}  —  Usa /apiformat openai o /apiformat anthropic",
                            current
                        )
                    }
                };
                self.push_system_message(msg);
            }
            "/server" | "/srv" => {
                let msg = match parts.get(1).copied() {
                    Some("direct") | Some("off") | Some("disable") => {
                        match self.update_client_connection(|connection| {
                            connection.mode = Some("direct".into());
                        }) {
                            Ok(path) => {
                                self.clear_server_backend_cache();
                                self.status = if Self::llm_from_env().is_ok() {
                                    AppStatus::Ready
                                } else {
                                    AppStatus::Error(
                                        "Crea blazer-client.toml, ~/.blazer/client.toml o blazer-server.toml"
                                            .to_string(),
                                    )
                                };
                                format!("Modo directo activado  —  guardado en {}", path)
                            }
                            Err(error) => format!("No se pudo cambiar a modo directo: {}", error),
                        }
                    }
                    Some(url) if !url.trim().is_empty() => {
                        match self.update_client_connection(|connection| {
                            connection.mode = Some("server".into());
                            connection.server_url = Some(url.trim().to_string());
                        }) {
                            Ok(path) => {
                                let refresh_note = match self.refresh_server_backend_state() {
                                    Ok(state) => {
                                        format!(
                                            "\nBackend: {}\nModelo: {}",
                                            Self::server_provider_display_name(&state),
                                            state.active_model.unwrap_or_else(|| "—".into())
                                        )
                                    }
                                    Err(error) => {
                                        self.clear_server_backend_cache();
                                        format!(
                                            "\nNo se pudo leer el backend ahora mismo: {}",
                                            error
                                        )
                                    }
                                };
                                format!(
                                    "Modo server activado\nserver_url: {}\nconfig: {}\nWS chat: {}{}",
                                    url.trim(),
                                    path,
                                    Self::server_chat_ws_url(url.trim()),
                                    refresh_note
                                )
                            }
                            Err(error) => format!("No se pudo guardar server_url: {}", error),
                        }
                    }
                    _ => match Self::load_client_toml_for_write() {
                        Ok((path, config)) => {
                            let connection = config.connection.unwrap_or_default();
                            let server_url = connection
                                .server_url
                                .unwrap_or_else(|| "http://localhost:8080".into());
                            let mode = connection.mode.unwrap_or_else(|| "direct".into());
                            format!(
                                "Modo de conexion: {}\nserver_url: {}\nws: {}\nfile: {}\nUsa /server <http://host:8080> para ir por server o /server direct para volver a directo.",
                                mode,
                                server_url,
                                Self::server_chat_ws_url(&server_url),
                                path.display()
                            )
                        }
                        Err(error) => format!("No se pudo leer server_url: {}", error),
                    },
                };
                if let Some(s) = self.active_session_mut() {
                    s.messages.push(ChatMessage {
                        id: uuid::Uuid::new_v4().to_string(),
                        role: MessageRole::System,
                        content: msg,
                        thinking: None,
                        tools: vec![],
                        attachments: vec![],
                        timestamp: chrono::Local::now().into(),
                    });
                }
            }
            "/thinking" | "/t" => {
                if let Some(s) = self.active_session_mut() {
                    s.show_thinking = !s.show_thinking;
                }
            }
            "/attach" | "/att" => {
                let path_arg = parts.get(1).copied();
                match attach_image(path_arg) {
                    Ok(path) => {
                        if let Some(s) = self.active_session_mut() {
                            s.pending_images
                                .push(blazer_common::llm::ImageAttachment::from_path(path));
                        }
                    }
                    Err(e) => self.push_system_message(e),
                }
            }
            "/sessions" | "/ls" => {
                let message = self.open_session_picker();
                if !message.trim().is_empty() {
                    self.push_system_message(message);
                }
            }
            "/revert" | "/rv" => {
                if let Err(error) = self.open_revert_picker() {
                    self.push_system_message(error);
                }
            }
            "/agents" | "/ag" => {
                // Sub-commands: `/agents new`, `/agents delete <name>`,
                // otherwise open the list modal.
                match (parts.get(1).copied(), parts.get(2).copied()) {
                    (Some("new"), _) => {
                        self.open_agents_list();
                        self.open_agent_new_from_list();
                    }
                    (Some("delete"), Some(name)) => {
                        let name = name.to_string();
                        let path = crate::tui::agents_config_io::config_path();
                        match crate::tui::agents_config_io::remove_profile_from_path(&path, &name) {
                            Ok(()) => self.push_system_message(format!(
                                "Profile '{}' deleted from {}",
                                name,
                                path.display()
                            )),
                            Err(e) => self.push_system_message(format!("/agents delete: {}", e)),
                        }
                    }
                    _ => self.open_agents_list(),
                }
            }
            "/ask" | "/a" => {
                match parse_ask_command(cmd) {
                    Ok((profile, question)) => {
                        let message = build_ask_message(&profile, &question);
                        // Submit the formatted message as if the user had typed it.
                        // Use the same queue path used by handle_submit when busy: the
                        // processor (process_next_queued_command) will pick it up and
                        // forward it through handle_submit on the next idle tick.
                        let priority = if matches!(
                            self.status,
                            AppStatus::Generating | AppStatus::WaitingApproval
                        ) {
                            CommandPriority::Normal
                        } else {
                            CommandPriority::High
                        };
                        self.command_queue
                            .push(QueuedCommand::UserMessage(message), priority);
                    }
                    Err(error) => self.push_system_message(error),
                }
            }
            "/computer-use" | "/cu" => {
                if blazer_core::tools::computer_use::is_computer_use_enabled() {
                    blazer_core::tools::computer_use::disable_computer_use();
                    self.push_system_message(
                        "Computer-use tools DISABLED (screenshot, mouse, keyboard).".to_string(),
                    );
                } else {
                    blazer_core::tools::computer_use::enable_computer_use();
                    self.push_system_message(
                        "Computer-use tools ENABLED (screenshot, mouse, keyboard).".to_string(),
                    );
                }
            }
            "/browser" | "/br" => {
                if blazer_core::tools::browser::is_browser_enabled() {
                    blazer_core::tools::browser::disable_browser();
                    self.push_system_message("Browser tools DISABLED.".to_string());
                } else {
                    blazer_core::tools::browser::enable_browser();
                    self.push_system_message(
                        "Browser tools ENABLED (browser_open, browser_screenshot, browser_click, …).".to_string(),
                    );
                }
            }
            "/exa" => {
                use crate::tui::utils::{mask_secret, parse_exa_command, ExaCommand};
                let namespace = Self::current_client_connection()
                    .ok()
                    .and_then(|connection| connection.auth_namespace)
                    .unwrap_or_else(|| "tui".to_string());
                match parse_exa_command(cmd) {
                    ExaCommand::Set(key) => {
                        match blazer_common::store_provider_api_key(
                            &namespace,
                            blazer_common::EXA_PROVIDER_ID,
                            key.trim(),
                        ) {
                            Ok(_) => self.push_system_message(format!(
                                "Exa key guardada ({}). Aplica en el próximo turno.",
                                mask_secret(&key)
                            )),
                            Err(e) => self.push_system_message(format!(
                                "No se pudo guardar la Exa key: {}",
                                e
                            )),
                        }
                    }
                    ExaCommand::Clear => {
                        match blazer_common::remove_provider_credential(
                            &namespace,
                            blazer_common::EXA_PROVIDER_ID,
                        ) {
                            Ok(_) => self.push_system_message("Exa key borrada.".to_string()),
                            Err(e) => self.push_system_message(format!(
                                "No se pudo borrar la Exa key: {}",
                                e
                            )),
                        }
                    }
                    ExaCommand::Status => {
                        let namespaces =
                            blazer_common::auth_lookup_namespaces(Some(namespace.as_str()));
                        let configured = blazer_common::resolve_provider_api_key(
                            &namespaces,
                            blazer_common::EXA_PROVIDER_ID,
                        )
                        .is_some()
                            || std::env::var("EXA_API_KEY")
                                .ok()
                                .filter(|v| !v.trim().is_empty())
                                .is_some();
                        let status = if configured {
                            "configurada"
                        } else {
                            "sin configurar"
                        };
                        self.push_system_message(format!(
                            "Exa: {}.  Uso: /exa <api-key>  |  /exa clear",
                            status
                        ));
                    }
                }
            }
            "/help" | "/h" | "/?" => {
                let mode_name = {
                    let n = self.display_mode_name();
                    n
                };
                let content = format!(
                        "Comandos:\n\
                        /clear /c      — Limpiar buffer visual (el agente conserva su contexto)\n\
                        /new /n        — Crear una sesión nueva (pide confirmación si hay mensajes)\n\
                         /sessions /ls  — Abrir selector de sesiones guardadas\n\
                         /compact /cmp  — Compactar historial y saltar de sesión\n\
                         /mcp ...       — Hub MCP con picker, registry y acciones del server\n\
                         /mode [modo]   — Cambiar modo o abrir el picker (actual: {})\n\
                          /model <id>    — Cambiar modelo LLM en caliente\n\
                          /effort [nivel] — Ver/cambiar thinking effort (auto|minimal|low|medium|high|max)\n\
                          /provider      — Abrir selector de providers\n\
                         /provider ...  — Configurar provider / credenciales\n\
                         /provider models — Listar modelos del provider activo\n\
                         /provider api-key <token|clear> — Cambiar la key del provider activo\n\
                         /provider disconnect [id] — Desconectar un provider del server\n\
                         /provider oracle [id|clear] — Ver/cambiar oracle provider (server mode)\n\
                         /server <url>  — Guardar URL del blazer-server\n\
                         /login <user> <pass> — Iniciar sesión en el blazer-server (guarda el JWT)\n\
                         /link [slug]   — Vincular el proyecto a un slug remoto (sin arg: lista slugs; /link clear desvincula)\n\
                         /sync ...      — list | pull <ids|all> | push <ids|all> de sesiones con el slug vinculado\n\
                         /thinking /t   — Toggle pensamiento\n\
                         /attach /att   — Adjuntar imagen del portapapeles\n\
                         /attach <ruta> — Adjuntar imagen desde ruta de archivo\n\
                         /revert /rv    — Restaurar archivos a un snapshot anterior\n\
                         /ask /a <profile> <pregunta> — Consultar a un oráculo (subagente) sin escribir la tool call\n\
                         /computer-use /cu — Toggle computer-use tools (screenshot, mouse, keyboard); también --computer-use al lanzar\n\
                         /browser /br      — Toggle browser tools (headed Chromium automation); también --browser al lanzar\n\
                         /help /h /?    — Este mensaje\n\
                         /rename <title> — Renombrar la sesión actual (fijo, no se sobreescribe)\n\n\
                         Modos:\n\
                         chat           — Según tool_permissions.json\n\
                         ask            — Pide confirmación UI para cada herramienta\n\
                         edit           — Lecturas y ediciones automáticas; bash/git con revisión UI\n\
                         auto           — Bypass permissions\n\
                         plan           — Solo lectura y planificación\n\n\
                         Atajos:\n\
                         Ctrl+C         — Salir\n\
                         Esc            — Cerrar modal / menu / cancelar approval\n\
                         ↑↓             — Navegar menu\n\
                         1/2/3          — Aprobar / Aprobar sesión / Denegar tool\n\
                         Alt+W          — Vista de sub-agentes (grid) / volver\n\
                         Shift+Tab      — Ciclar entre paneles de sub-agentes",
                         mode_name
                      );
                self.push_system_message(content);
            }
            "/rename" | "/rn" => {
                let new_title = if parts.len() > 1 {
                    parts[1..].join(" ")
                } else {
                    String::new()
                };
                let new_title = new_title.trim().to_string();
                if new_title.is_empty() {
                    self.push_system_message("Uso: /rename <nuevo título>".to_string());
                } else if let Some(s) = self.active_session_mut() {
                    let session_id = s.id.clone();
                    let store_dir = Self::local_sessions_dir();
                    match blazer_core::SessionStore::new_in_dir(&store_dir, &session_id) {
                        Ok(mut store) => {
                            if let Err(e) = store.append_locked_title(&new_title) {
                                self.push_system_message(format!(
                                    "No se pudo guardar el título: {}",
                                    e
                                ));
                            } else {
                                if let Some(ref mut session) = s.session {
                                    session.title = Some(new_title.clone());
                                }
                                self.push_system_message(format!("Título fijado: {}", new_title));
                            }
                        }
                        Err(e) => {
                            self.push_system_message(format!("No se pudo abrir la sesión: {}", e));
                        }
                    }
                }
            }
            _ => {}
        }
        self.save_history();
    }
}

/// Delete the word to the left of the cursor. Handles modal filters and deny input.
fn word_delete_left(app: &mut App) {
    if app.update_session_picker_filter_word(true) {
        return;
    }
    if app.update_model_picker_filter_word(true) {
        return;
    }
    if app.update_provider_picker_filter_word(true) {
        return;
    }
    if app.modal.is_some() {
        return;
    }
    if app.deny_input.is_some() {
        if let Some(ref mut di) = app.deny_input {
            let start = previous_word_boundary(di, app.deny_input_cursor);
            delete_range(di, start, app.deny_input_cursor);
            app.deny_input_cursor = start;
        }
        return;
    }
    if app.delete_input_selection() {
        return;
    }
    if let Some(s) = app.active_session_mut() {
        if s.input_cursor > 0 {
            let start = previous_word_boundary(&s.input, s.input_cursor);
            let new_cursor = start;
            delete_range(&mut s.input, start, s.input_cursor);
            s.input_cursor = new_cursor;
        }
    }
    app.push_undo();
    app.refresh_command_menu();
}

/// Build a host capabilities manifest JSON for local TUI usage.
///
/// The TUI runs tools locally and sends image attachments as native multimodal
/// content when the configured provider can see images. Keep image_analysis out
/// of the advertised tool inventory so the model does not waste a turn looking
/// for a redundant vision helper.
fn build_local_host_manifest(
    workspace_dir: &std::path::Path,
    global_memory_dir: &std::path::Path,
    session_store_dir: &std::path::Path,
    session_id: &str,
    pending_images: &[blazer_common::llm::ImageAttachment],
    native_vision_supported: bool,
) -> String {
    let workspace_memory = blazer_core::blazer_workspaces_dir()
        .join(blazer_core::workspace_id_from_path(workspace_dir))
        .join("memory");
    let platform_memory = global_memory_dir.join("platform").join("tui");
    let session_dir = session_store_dir.join(session_id);
    let assets_dir = session_dir.join("assets");
    let attachment_entries = pending_images
        .iter()
        .map(|img| {
            let path = std::path::Path::new(&img.path);
            let name = path
                .file_name()
                .map(|value| value.to_string_lossy().into_owned())
                .unwrap_or_else(|| img.path.clone());
            let size_bytes = std::fs::metadata(&img.path).map(|m| m.len()).ok();
            serde_json::json!({
                "name": name,
                "kind": "image",
                "mimeType": img.mime_type,
                "path": img.path,
                "sizeBytes": size_bytes,
                "delivery": if native_vision_supported { "native_vision_content" } else { "ui_attachment_only" }
            })
        })
        .collect::<Vec<_>>();
    let available_tools = ToolType::all()
        .iter()
        .filter(|tool| {
            !matches!(
                tool,
                ToolType::ImageAnalysis | ToolType::Canvas | ToolType::CanvasEdit
            )
        })
        .map(|tool| {
            serde_json::json!({
                "id": tool.name(),
                "description": tool.description(),
                "readOnly": tool.is_read_only(),
                "destructive": tool.is_destructive(),
                "parameters": tool.parameters_schema(),
            })
        })
        .collect::<Vec<_>>();

    serde_json::json!({
        "schema": "blazer.host_capabilities/v1",
        "summary": {
            "executionMode": "local",
            "surface": "tui",
            "workload": "coding",
            "projectRoot": workspace_dir.display().to_string(),
            "availableTopics": ["summary", "runtime", "workspace", "storage", "attachments", "tools", "memory", "multimodal", "policy", "git", "mcp"],
            "callForDetails": "Call host_capabilities(topic) with one of: workspace, storage, attachments, tools, memory, multimodal, policy, git, mcp. Current-turn image attachments are delivered directly to native vision models; image_analysis is not advertised in the TUI."
        },
        "runtime": {
            "executionMode": "local",
            "surface": "tui",
            "assistantName": "Blazer",
            "localPlatform": std::env::consts::OS,
            "filesystem": "real local filesystem",
            "notes": [
                "The TUI executes tools on the user's machine.",
                "Attached images are sent as multimodal message parts when nativeVisionInput is true."
            ]
        },
        "workspace": {
            "root": workspace_dir.display().to_string(),
            "projectRoot": workspace_dir.display().to_string(),
            "attachmentsDir": assets_dir.display().to_string(),
            "notes": [
                "Use absolute paths for local files.",
                "TUI image attachments are normal local files and are also copied into the session assets directory for history."
            ]
        },
        "storage": {
            "sessionStoredLocally": true,
            "sessionDir": session_dir.display().to_string(),
            "assetsDir": assets_dir.display().to_string(),
            "workspaceMemoryDir": workspace_memory.display().to_string(),
            "platformMemoryDir": platform_memory.display().to_string(),
            "globalMemoryDir": global_memory_dir.display().to_string()
        },
        "attachments": {
            "currentTurnCount": attachment_entries.len(),
            "currentTurn": attachment_entries,
            "supported": {
                "image": native_vision_supported,
                "text": true,
                "code": true,
                "audio": false,
                "video": false
            },
            "notes": [
                if native_vision_supported {
                    "Current-turn images are already visible to the model as native image content. Do not call image_analysis for them."
                } else {
                    "The current provider is not marked vision-capable, so image attachments are displayed in the TUI but not sent as native image content."
                },
                "Use the local path only if a normal file tool needs to inspect metadata or move/copy the file."
            ]
        },
        "tools": {
            "available": available_tools,
            "notes": [
                "image_analysis is intentionally not exposed in the TUI when native image input is the expected path.",
                "Use host_capabilities('multimodal') or host_capabilities('attachments') for image-delivery details."
            ]
        },
        "memory": {
            "workspace": workspace_memory.display().to_string(),
            "platform": platform_memory.display().to_string(),
            "global": global_memory_dir.display().to_string(),
            "project_root": workspace_dir.display().to_string(),
        },
        "multimodal": {
            "nativeVisionInput": native_vision_supported,
            "imageInput": native_vision_supported,
            "imageAnalysisTool": false,
            "notes": [
                "When nativeVisionInput is true, attached images are in the prompt as image content blocks.",
                "The separate image_analysis tool is disabled for this local TUI turn to avoid redundant tool calls."
            ]
        },
        "policy": {
            "approvalMode": "controlled by current TUI mode",
            "notes": [
                "Read-only tools can run automatically in chat mode.",
                "Write/edit/bash/git approval depends on the selected TUI mode."
            ]
        },
        "git": {
            "projectRoot": workspace_dir.display().to_string()
        },
        "mcp": {
            "configuredServers": [],
            "notes": [
                "Local MCP tools, when configured, are listed separately through tool_search."
            ]
        }
    })
    .to_string()
}

/// `/attach [path]` — attach from clipboard (no arg) or from a file path.
/// Returns Ok(tmp_path) or Err(user-facing message).
fn attach_image(path_arg: Option<&str>) -> Result<String, String> {
    if let Some(path) = path_arg {
        // Explicit file path
        let p = std::path::Path::new(path);
        if !p.exists() {
            return Err(format!("Archivo no encontrado: {}", path));
        }
        return Ok(path.to_string());
    }

    // No path: read image from clipboard
    #[cfg(target_os = "linux")]
    {
        for (program, args, ext) in &[
            ("wl-paste", vec!["--type", "image/png"], "png"),
            ("wl-paste", vec!["--type", "image/jpeg"], "jpg"),
            (
                "xclip",
                vec!["-selection", "clipboard", "-t", "image/png", "-o"],
                "png",
            ),
        ] {
            if let Ok(out) = std::process::Command::new(program)
                .args(args)
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::null())
                .output()
            {
                if out.status.success() && !out.stdout.is_empty() {
                    let dest = format!("/tmp/blazer-paste-{}.{}", uuid::Uuid::new_v4(), ext);
                    if std::fs::write(&dest, &out.stdout).is_ok() {
                        return Ok(dest);
                    }
                }
            }
        }
        return Err(
            "No hay imagen en el portapapeles. Copia una imagen y vuelve a intentarlo, o usa /attach /ruta/imagen.png".to_string(),
        );
    }
    #[cfg(target_os = "macos")]
    {
        let dest = format!("/tmp/blazer-paste-{}.png", uuid::Uuid::new_v4());
        if std::process::Command::new("pngpaste")
            .arg(&dest)
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
        {
            return Ok(dest);
        }
        return Err("No hay imagen en el portapapeles (instala pngpaste con brew).".to_string());
    }
    #[cfg(target_os = "windows")]
    {
        let temp = std::env::var("TEMP").unwrap_or_else(|_| "C:\\Temp".to_string());
        let dest = format!("{}\\blazer-paste-{}.png", temp, uuid::Uuid::new_v4());
        // PowerShell saves the clipboard image as PNG; exits 0 only if it was written.
        //   - $img.Save(path) WITHOUT a format throws "A generic error occurred in
        //     GDI+" for clipboard images (their RawFormat is MemoryBmp), so we must
        //     pass ImageFormat::Png explicitly.
        //   - The path lives in a single-quoted PS string, which is literal: do NOT
        //     double backslashes (that corrupts the path); only escape single quotes.
        let safe_dest = dest.replace('\'', "''");
        let script = format!(
            "Add-Type -AssemblyName System.Drawing; \
             try {{ $img = Get-Clipboard -Format Image; \
             if ($null -ne $img) {{ $img.Save('{}', [System.Drawing.Imaging.ImageFormat]::Png); exit 0 }} \
             exit 1 }} catch {{ exit 1 }}",
            safe_dest
        );
        if std::process::Command::new("powershell")
            .args(["-NoProfile", "-Command", &script])
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
            && std::path::Path::new(&dest).exists()
        {
            return Ok(dest);
        }
        return Err("No hay imagen en el portapapeles o PowerShell no disponible.".to_string());
    }
    #[allow(unreachable_code)]
    Err("/attach no está soportado en este sistema operativo.".to_string())
}

/// Strip !reminder or !steer prefix (case-insensitive) from input text.
fn strip_type_prefix(text: &str) -> String {
    let lower = text.to_lowercase();
    if let Some(rest) = lower
        .strip_prefix("!reminder ")
        .or_else(|| lower.strip_prefix("!reminder\n"))
    {
        text[text.len() - rest.len()..].trim_start().to_string()
    } else if let Some(rest) = lower
        .strip_prefix("!steer ")
        .or_else(|| lower.strip_prefix("!steer\n"))
    {
        text[text.len() - rest.len()..].trim_start().to_string()
    } else {
        text.to_string()
    }
}

pub async fn run_app<B: Backend>(
    terminal: &mut Terminal<B>,
    resume_session_id: Option<String>,
) -> Result<Option<String>> {
    let mut app = App::new();

    // Resume a previous session if requested via --resume <id>
    if let Some(ref id) = resume_session_id {
        for sessions_dir in App::all_known_session_dirs() {
            if let Ok(entries) = blazer_core::load_session_index_in_dir(&sessions_dir) {
                if let Some(entry) = entries.into_iter().find(|e| &e.id == id) {
                    match app.load_session_from_picker_entry_in_dir(&entry, &sessions_dir) {
                        Ok(message) => app.push_system_message(message),
                        Err(error) => app.push_system_message(format!(
                            "No se pudo reanudar la sesión '{}': {}",
                            id, error
                        )),
                    }
                    break;
                }
            }
        }
    }

    let start_time = Instant::now();
    let mut last_draw_time = Instant::now();
    let mut last_modal_was_image_preview = false;
    // Persists across iterations: set by events/state changes, cleared after draw.
    let mut needs_redraw = true; // draw on first frame
    let (backend_refresh_tx, mut backend_refresh_rx) = tokio::sync::mpsc::unbounded_channel::<
        std::result::Result<ServerBackendStateView, String>,
    >();
    app.backend_refresh_tx = Some(backend_refresh_tx);

    let mut reader = crossterm::event::EventStream::new();

    let mut session_events_rx: tokio::sync::mpsc::UnboundedReceiver<(
        String,
        blazer_core::protocol::AgentMessage,
    )> = std::mem::replace(
        &mut app.session_events_rx,
        tokio::sync::mpsc::unbounded_channel().1,
    );
    let mut supershell_event_rx = std::mem::replace(
        &mut app.supershell_event_rx,
        blazer_core::tools::global_shell_registry().subscribe(),
    );

    let _last_windows_raw_check = Instant::now();
    let mut last_backend_retry = Instant::now();

    loop {
        // Windows: ENABLE_PROCESSED_INPUT is a console-global flag, not per-process.
        // Spawning children (llama.cpp/SuperShell, bash, git, clipboard helpers) can
        // re-set it, which makes Ctrl+C revert to a CTRL_C_EVENT signal instead of
        // reaching our key handler. crossterm clears it in enable_raw_mode(), so we
        // just re-assert raw mode whenever it gets flipped back. Cheap (one
        // GetConsoleMode per tick) and a no-op on other platforms.
        #[cfg(windows)]
        {
            if last_windows_raw_check.elapsed() >= Duration::from_secs(1) {
                last_windows_raw_check = Instant::now();
                if !crossterm::terminal::is_raw_mode_enabled().unwrap_or(true) {
                    let _ = crossterm::terminal::enable_raw_mode();
                }
            }
        }

        let is_currently_image_preview = matches!(app.modal, Some(AppModal::ImagePreview(_)));
        if !is_currently_image_preview && last_modal_was_image_preview {
            let mut stdout = std::io::stdout();
            let _ =
                <std::io::Stdout as std::io::Write>::write_all(&mut stdout, b"\x1b_Ga=d,d=a\x1b\\");
            let _ = <std::io::Stdout as std::io::Write>::flush(&mut stdout);
            last_modal_was_image_preview = false;
            needs_redraw = true;
        }
        if is_currently_image_preview {
            last_modal_was_image_preview = true;
        }

        app.frame_count = app.frame_count.wrapping_add(1);

        // Clear expired exit prompt
        if app.exit_prompt_until.map_or(false, |t| Instant::now() >= t) {
            app.exit_prompt_until = None;
            needs_redraw = true;
        }

        if !app.startup_complete {
            needs_redraw = true; // animation always needs to render
                                 // Wait until animation is fully done AND a minimum time has elapsed.
                                 // Hard cap at 3 s so slow machines don't get stuck.
            let elapsed = start_time.elapsed();
            let anim_done = app.frame_count >= SPLASH_DONE_FRAME;
            if elapsed > Duration::from_millis(3000)
                || (elapsed > Duration::from_millis(1500) && anim_done)
            {
                app.startup_complete = true;
                if app.active_session().map_or(true, |s| s.messages.is_empty()) {
                    app.add_welcome_message();
                } else {
                    app.status = match App::resolved_connection_mode().as_str() {
                        "server" => match app.refresh_server_backend_state() {
                            Ok(_) => {
                                app.refresh_sync_folders().await;
                                app.fetch_memory_index().await;
                                AppStatus::Ready
                            }
                            Err(error) => AppStatus::Error(format!(
                                "No se pudo conectar al server: {}",
                                error
                            )),
                        },
                        "offline" => AppStatus::Ready,
                        _ => {
                            if App::llm_from_env().is_ok() {
                                AppStatus::Ready
                            } else {
                                AppStatus::Error(
                                    "Crea blazer-client.toml, ~/.blazer/client.toml o blazer-server.toml"
                                        .to_string(),
                                )
                            }
                        }
                    };
                }
            } else {
                app.startup_frame = (elapsed.as_millis() / 100) as usize;
            }
        }

        // Drain unified session events channel (all running agents)
        {
            let mut tagged: Vec<(String, AgentMessage)> = Vec::new();
            while let Ok(pair) = session_events_rx.try_recv() {
                tagged.push(pair);
            }
            if !tagged.is_empty() {
                needs_redraw = true;
            }
            for (session_id, msg) in tagged {
                app.handle_session_agent_message(&session_id, msg);
            }
        }

        // Process approval option clicked via mouse
        if app.pending_approval_click.is_some() || app.pending_modal_click.is_some() {
            needs_redraw = true;
        }
        if let Some(opt) = app.pending_approval_click.take() {
            app.approval_selected = opt;
            match opt {
                0 => {
                    app.approve_pending_tool();
                }
                1 => {
                    if let Some(s) = app.active_session() {
                        if let Some(a) = s.pending_approvals.first() {
                            let tool_name = a.tool_name.clone();
                            drop(s);
                            if let Some(sess) = app.active_session_mut() {
                                sess.session_approved.insert(tool_name);
                            }
                        }
                    }
                    app.approve_pending_tool();
                }
                _ => {
                    app.deny_input = Some(String::new());
                    app.deny_input_cursor = 0;
                }
            }
        }

        if let Some(action) = app.pending_modal_click.take() {
            match action {
                ClickAction::SelectModelEntry(_) => {
                    let _ = app.confirm_model_picker().await;
                }
                ClickAction::SelectProviderEntry(_) => {
                    let _ = app.confirm_provider_picker().await;
                }
                ClickAction::SelectSessionEntry(_) => {
                    let _ = app.confirm_session_picker().await;
                }
                _ => {}
            }
        }

        let queue_len_before = app.command_queue.len();
        app.process_next_queued_command().await;
        if app.command_queue.len() != queue_len_before {
            needs_redraw = true;
        }

        // Periodically retry backend state when disconnected (fixes 16k default context).
        if app.server_backend_state.is_none()
            && matches!(app.status, AppStatus::Ready | AppStatus::Error(_))
            && last_backend_retry.elapsed() >= Duration::from_secs(5)
            && App::resolved_connection_mode() == "server"
        {
            last_backend_retry = Instant::now();
            if let Ok(state) = app.refresh_server_backend_state() {
                app.push_system_message(format!(
                    "✓ Conectado al server — provider: {}, modelo: {}",
                    state.active_provider_label,
                    state.active_model.as_deref().unwrap_or("—"),
                ));
                needs_redraw = true;
            }
        }

        // Streaming: throttle to 100ms to avoid flicker on fast token streams.
        // Idle: only redraw when something changed (input, agent msg, etc.) or
        //       once per second to keep the status-bar clock current.
        let is_streaming = app
            .active_session()
            .and_then(|s| s.streaming_response.as_ref())
            .is_some();
        // Cursor blink: toggle phase on a ~530ms wall-clock cadence (independent of
        // redraw rate). When idle, force a redraw on each phase flip so the input
        // cursor actually blinks instead of sitting as a static block.
        let blink_on = (start_time.elapsed().as_millis() / 530) % 2 == 0;
        if blink_on != app.cursor_blink_on {
            app.cursor_blink_on = blink_on;
            if !is_streaming {
                needs_redraw = true;
            }
        }
        let should_draw = if is_streaming {
            last_draw_time.elapsed() >= Duration::from_millis(100)
        } else {
            needs_redraw || last_draw_time.elapsed() >= Duration::from_millis(1000)
        };
        if should_draw {
            app.update_context_caches();
            terminal.draw(|f| render::ui(f, &mut app))?;
            last_draw_time = Instant::now();
            needs_redraw = false;
        }

        if app.pending_selection_copy {
            if !app.selection_text.trim().is_empty() {
                let _ = try_copy_to_clipboard(&app.selection_text);
            }
            app.pending_selection_copy = false;
        }

        // Poll SuperShell events — auto-wake agent when a shell is blocking and we're idle
        loop {
            match supershell_event_rx.try_recv() {
                Ok(blazer_core::tools::SuperShellEvent::StdinBlocking {
                    shell_id,
                    prompt_hint,
                }) => {
                    needs_redraw = true;
                    app.push_system_message(format!(
                        "⚡ Shell '{}' waiting for input: {}",
                        shell_id, prompt_hint
                    ));
                    if matches!(app.status, AppStatus::Ready) {
                        // Set a non-empty trigger so handle_submit doesn't early-return.
                        // The agent will also see the injection from tool_injection_rx.
                        let trigger = format!(
                            "[SuperShell '{}' is waiting for input. Prompt: '{}'. Use SuperShellWrite to respond or ask the user.]",
                            shell_id, prompt_hint
                        );
                        if let Some(s) = app.active_session_mut() {
                            if s.input.trim().is_empty() {
                                s.input = trigger;
                            }
                        }
                        app.handle_submit().await;
                    }
                }
                Ok(blazer_core::tools::SuperShellEvent::WatchPatternMatched {
                    shell_id,
                    pattern,
                    matched_line,
                }) => {
                    needs_redraw = true;
                    app.push_system_message(format!(
                        "⚡ Shell '{}' matched watch pattern '{}': {}",
                        shell_id, pattern, matched_line
                    ));
                    if matches!(app.status, AppStatus::Ready) {
                        // Active wake-up: nudge the agent so it reacts to the match.
                        let trigger = format!(
                            "[SuperShell '{}' matched watch pattern '{}'. Matched line: '{}'. React as needed (inspect output, respond, or continue).]",
                            shell_id, pattern, matched_line
                        );
                        if let Some(s) = app.active_session_mut() {
                            if s.input.trim().is_empty() {
                                s.input = trigger;
                            }
                        }
                        app.handle_submit().await;
                    }
                }
                Ok(blazer_core::tools::SuperShellEvent::Exited {
                    shell_id,
                    exit_code,
                }) => {
                    app.push_system_message(format!(
                        "Shell '{}' exited (code {}).",
                        shell_id, exit_code
                    ));
                }
                Ok(blazer_core::tools::SuperShellEvent::Spawned { .. }) => {
                    // No TUI action needed on shell spawn; handled by the agent internally.
                }
                Err(tokio::sync::broadcast::error::TryRecvError::Empty) => break,
                Err(tokio::sync::broadcast::error::TryRecvError::Lagged(n)) => {
                    app.push_system_message(format!("SuperShell: {} events dropped (lagged)", n));
                    break;
                }
                Err(tokio::sync::broadcast::error::TryRecvError::Closed) => break,
            }
        }

        let is_streaming = app
            .active_session()
            .and_then(|s| s.streaming_response.as_ref())
            .is_some();

        let timeout_duration = if !app.startup_complete {
            Duration::from_millis(100)
        } else if is_streaming {
            Duration::from_millis(100)
        } else {
            Duration::from_millis(250)
        };

        tokio::select! {
                    res = backend_refresh_rx.recv() => {
                        if let Some(result) = res {
                            app.refreshing_backend = false;
                            match result {
                                Ok(state) => {
                                    let provider_changed = app.server_backend_state.as_ref()
                                        .map_or(true, |s| s.active_provider_id != state.active_provider_id || s.active_model != state.active_model);
                                    if provider_changed {
                                        app.push_system_message(format!(
                                            "✓ Conectado al server — provider: {}, modelo: {}",
                                            state.active_provider_label,
                                            state.active_model.as_deref().unwrap_or("—"),
                                        ));
                                    }
                                    app.update_server_backend_cache(state.clone());
                                    let _ = app.remember_server_backend_selection(
                                        &state.active_provider_id,
                                        state.active_model.as_deref(),
                                    );
                                    if matches!(app.status, AppStatus::Connecting | AppStatus::Starting | AppStatus::Error(_)) {
                                        app.status = AppStatus::Ready;
                                    }
                                    needs_redraw = true;
                                }
                                Err(error) => {
                                    if app.server_backend_state.is_none() {
                                        app.status = AppStatus::Error(format!(
                                            "No se pudo conectar al server: {}",
                                            error
                                        ));
                                        needs_redraw = true;
                                    }
                                }
                            }
                        }
                    }
                    res = session_events_rx.recv() => {
                        if let Some((session_id, msg)) = res {
                            app.handle_session_agent_message(&session_id, msg);
                            needs_redraw = true;
                        }
                    }
                    res = supershell_event_rx.recv() => {
                        if let Ok(evt) = res {
                            needs_redraw = true;
                            match evt {
                                blazer_core::tools::SuperShellEvent::StdinBlocking { shell_id, prompt_hint } => {
                                    app.push_system_message(format!(
                                        "⚡ Shell '{}' waiting for input: {}",
                                        shell_id, prompt_hint
                                    ));
                                    if matches!(app.status, AppStatus::Ready) {
                                        let trigger = format!(
                                            "[SuperShell '{}' is waiting for input. Prompt: '{}'. Use SuperShellWrite to respond or ask the user.]",
                                            shell_id, prompt_hint
                                        );
                                        if let Some(s) = app.active_session_mut() {
                                            if s.input.trim().is_empty() {
                                                s.input = trigger;
                                            }
                                        }
                                        app.handle_submit().await;
                                    }
                                }
                                blazer_core::tools::SuperShellEvent::WatchPatternMatched { shell_id, pattern, matched_line } => {
                                    app.push_system_message(format!(
                                        "⚡ Shell '{}' matched watch pattern '{}': {}", shell_id, pattern, matched_line
                                    ));
                                    if matches!(app.status, AppStatus::Ready) {
                                        let trigger = format!(
                                            "[SuperShell '{}' matched watch pattern '{}'. Matched line: '{}'. React as needed (inspect output, respond, or continue).]",
                                            shell_id, pattern, matched_line
                                        );
                                        if let Some(s) = app.active_session_mut() {
                                            if s.input.trim().is_empty() {
                                                s.input = trigger;
                                            }
                                        }
                                        app.handle_submit().await;
                                    }
                                }
                                blazer_core::tools::SuperShellEvent::Exited { shell_id, exit_code } => {
                                    app.push_system_message(format!(
                                        "Shell '{}' exited (code {}).", shell_id, exit_code
                                    ));
                                }
                                blazer_core::tools::SuperShellEvent::Spawned { .. } => {}
                            }
                        }
                    }
                    maybe_evt = reader.next() => {
                        if let Some(Ok(evt)) = maybe_evt {
                            needs_redraw = true;
                            match evt {
                        Event::Key(key) if key.kind == KeyEventKind::Press => {
                            let is_copy_shortcut = key.code == KeyCode::Char('c')
                                && key.modifiers.contains(KeyModifiers::CONTROL);
                            if !is_copy_shortcut && app.selection_anchor.is_some() {
                                app.clear_selection();
                            }
                            match (key.code, key.modifiers) {
                                (KeyCode::Char('c'), KeyModifiers::CONTROL) => {
                                    if let Some(selected_input) = app.input_selection_text() {
                                        if !selected_input.trim().is_empty() {
                                            let _ = try_copy_to_clipboard(&selected_input);
                                            continue;
                                        }
                                    }
                                    if !app.selection_text.trim().is_empty() {
                                        let _ = try_copy_to_clipboard(&app.selection_text);
                                        app.pending_selection_copy = false;
                                        app.clear_selection();
                                        continue;
                                    }
                                    if app.exit_prompt_until.map_or(false, |t| Instant::now() < t) {
                                        let last_session_id = app
                                            .active_session()
                                            .and_then(|s| s.session.as_ref())
                                            .map(|s| s.id.clone());
                                        return Ok(last_session_id); // second Ctrl+C within window → exit
                                    }
                                    // First Ctrl+C → open 2-second confirmation window
                                    app.exit_prompt_until = Some(Instant::now() + Duration::from_secs(2));
                                }
                                (KeyCode::Char('x'), modifiers)
                                    if modifiers.contains(KeyModifiers::CONTROL) && app.modal.is_none() =>
                                {
                                    if let Some(sel) = app.input_selection_text() {
                                        if !sel.is_empty() {
                                            let _ = try_copy_to_clipboard(&sel);
                                            app.push_undo();
                                            app.delete_input_selection();
                                        }
                                    }
                                }
                                (KeyCode::Char('v'), modifiers)
                                    if modifiers.contains(KeyModifiers::CONTROL)
                                        && !modifiers.contains(KeyModifiers::SHIFT) =>
                                {
                                    // Route to provider picker API key step if active
                                    let in_api_key_step = matches!(
                                        app.modal.as_ref(),
                                        Some(AppModal::ProviderPicker(m)) if m.api_key_step.is_some()
                                    );
                                    if in_api_key_step {
                                        if let Some(text) = try_paste_from_clipboard() {
                                            if let Some(AppModal::ProviderPicker(modal)) =
                                                app.modal.as_mut()
                                            {
                                                if let Some(ref mut step) = modal.api_key_step {
                                                    step.input.insert_str(step.cursor, &text);
                                                    step.cursor += text.len();
                                                }
                                            }
                                        }
                                    } else if app.modal.is_none() {
                                        // Smart paste: attach image if clipboard has image data, else paste text
                                        if clipboard_has_image() {
                                            if let Ok(path) = attach_image(None) {
                                                if let Some(s) = app.active_session_mut() {
                                                    s.pending_images.push(
                                                        blazer_common::llm::ImageAttachment::from_path(path),
                                                    );
                                                }
                                            }
                                        } else if let Some(text) = try_paste_from_clipboard() {
                                            app.push_undo();
                                            app.insert_text_at_cursor(&text);
                                        }
                                    }
                                }
                                (KeyCode::Char('z'), modifiers)
                                    if modifiers.contains(KeyModifiers::CONTROL) && app.modal.is_none() =>
                                {
                                    if modifiers.contains(KeyModifiers::SHIFT) {
                                        app.redo_input();
                                    } else {
                                        app.undo_input();
                                    }
                                }
                                (KeyCode::Char('y'), modifiers)
                                    if modifiers.contains(KeyModifiers::CONTROL) && app.modal.is_none() =>
                                {
                                    app.redo_input();
                                }
                                (KeyCode::Char('m'), modifiers)
                                    if modifiers.contains(KeyModifiers::CONTROL) && app.modal.is_none() =>
                                {
                                    app.open_mode_picker();
                                }
                                (KeyCode::Char('a'), modifiers)
                                    if modifiers.contains(KeyModifiers::CONTROL)
                                        && app.modal.is_none()
                                        && app.deny_input.is_none() =>
                                {
                                    if let Some(s) = app.active_session() {
                                        if !s.input.is_empty() {
                                            app.input_selection_anchor = Some(0);
                                            if let Some(sess) = app.active_session_mut() {
                                                sess.input_cursor = sess.input.len();
                                            }
                                        }
                                    }
                                }
                                (KeyCode::Char('t'), modifiers)
                                    if modifiers.contains(KeyModifiers::CONTROL)
                                        && modifiers.contains(KeyModifiers::SHIFT)
                                        && app.modal.is_none() =>
                                {
                                    if !app.command_queue.is_empty() {
                                        app.command_queue.clear();
                                        app.push_system_message("Cola vaciada.");
                                    }
                                }
                                (KeyCode::Char('t'), modifiers)
                                    if modifiers.contains(KeyModifiers::CONTROL) && app.modal.is_none() =>
                                {
                                    if app.queue_next_command_into_input() {
                                        app.push_system_message(
                                            "Primer elemento de la cola recuperado en el input para editarlo.",
                                        );
                                    }
                                }
                                (KeyCode::Esc, _) => {
                                    if app.modal.is_some() {
                                        // Check if ProviderPicker has api_key_step open (dismiss step only)
                                        let was_api_step =
                                            if let Some(AppModal::ProviderPicker(m)) = app.modal.as_mut() {
                                                m.api_key_step.take().is_some()
                                            } else {
                                                false
                                            };
                                        if was_api_step {
                                            // Step closed, modal stays open
                                        } else if app.cancel_revert_picker() {
                                            // Revert picker handled Esc (back out of confirm or close)
                                        } else if let Some(AppModal::SwarmSpawnApproval(m)) = app.modal.clone() {
                                            let tool_id = m.tool_id.clone();
                                            let session_id = m.session_id.clone();
                                            app.modal = None;
                                            if let Some(s) = app.sessions.get(&session_id) {
                                                if let Some(tx) = &s.agent_host_tx {
                                                    let _ = tx.send(HostMessage::RejectTool { tool_id });
                                                }
                                            }
                                        } else if app.agent_delete_cancel() {
                                            // delete-confirm Esc → back to list, modal stays open
                                        } else {
                                            app.close_modal();
                                        }
                                        continue;
                                    }

                                    let is_running = app
                                        .active_session()
                                        .map_or(false, |s| s.agent_host_tx.is_some() || s.is_agent_running)
                                        || app.status == AppStatus::Generating
                                        || app.status == AppStatus::WaitingApproval
                                        || app.status == AppStatus::WaitingUserInput;
                                    if is_running {
                                        // In server mode, tell the server to stop generating
                                        // (local HostMessage::Cancel only stops a local agent).
                                        if crate::tui::utils::esc_should_send_ws_stop(
                                            &App::resolved_connection_mode(),
                                            true,
                                        ) {
                                            if let Some(ws_tx) = app.server_ws_tx.clone() {
                                                if let Ok(json) =
                                                    serde_json::to_string(&ClientMessage::StopGeneration)
                                                {
                                                    let _ = ws_tx.send(WsMessage::Text(json.into()));
                                                }
                                            }
                                        }
                                        if let Some(s) = app.active_session_mut() {
                                            if let Some(tx) = &s.agent_host_tx {
                                                let _ = tx.send(HostMessage::Cancel);
                                            }
                                            s.agent_host_tx = None;
                                            if let Some(f) = s.agent_run_active.take() {
                                                f.store(false, std::sync::atomic::Ordering::Relaxed);
                                            }
                                            s.pending_approvals.clear();
                                            s.pending_user_question = None;
                                            s.suppress_next_empty_stream_warning = true;
                                            s.streaming_response = None;
                                        }
                                        app.status = AppStatus::Ready;
                                        app.deny_input = None;
                                        app.push_system_message("Generación cancelada por el usuario.");
                                    } else {
                                        if app.mention_popup_selected.is_some() {
                                            app.mention_popup_selected = None;
                                        } else if app.command_menu_selected.is_some() {
                                            app.command_menu_selected = None;
                                            if let Some(s) = app.active_session_mut() {
                                                s.input.clear();
                                                s.input_cursor = 0;
                                            }
                                        } else if app.mode_menu_selected.is_some() {
                                            app.mode_menu_selected = None;
                                        } else if app
                                            .active_session()
                                            .map_or(false, |s| !s.pending_images.is_empty())
                                        {
                                            if let Some(s) = app.active_session_mut() {
                                                s.pending_images.pop(); // LIFO
                                            }
                                        } else {
                                            if let Some(s) = app.active_session_mut() {
                                                s.input.clear();
                                                s.input_cursor = 0;
                                            }
                                        }
                                    }
                                }

                                (KeyCode::Enter, modifiers)
                                    if modifiers == KeyModifiers::CONTROL
                                        && app.modal.is_none()
                                        && app.startup_complete =>
                                {
                                    let text = app
                                        .active_session()
                                        .map(|s| s.input.trim().to_string())
                                        .unwrap_or_default();
                                    if text.is_empty() {
                                        continue;
                                    }
                                    let is_busy = app.status == AppStatus::Generating
                                        || app.status == AppStatus::WaitingApproval;
                                    let clean = strip_type_prefix(&text);
                                    if is_busy {
                                        if let Some(s) = app.active_session() {
                                            if let Some(tx) = &s.agent_host_tx {
                                                let _ = tx.send(HostMessage::Reminder { text: clean });
                                            }
                                        }
                                    } else {
                                        if let Some(s) = app.active_session_mut() {
                                            s.input = clean;
                                            s.input_cursor = s.input.len();
                                        }
                                        app.handle_submit().await;
                                    }
                                    if let Some(s) = app.active_session_mut() {
                                        s.input.clear();
                                        s.input_cursor = 0;
                                    }
                                }
                                (KeyCode::Enter, modifiers)
                                    if modifiers.contains(KeyModifiers::CONTROL)
                                        && modifiers.contains(KeyModifiers::SHIFT)
                                        && app.modal.is_none()
                                        && app.startup_complete =>
                                {
                                    let text = app
                                        .active_session()
                                        .map(|s| s.input.trim().to_string())
                                        .unwrap_or_default();
                                    if text.is_empty() {
                                        continue;
                                    }
                                    let clean = strip_type_prefix(&text);
                                    let steer_msg = format!(
                                        "[User has steered the task. This is a direction change, not an error.\n\
                                         Stop the current approach. New instruction follows.]\n{}",
                                        clean
                                    );
                                    let is_busy = app.status == AppStatus::Generating
                                        || app.status == AppStatus::WaitingApproval;
                                    if is_busy {
                                        if let Some(s) = app.active_session_mut() {
                                            if let Some(tx) = &s.agent_host_tx {
                                                let _ = tx.send(HostMessage::Cancel);
                                            }
                                            s.agent_host_tx = None;
                                            if let Some(f) = s.agent_run_active.take() {
                                                f.store(false, std::sync::atomic::Ordering::Relaxed);
                                            }
                                            s.streaming_response = None;
                                            s.pending_approvals.clear();
                                            s.suppress_next_empty_stream_warning = true;
                                        }
                                        app.status = AppStatus::Ready;
                                        app.command_queue.push(
                                            QueuedCommand::UserMessage(steer_msg),
                                            CommandPriority::Interrupt,
                                        );
                                    } else {
                                        if let Some(s) = app.active_session_mut() {
                                            s.input = steer_msg;
                                            s.input_cursor = s.input.len();
                                        }
                                        app.handle_submit().await;
                                    }
                                    if let Some(s) = app.active_session_mut() {
                                        s.input.clear();
                                        s.input_cursor = 0;
                                    }
                                }
                                (KeyCode::Enter, KeyModifiers::SHIFT) => {
                                    if app.modal.is_none() && app.startup_complete {
                                        if let Some(s) = app.active_session_mut() {
                                            s.input.insert(s.input_cursor, '\n');
                                            s.input_cursor += 1;
                                        }
                                    }
                                }
                                (KeyCode::Enter, KeyModifiers::NONE) => {
                                    if app.modal.is_some() && app.startup_complete {
                                        if let Some(AppModal::ImagePreview(ref path)) = app.modal.clone() {
                                            open_image_externally(path);
                                            continue;
                                        }
                                        if app.confirm_model_picker().await {
                                            continue;
                                        }
                                        if app.confirm_effort_picker() {
                                            continue;
                                        }
                                        if app.confirm_provider_picker().await {
                                            continue;
                                        }
                                        if app.confirm_session_picker().await {
                                            continue;
                                        }
                                        if app.confirm_mcp_action_picker().await {
                                            continue;
                                        }
                                        if app.confirm_mcp_registry_picker().await {
                                            continue;
                                        }
                                        if app.confirm_revert_picker() {
                                            continue;
                                        }
                                        if matches!(app.modal.as_ref(), Some(AppModal::AgentDeleteConfirm { .. })) {
                                            app.agent_delete_confirm();
                                            continue;
                                        }
                                        if matches!(app.modal.as_ref(), Some(AppModal::AgentNew(_))) {
                                            app.agent_new_save();
                                            continue;
                                        }
                                        if matches!(app.modal.as_ref(), Some(AppModal::AgentsList(_))) {
                                            // Enter on a selected profile is a no-op for now (edit
                                            // not yet implemented). Show the status hint.
                                            if let Some(AppModal::AgentsList(modal)) = app.modal.as_mut() {
                                                modal.status = Some(
                                                    "edit not implemented yet — use external editor".into(),
                                                );
                                            }
                                            continue;
                                        }
                                        if let Some(AppModal::SwarmSpawnApproval(m)) = app.modal.clone() {
                                            let tool_id = m.tool_id.clone();
                                            let session_id = m.session_id.clone();
                                            app.modal = None;
                                            if let Some(s) = app.sessions.get(&session_id) {
                                                if let Some(tx) = &s.agent_host_tx {
                                                    let _ = tx.send(HostMessage::ApproveTool { tool_id });
                                                }
                                            }
                                            continue;
                                        }
                                    } else if app.startup_complete {
                                        if app.mention_popup_selected.is_some() {
                                            app.accept_mention();
                                        } else if let Some(selected) = app.command_menu_selected {
                                            let filtered = app.filtered_commands();
                                            if let Some(&cmd_idx) = filtered.get(selected) {
                                                let cmd_name = COMMANDS[cmd_idx].0;
                                                app.execute_or_queue_command(format!("/{}", cmd_name));
                                            }
                                            if let Some(s) = app.active_session_mut() {
                                                s.input.clear();
                                                s.input_cursor = 0;
                                            }
                                            app.command_menu_selected = None;
                                        } else if let Some(selected) = app.mode_menu_selected {
                                            app.apply_mode_selection(selected);
                                        } else if app
                                            .active_session()
                                            .map_or(false, |s| s.pending_user_question.is_some())
                                        {
                                            app.submit_pending_user_answer();
                                        } else if app
                                            .active_session()
                                            .map_or(false, |s| !s.pending_approvals.is_empty())
                                        {
                                            if app.deny_input.is_some() {
                                                // Submit deny with optional reason
                                                let reason = app.deny_input.take().unwrap_or_default();
                                                app.deny_input_cursor = 0;
                                                app.deny_pending_tool().await;
                                                if !reason.is_empty() {
                                                    app.command_queue.push(
                                                        QueuedCommand::UserMessage(format!(
                                                            "No uses esa herramienta. {}",
                                                            reason
                                                        )),
                                                        CommandPriority::High,
                                                    );
                                                }

                                                // Abort current generation immediately so the queued rejection takes effect!
                                                if let Some(s) = app.active_session_mut() {
                                                    if let Some(tx) = &s.agent_host_tx {
                                                        let _ = tx.send(HostMessage::Cancel);
                                                    }
                                                    s.agent_host_tx = None;
                                                    if let Some(f) = s.agent_run_active.take() {
                                                        f.store(false, std::sync::atomic::Ordering::Relaxed);
                                                    }
                                                    s.streaming_response = None;
                                                    s.pending_approvals.clear();
                                                    s.suppress_next_empty_stream_warning = true;
                                                }
                                                app.status = AppStatus::Ready;
                                                app.push_system_message("Generación detenida por rechazo de herramienta. Redirigiendo orden...");
                                            } else {
                                                match app.approval_selected {
                                                    0 => {
                                                        app.approve_pending_tool();
                                                    }
                                                    1 => {
                                                        let tool_name =
                                                            app.active_session().and_then(|s| {
                                                                s.pending_approvals
                                                                    .first()
                                                                    .map(|a| a.tool_name.clone())
                                                            });
                                                        if let Some(tn) = tool_name {
                                                            if let Some(sess) = app.active_session_mut() {
                                                                sess.session_approved.insert(tn);
                                                            }
                                                        }
                                                        app.approve_pending_tool();
                                                    }
                                                    _ => {
                                                        // Open deny-with-reason input box
                                                        app.deny_input = Some(String::new());
                                                        app.deny_input_cursor = 0;
                                                    }
                                                }
                                            }
                                        } else if app
                                            .active_session()
                                            .map_or(true, |s| s.pending_approvals.is_empty())
                                        {
                                            let input_preview = app
                                                .active_session()
                                                .map(|s| s.input.chars().take(60).collect::<String>())
                                                .unwrap_or_default();
                                            tracing::info!(input = %input_preview, "Enter pressed → handle_submit");
                                            app.handle_submit().await;
                                        }
                                    }
                                }
                                (KeyCode::Delete, KeyModifiers::NONE) => {
                                    if app.disconnect_current_provider_picker_entry().await {
                                        continue;
                                    }
                                }
                                (KeyCode::Char('k' | 'K'), KeyModifiers::CONTROL) => {
                                    // Ctrl+K edits the API key of the selected provider.
                                    // Uses a modifier so bare letters stay free for the
                                    // filter field (every keystroke types into the filter).
                                    if app.begin_provider_picker_api_key_edit() {
                                        continue;
                                    }
                                }
                                (KeyCode::Char(c), KeyModifiers::NONE | KeyModifiers::SHIFT) => {
                                    if app.startup_complete {
                                        if let Some(AppModal::ImagePreview(ref path)) = app.modal.clone() {
                                            if c == 'o' || c == 'O' {
                                                open_image_externally(path);
                                            }
                                            continue;
                                        }
                                        // /revert confirmation step: 'y'/'Y' confirms, anything else
                                        // (besides Esc handled above) is swallowed so it doesn't leak
                                        // into the input field.
                                        let in_revert_confirm = matches!(
                                            app.modal.as_ref(),
                                            Some(AppModal::RevertPicker(m)) if m.confirming.is_some()
                                        );
                                        if in_revert_confirm {
                                            if c == 'y' || c == 'Y' {
                                                app.confirm_revert_picker();
                                            }
                                            continue;
                                        }
                                        if app.update_model_picker_filter(Some(c), false) {
                                            continue;
                                        }
                                        if app.update_effort_picker_filter(Some(c), false) {
                                            continue;
                                        }
                                        if app.update_provider_picker_filter(Some(c), false) {
                                            continue;
                                        }
                                        if app.update_session_picker_filter(Some(c), false) {
                                            continue;
                                        }
                                        if app.update_mcp_picker_filter(Some(c), false) {
                                            continue;
                                        }
                                        // Swallow stray chars when revert picker (list) is open.
                                        if matches!(app.modal.as_ref(), Some(AppModal::RevertPicker(_))) {
                                            continue;
                                        }
                                        // Agents delete confirmation: Y/y confirm, anything else
                                        // (Esc handled separately) cancels back to the list.
                                        if matches!(
                                            app.modal.as_ref(),
                                            Some(AppModal::AgentDeleteConfirm { .. })
                                        ) {
                                            if c == 'y' || c == 'Y' {
                                                app.agent_delete_confirm();
                                            } else if c == 'n' || c == 'N' {
                                                app.agent_delete_cancel();
                                            }
                                            continue;
                                        }
                                        // Agents list: route action keys.
                                        if matches!(app.modal.as_ref(), Some(AppModal::AgentsList(_))) {
                                            app.agents_list_action(c);
                                            continue;
                                        }
                                        // Agents new: route chars into the focused field.
                                        if matches!(app.modal.as_ref(), Some(AppModal::AgentNew(_))) {
                                            app.agent_new_type_char(c);
                                            continue;
                                        }
                                    }
                                    if app.modal.is_none() && app.startup_complete {
                                        // Route characters to deny input box when active
                                        if app.deny_input.is_some() {
                                            if let Some(ref mut di) = app.deny_input {
                                                di.insert(app.deny_input_cursor, c);
                                                app.deny_input_cursor += c.len_utf8();
                                            }
                                            continue;
                                        }
                                        if let Some(question) = app
                                            .active_session_mut()
                                            .and_then(|s| s.pending_user_question.as_mut())
                                        {
                                            let freeform_idx = question.options.len(); // virtual index
                                            let total =
                                                freeform_idx + if question.allow_freeform { 1 } else { 0 };
                                            let is_freeform_sel = question.allow_freeform
                                                && question.selected_option == Some(freeform_idx);
                                            if is_freeform_sel {
                                                // Type into the dedicated freeform buffer
                                                question.freeform_input.insert(question.freeform_cursor, c);
                                                question.freeform_cursor += c.len_utf8();
                                            } else if let Some(n) = c.to_digit(10).map(|n| n as usize) {
                                                // 1-9 shortcut to jump to an option
                                                if n >= 1 && n <= total {
                                                    question.selected_option = Some(n - 1);
                                                }
                                            }
                                            // Always consume — never let keystrokes leak to main input
                                            continue;
                                        }
                                        // While an approval is pending, block ALL chars from
                                        // reaching the main input — deny_input routing is already
                                        // handled above, so we only arrive here for non-deny chars.
                                        if app
                                            .active_session()
                                            .map_or(false, |s| !s.pending_approvals.is_empty())
                                        {
                                            match c {
                                                '1' => {
                                                    app.approval_selected = 0;
                                                    app.approve_pending_tool();
                                                }
                                                '2' => {
                                                    app.approval_selected = 1;
                                                    let tool_name = app.active_session().and_then(|s| {
                                                        s.pending_approvals
                                                            .first()
                                                            .map(|a| a.tool_name.clone())
                                                    });
                                                    if let Some(tn) = tool_name {
                                                        if let Some(sess) = app.active_session_mut() {
                                                            sess.session_approved.insert(tn);
                                                        }
                                                    }
                                                    app.approve_pending_tool();
                                                }
                                                '3' => {
                                                    app.approval_selected = 2;
                                                    app.deny_input = Some(String::new());
                                                    app.deny_input_cursor = 0;
                                                }
                                                _ => {}
                                            }
                                            continue; // never fall through to main input
                                        }
                                        app.delete_input_selection();
                                        if let Some(s) = app.active_session_mut() {
                                            s.input.insert(s.input_cursor, c);
                                            s.input_cursor += c.len_utf8();
                                        }
                                        app.refresh_command_menu();
                                        // Open / update @ mention popup
                                        if c == '@' && app.command_menu_selected.is_none() {
                                            app.build_file_index();
                                            let mentions = app.filtered_mentions();
                                            app.mention_popup_selected =
                                                if mentions.is_empty() { None } else { Some(0) };
                                        } else if app.mention_popup_selected.is_some() {
                                            let input = app
                                                .active_session()
                                                .map_or(String::new(), |s| s.input.clone());
                                            if !input.contains('@') {
                                                app.mention_popup_selected = None;
                                            } else {
                                                let mentions = app.filtered_mentions();
                                                if mentions.is_empty() {
                                                    app.mention_popup_selected = None;
                                                } else {
                                                    let sel = app.mention_popup_selected.unwrap();
                                                    if sel >= mentions.len() {
                                                        app.mention_popup_selected =
                                                            Some(mentions.len() - 1);
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                                // Ctrl+Backspace — most terminals send \x08 as KeyCode::Char('h')+CONTROL
                                // Match both forms to handle all terminals correctly.
                                (KeyCode::Backspace, modifiers)
                                    if modifiers.contains(KeyModifiers::CONTROL) =>
                                {
                                    word_delete_left(&mut app);
                                }
                                (KeyCode::Char('h'), modifiers)
                                    if modifiers.contains(KeyModifiers::CONTROL)
                                        && !modifiers.contains(KeyModifiers::SHIFT)
                                        && app.modal.is_none() =>
                                {
                                    word_delete_left(&mut app);
                                }
                                (KeyCode::Backspace, _) => {
                                    if app.agent_new_backspace() {
                                        continue;
                                    }
                                    if app.update_model_picker_filter(None, true) {
                                        continue;
                                    }
                                    if app.update_effort_picker_filter(None, true) {
                                        continue;
                                    }
                                    if app.update_provider_picker_filter(None, true) {
                                        continue;
                                    }
                                    if app.update_session_picker_filter(None, true) {
                                        continue;
                                    }
                                    if app.update_mcp_picker_filter(None, true) {
                                        continue;
                                    }
                                    if app.modal.is_none() && app.deny_input.is_some() {
                                        if app.deny_input_cursor > 0 {
                                            if let Some(ref mut di) = app.deny_input {
                                                let new_cur = prev_char_boundary(di, app.deny_input_cursor);
                                                di.remove(new_cur);
                                                app.deny_input_cursor = new_cur;
                                            }
                                        }
                                        continue;
                                    }
                                    // Backspace inside ask_user freeform field
                                    if app.modal.is_none() {
                                        if let Some(question) = app
                                            .active_session_mut()
                                            .and_then(|s| s.pending_user_question.as_mut())
                                        {
                                            let freeform_idx = question.options.len();
                                            let is_freeform_sel = question.allow_freeform
                                                && question.selected_option == Some(freeform_idx);
                                            if is_freeform_sel && question.freeform_cursor > 0 {
                                                let new_cur = prev_char_boundary(
                                                    &question.freeform_input,
                                                    question.freeform_cursor,
                                                );
                                                question.freeform_input.remove(new_cur);
                                                question.freeform_cursor = new_cur;
                                            }
                                            continue; // block s.input backspace while question is active
                                        }
                                    }
                                    if app.modal.is_none() && app.delete_input_selection() {
                                        continue;
                                    }
                                    let modal_none = app.modal.is_none();
                                    if let Some(s) = app.active_session_mut() {
                                        if modal_none && s.input_cursor > 0 {
                                            let new_cur = prev_char_boundary(&s.input, s.input_cursor);
                                            s.input.remove(new_cur);
                                            s.input_cursor = new_cur;
                                        }
                                    }
                                    if modal_none {
                                        app.refresh_command_menu();
                                        // Update mention popup on backspace
                                        if app.mention_popup_selected.is_some() {
                                            let input = app
                                                .active_session()
                                                .map_or(String::new(), |s| s.input.clone());
                                            if !input.contains('@') || app.filtered_mentions().is_empty() {
                                                app.mention_popup_selected = None;
                                            }
                                        }
                                    }
                                }
                                (KeyCode::Delete, modifiers)
                                    if modifiers.contains(KeyModifiers::CONTROL) && app.modal.is_none() =>
                                {
                                    if app.deny_input.is_some() {
                                        if let Some(ref mut di) = app.deny_input {
                                            let end = next_word_boundary(di, app.deny_input_cursor);
                                            delete_range(di, app.deny_input_cursor, end);
                                        }
                                        continue;
                                    }
                                    if app.delete_input_selection() {
                                        continue;
                                    }
                                    if let Some(s) = app.active_session_mut() {
                                        if s.input_cursor < s.input.len() {
                                            let end = next_word_boundary(&s.input, s.input_cursor);
                                            delete_range(&mut s.input, s.input_cursor, end);
                                        }
                                    }
                                    app.push_undo();
                                    app.refresh_command_menu();
                                }
                                (KeyCode::Delete, _) if app.modal.is_none() => {
                                    if app.deny_input.is_some() {
                                        if let Some(ref mut di) = app.deny_input {
                                            if app.deny_input_cursor < di.len() {
                                                let end = next_char_boundary(di, app.deny_input_cursor);
                                                di.drain(app.deny_input_cursor..end);
                                            }
                                        }
                                        continue;
                                    }
                                    let modal_none = app.modal.is_none();
                                    if let Some(s) = app.active_session_mut() {
                                        if modal_none && s.input_cursor < s.input.len() {
                                            let end = next_char_boundary(&s.input, s.input_cursor);
                                            s.input.drain(s.input_cursor..end);
                                        }
                                    }
                                    if modal_none {
                                        app.refresh_command_menu();
                                    }
                                }
                                (KeyCode::Char('w'), modifiers)
                                    if modifiers.contains(KeyModifiers::CONTROL) && app.modal.is_none() =>
                                {
                                    if app.delete_input_selection() {
                                        continue;
                                    }
                                    if let Some(s) = app.active_session_mut() {
                                        if s.input_cursor > 0 {
                                            let start = previous_word_boundary(&s.input, s.input_cursor);
                                            delete_range(&mut s.input, start, s.input_cursor);
                                            s.input_cursor = start;
                                        }
                                    }
                                    app.push_undo();
                                    app.refresh_command_menu();
                                }
                                (KeyCode::Left, modifiers)
                                    if app.modal.is_none()
                                        && app.deny_input.is_some()
                                        && modifiers.contains(KeyModifiers::CONTROL) =>
                                {
                                    if let Some(ref di) = app.deny_input {
                                        app.deny_input_cursor =
                                            previous_word_boundary(di, app.deny_input_cursor);
                                    }
                                }
                                (KeyCode::Left, KeyModifiers::NONE)
                                    if app.modal.is_none() && app.deny_input.is_some() =>
                                {
                                    if let Some(ref di) = app.deny_input {
                                        app.deny_input_cursor =
                                            prev_char_boundary(di, app.deny_input_cursor);
                                    }
                                }
                                (KeyCode::Left, modifiers)
                                    if app.modal.is_none()
                                        && app.deny_input.is_none()
                                        && modifiers.contains(KeyModifiers::CONTROL) =>
                                {
                                    let input = app
                                        .active_session()
                                        .map_or(String::new(), |s| s.input.clone());
                                    let cursor = app.active_session().map_or(0, |s| s.input_cursor);
                                    let new_cursor = previous_word_boundary(&input, cursor);
                                    app.set_input_cursor(
                                        new_cursor,
                                        modifiers.contains(KeyModifiers::SHIFT),
                                    );
                                }
                                (KeyCode::Left, modifiers)
                                    if app.modal.is_none()
                                        && app.deny_input.is_none()
                                        && modifiers.contains(KeyModifiers::SHIFT) =>
                                {
                                    let input = app
                                        .active_session()
                                        .map_or(String::new(), |s| s.input.clone());
                                    let cursor = app.active_session().map_or(0, |s| s.input_cursor);
                                    let new_cursor = prev_char_boundary(&input, cursor);
                                    app.set_input_cursor(new_cursor, true);
                                }
                                (KeyCode::Left, KeyModifiers::NONE) => {
                                    if app.agent_new_cycle_dropdown(-1) {
                                        continue;
                                    }
                                    if app.modal.is_none() {
                                        let input = app
                                            .active_session()
                                            .map_or(String::new(), |s| s.input.clone());
                                        let cursor = app.active_session().map_or(0, |s| s.input_cursor);
                                        let new_cursor = prev_char_boundary(&input, cursor);
                                        app.set_input_cursor(new_cursor, false);
                                    }
                                }
                                (KeyCode::Tab | KeyCode::BackTab, modifiers) => {
                                    let shift_tab = modifiers.contains(KeyModifiers::SHIFT)
                                        || matches!(key.code, KeyCode::BackTab);
                                    // Cycle agent form fields if AgentNew modal is open.
                                    if app.agent_new_cycle_field(shift_tab) {
                                        continue;
                                    }
                                    // Toggle show/hide API key when in api_key_step
                                    if app.toggle_api_key_visibility() {
                                        continue;
                                    }
                                    if app.move_model_picker_selection(
                                        if shift_tab {
                                            -1
                                        } else {
                                            1
                                        },
                                    ) {
                                        continue;
                                    }
                                    if app.move_effort_picker_selection(if shift_tab { -1 } else { 1 })
                                    {
                                        continue;
                                    }
                                    if app.move_provider_picker_selection(
                                        if shift_tab {
                                            -1
                                        } else {
                                            1
                                        },
                                    ) {
                                        continue;
                                    }
                                    if app.move_session_picker_selection(
                                        if shift_tab {
                                            -1
                                        } else {
                                            1
                                        },
                                    ) {
                                        continue;
                                    }
                                    if app.move_revert_picker_selection(
                                        if shift_tab {
                                            -1
                                        } else {
                                            1
                                        },
                                    ) {
                                        continue;
                                    }
                                    if app.move_mcp_picker_selection(
                                        if shift_tab {
                                            -1
                                        } else {
                                            1
                                        },
                                    ) {
                                        continue;
                                    }
                                    // Complete selected slash command into the input field (keeps args editable)
                                    if let Some(sel) = app.command_menu_selected {
                                        let filtered = app.filtered_commands();
                                        if let Some(&cmd_idx) = filtered.get(sel) {
                                            let cmd_name = COMMANDS[cmd_idx].0;
                                            if let Some(s) = app.active_session_mut() {
                                                s.input = format!("/{} ", cmd_name);
                                                s.input_cursor = s.input.len();
                                            }
                                            app.command_menu_selected = None;
                                        }
                                    }
                                    if app.has_subagents() {
                                        match &app.sub_agent_view.clone() {
                                            SubAgentView::SubAgents => {
                                                if shift_tab {
                                                    // Shift+Tab in SubAgents → enter SubAgentFull cycling
                                                    let ids = app.sub_agents_ordered();
                                                    if let Some(first) = ids.into_iter().next() {
                                                        app.sub_agent_focus = Some(first.clone());
                                                        app.active_session_id = Some(first.clone());
                                                        app.sub_agent_view = SubAgentView::SubAgentFull(first);
                                                    }
                                                } else {
                                                    // Tab → move focus to next panel in grid
                                                    let ids = app.sub_agents_ordered();
                                                    if !ids.is_empty() {
                                                        let current = app.sub_agent_focus.as_deref().unwrap_or("");
                                                        let pos = ids.iter().position(|id| id == current).unwrap_or(0);
                                                        let next = (pos + 1) % ids.len();
                                                        app.sub_agent_focus = ids.get(next).cloned();
                                                        app.active_session_id = ids.get(next).cloned();
                                                    }
                                                }
                                            }
                                            SubAgentView::SubAgentFull(current_id) => {
                                                if shift_tab {
                                                    // Shift+Tab → cycle to next SubAgentFull, or back to SubAgents
                                                    let ids = app.sub_agents_ordered();
                                                    let current_id = current_id.clone();
                                                    let pos = ids.iter().position(|id| *id == current_id).unwrap_or(0);
                                                    let next = pos + 1;
                                                    if next >= ids.len() {
                                                        // wrapped past end → back to grid
                                                        app.sub_agent_focus = Some(current_id);
                                                        app.sub_agent_view = SubAgentView::SubAgents;
                                                    } else {
                                                        let next_id = ids[next].clone();
                                                        app.sub_agent_focus = Some(next_id.clone());
                                                        app.active_session_id = Some(next_id.clone());
                                                        app.sub_agent_view = SubAgentView::SubAgentFull(next_id);
                                                    }
                                                }
                                                // Tab without shift does nothing in SubAgentFull
                                            }
                                            SubAgentView::Coordinator => {
                                                // Legacy swarm Tab behavior
                                                let all_ids: Vec<String> = {
                                                    let mut ids: Vec<String> = vec![];
                                                    if let Some(ref coord) = app.swarm_coordinator_id {
                                                        ids.push(coord.clone());
                                                    }
                                                    ids.extend(
                                                        app.sessions
                                                            .keys()
                                                            .filter(|id| Some(*id) != app.swarm_coordinator_id.as_ref())
                                                            .cloned(),
                                                    );
                                                    ids
                                                };
                                                if let Some(active) = &app.active_session_id.clone() {
                                                    let current_pos = all_ids.iter().position(|id| id == active).unwrap_or(0);
                                                    let next_pos = (current_pos + 1) % all_ids.len();
                                                    app.active_session_id = all_ids.get(next_pos).cloned();
                                                }
                                            }
                                        }
                                    }
                                }
                                (KeyCode::Right, modifiers)
                                    if app.modal.is_none()
                                        && app.deny_input.is_some()
                                        && modifiers.contains(KeyModifiers::CONTROL) =>
                                {
                                    if let Some(ref di) = app.deny_input {
                                        app.deny_input_cursor =
                                            next_word_boundary(di, app.deny_input_cursor);
                                    }
                                }
                                (KeyCode::Right, KeyModifiers::NONE)
                                    if app.modal.is_none() && app.deny_input.is_some() =>
                                {
                                    if let Some(ref di) = app.deny_input {
                                        app.deny_input_cursor =
                                            next_char_boundary(di, app.deny_input_cursor);
                                    }
                                }
                                (KeyCode::Right, modifiers)
                                    if app.modal.is_none()
                                        && app.deny_input.is_none()
                                        && modifiers.contains(KeyModifiers::CONTROL) =>
                                {
                                    let input = app
                                        .active_session()
                                        .map_or(String::new(), |s| s.input.clone());
                                    let cursor = app.active_session().map_or(0, |s| s.input_cursor);
                                    let new_cursor = next_word_boundary(&input, cursor);
                                    app.set_input_cursor(
                                        new_cursor,
                                        modifiers.contains(KeyModifiers::SHIFT),
                                    );
                                }
                                (KeyCode::Right, modifiers)
                                    if app.modal.is_none()
                                        && app.deny_input.is_none()
                                        && modifiers.contains(KeyModifiers::SHIFT) =>
                                {
                                    let input = app
                                        .active_session()
                                        .map_or(String::new(), |s| s.input.clone());
                                    let cursor = app.active_session().map_or(0, |s| s.input_cursor);
                                    let new_cursor = next_char_boundary(&input, cursor);
                                    app.set_input_cursor(new_cursor, true);
                                }
                                (KeyCode::Right, KeyModifiers::NONE) => {
                                    if app.agent_new_cycle_dropdown(1) {
                                        continue;
                                    }
                                    if app.modal.is_none() {
                                        let input = app
                                            .active_session()
                                            .map_or(String::new(), |s| s.input.clone());
                                        let cursor = app.active_session().map_or(0, |s| s.input_cursor);
                                        // If command menu open and cursor is already at end → autocomplete (like Tab)
                                        if app.command_menu_selected.is_some() && cursor == input.len() {
                                            let filtered = app.filtered_commands();
                                            let sel = app.command_menu_selected.unwrap_or(0);
                                            if let Some(&cmd_idx) = filtered.get(sel) {
                                                let cmd_name = COMMANDS[cmd_idx].0;
                                                if let Some(s) = app.active_session_mut() {
                                                    s.input = format!("/{} ", cmd_name);
                                                    s.input_cursor = s.input.len();
                                                }
                                                app.command_menu_selected = None;
                                            }
                                        } else {
                                            let new_cursor = next_char_boundary(&input, cursor);
                                            app.set_input_cursor(new_cursor, false);
                                        }
                                    }
                                }
                                (KeyCode::Home, modifiers)
                                    if app.modal.is_none() && app.deny_input.is_none() =>
                                {
                                    app.set_input_cursor(0, modifiers.contains(KeyModifiers::SHIFT));
                                }
                                (KeyCode::End, modifiers)
                                    if app.modal.is_none() && app.deny_input.is_none() =>
                                {
                                    let input_len = app.active_session().map_or(0, |s| s.input.len());
                                    app.set_input_cursor(
                                        input_len,
                                        modifiers.contains(KeyModifiers::SHIFT),
                                    );
                                }
                                (KeyCode::Up, _) => {
                                    if app.move_model_picker_selection(-1) {
                                        continue;
                                    } else if app.move_effort_picker_selection(-1) {
                                        continue;
                                    } else if app.move_provider_picker_selection(-1) {
                                        continue;
                                    } else if app.move_session_picker_selection(-1) {
                                        continue;
                                    } else if app.move_mcp_picker_selection(-1) {
                                        continue;
                                    } else if app.move_revert_picker_selection(-1) {
                                        continue;
                                    } else if app.move_agents_list_selection(-1) {
                                        continue;
                                    } else if app.mention_popup_selected.is_some() {
                                        let mentions = app.filtered_mentions();
                                        if !mentions.is_empty() {
                                            let cur = app.mention_popup_selected.unwrap_or(0);
                                            app.mention_popup_selected = Some(if cur == 0 {
                                                mentions.len() - 1
                                            } else {
                                                cur - 1
                                            });
                                        }
                                    } else if app.command_menu_selected.is_some() {
                                        let filtered = app.filtered_commands();
                                        if !filtered.is_empty() {
                                            let cur = app.command_menu_selected.unwrap_or(0);
                                            app.command_menu_selected = Some(if cur == 0 {
                                                filtered.len() - 1
                                            } else {
                                                cur - 1
                                            });
                                        }
                                    } else if app.mode_menu_selected.is_some() {
                                        let cur = app.mode_menu_selected.unwrap_or(0);
                                        let mode_count = 5;
                                        app.mode_menu_selected =
                                            Some(if cur == 0 { mode_count - 1 } else { cur - 1 });
                                    } else if let Some(question) = app
                                        .active_session_mut()
                                        .and_then(|s| s.pending_user_question.as_mut())
                                    {
                                        let total = question.options.len()
                                            + if question.allow_freeform { 1 } else { 0 };
                                        if total > 0 {
                                            let cur = question.selected_option.unwrap_or(0);
                                            question.selected_option =
                                                Some(if cur == 0 { total - 1 } else { cur - 1 });
                                        }
                                    } else if app
                                        .active_session()
                                        .map_or(false, |s| !s.pending_approvals.is_empty())
                                        && app.deny_input.is_none()
                                    {
                                        // Navigate approval options
                                        app.approval_selected = if app.approval_selected == 0 {
                                            2
                                        } else {
                                            app.approval_selected - 1
                                        };
                                    } else if app.move_input_cursor_vertical(-1) {
                                        app.scroll_to_bottom();
                                    } else {
                                        let at_start =
                                            app.active_session().map_or(false, |s| s.input_cursor == 0);
                                        if !at_start || !app.history_prev() {
                                            app.scroll_up();
                                        }
                                    }
                                }
                                (KeyCode::PageUp, _) => {
                                    app.scroll_up_by(if app.modal.is_some() {
                                        app.modal_scroll_step().saturating_mul(2)
                                    } else {
                                        app.page_scroll_step()
                                    });
                                }
                                (KeyCode::Down, _) => {
                                    if app.move_model_picker_selection(1) {
                                        continue;
                                    } else if app.move_effort_picker_selection(1) {
                                        continue;
                                    } else if app.move_provider_picker_selection(1) {
                                        continue;
                                    } else if app.move_session_picker_selection(1) {
                                        continue;
                                    } else if app.move_mcp_picker_selection(1) {
                                        continue;
                                    } else if app.move_revert_picker_selection(1) {
                                        continue;
                                    } else if app.move_agents_list_selection(1) {
                                        continue;
                                    } else if app.mention_popup_selected.is_some() {
                                        let mentions = app.filtered_mentions();
                                        if !mentions.is_empty() {
                                            let cur = app.mention_popup_selected.unwrap_or(0);
                                            app.mention_popup_selected = Some((cur + 1) % mentions.len());
                                        }
                                    } else if app.command_menu_selected.is_some() {
                                        let filtered = app.filtered_commands();
                                        if !filtered.is_empty() {
                                            let cur = app.command_menu_selected.unwrap_or(0);
                                            app.command_menu_selected = Some((cur + 1) % filtered.len());
                                        }
                                    } else if app.mode_menu_selected.is_some() {
                                        let cur = app.mode_menu_selected.unwrap_or(0);
                                        let mode_count = 5;
                                        app.mode_menu_selected = Some((cur + 1) % mode_count);
                                    } else if let Some(question) = app
                                        .active_session_mut()
                                        .and_then(|s| s.pending_user_question.as_mut())
                                    {
                                        let total = question.options.len()
                                            + if question.allow_freeform { 1 } else { 0 };
                                        if total > 0 {
                                            let cur = question.selected_option.unwrap_or(0);
                                            question.selected_option = Some((cur + 1) % total);
                                        }
                                    } else if app
                                        .active_session()
                                        .map_or(false, |s| !s.pending_approvals.is_empty())
                                        && app.deny_input.is_none()
                                    {
                                        // Navigate approval options
                                        app.approval_selected = (app.approval_selected + 1) % 3;
                                    } else if app.move_input_cursor_vertical(1) {
                                        app.scroll_to_bottom();
                                    } else {
                                        let at_end = app
                                            .active_session()
                                            .map_or(false, |s| s.input_cursor == s.input.len());
                                        if !at_end || !app.history_next() {
                                            app.scroll_down();
                                        }
                                    }
                                }
                                (KeyCode::PageDown, _) => {
                                    app.scroll_down_by(if app.modal.is_some() {
                                        app.modal_scroll_step().saturating_mul(2)
                                    } else {
                                        app.page_scroll_step()
                                    });
                                }
                                // Ctrl+Shift+N = new session
                                (KeyCode::Char('N'), modifiers)
                                    if modifiers.contains(KeyModifiers::CONTROL)
                                        && modifiers.contains(KeyModifiers::SHIFT)
                                        && app.modal.is_none() =>
                                {
                                    app.new_session();
                                }
                                // Alt+1 through Alt+9 = switch to session N (0-indexed)
                                (KeyCode::Char(c), modifiers)
                                    if modifiers.contains(KeyModifiers::ALT)
                                        && c.is_ascii_digit()
                                        && app.modal.is_none() =>
                                {
                                    if let Some(n) = c.to_digit(10) {
                                        app.switch_to_session((n as usize).saturating_sub(1));
                                    }
                                }
                                // Alt+W — toggle between Coordinator and SubAgents view
                                (KeyCode::Char('w'), modifiers)
                                    if modifiers.contains(KeyModifiers::ALT)
                                        && app.modal.is_none()
                                        && app.has_subagents() =>
                                {
                                    app.sub_agent_view = match &app.sub_agent_view {
                                        SubAgentView::Coordinator => {
                                            // Focus first sub-agent when entering grid
                                            let first = app.sub_agents_ordered().into_iter().next();
                                            app.sub_agent_focus = first.clone();
                                            if let Some(first) = first {
                                                app.active_session_id = Some(first);
                                            }
                                            SubAgentView::SubAgents
                                        }
                                        _ => {
                                            app.return_to_sub_agent_parent();
                                            SubAgentView::Coordinator
                                        }
                                    };
                                }
                                _ => {}
                            }
                        }
                        Event::Paste(text) => {
                            if app.startup_complete {
                                let in_api_key_step = matches!(
                                    app.modal.as_ref(),
                                    Some(AppModal::ProviderPicker(m)) if m.api_key_step.is_some()
                                );
                                if in_api_key_step {
                                    if let Some(AppModal::ProviderPicker(modal)) = app.modal.as_mut() {
                                        if let Some(ref mut step) = modal.api_key_step {
                                            step.input.insert_str(step.cursor, &text);
                                            step.cursor += text.len();
                                        }
                                    }
                                } else if app.modal.is_none() {
                                    // Check clipboard for image first — if found, attach it and
                                    // discard the text (which would be binary garbage from the terminal)
                                    if let Ok(path) = attach_image(None) {
                                        if let Some(s) = app.active_session_mut() {
                                            s.pending_images
                                                .push(blazer_common::llm::ImageAttachment::from_path(path));
                                        }
                                    } else {
                                        app.push_undo();
                                        app.insert_text_at_cursor(&text);
                                    }
                                }
                            }
                        }
                        Event::Mouse(mouse) => match mouse.kind {
                            MouseEventKind::ScrollUp => app.scroll_up(),
                            MouseEventKind::ScrollDown => app.scroll_down(),
                            MouseEventKind::Down(crossterm::event::MouseButton::Left) => {
                                if app.modal.is_none() {
                                    app.mouse_dragged = false;
                                    if app.selectable_chat_area.map_or(false, |area| {
                                        mouse.column >= area.x
                                            && mouse.column < area.x + area.width
                                            && mouse.row >= area.y
                                            && mouse.row < area.y + area.height
                                    }) {
                                        app.selection_anchor = Some((mouse.column, mouse.row));
                                        app.selection_focus = Some((mouse.column, mouse.row));
                                        app.selection_text.clear();
                                    } else {
                                        app.clear_selection();
                                    }
                                }
                            }
                            MouseEventKind::Drag(crossterm::event::MouseButton::Left) => {
                                if let Some(area) = app.selectable_chat_area {
                                    if app.selection_anchor.is_some() && area.width > 0 && area.height > 0 {
                                        let clamped_col = mouse
                                            .column
                                            .clamp(area.x, area.x + area.width.saturating_sub(1));
                                        let clamped_row = mouse
                                            .row
                                            .clamp(area.y, area.y + area.height.saturating_sub(1));
                                        app.selection_focus = Some((clamped_col, clamped_row));
                                        app.mouse_dragged = true;

                                        // Edge-scroll: if dragging near top/bottom of chat area, scroll
                                        const EDGE_ROWS: u16 = 3;
                                        if mouse.row <= area.y + EDGE_ROWS {
                                            app.scroll_up_by(1);
                                        } else if mouse.row
                                            >= area.y + area.height.saturating_sub(EDGE_ROWS + 1)
                                        {
                                            app.scroll_down_by(1);
                                        }
                                    }
                                }
                            }
                            MouseEventKind::Up(crossterm::event::MouseButton::Left) => {
                                if app.mouse_dragged {
                                    if app.selection_anchor != app.selection_focus {
                                        app.pending_selection_copy = true;
                                    } else {
                                        app.clear_selection();
                                    }
                                } else {
                                    app.clear_selection();
                                    app.handle_click(mouse.column, mouse.row);
                                }
                                app.mouse_dragged = false;
                            }
                            _ => {}
                        },
                        Event::FocusGained => {
                            app.terminal_focused = true;
                        }
                        Event::FocusLost => {
                            app.terminal_focused = false;
                        }
                        _ => {}
                    }
                }
            }
            _ = tokio::time::sleep(timeout_duration) => {}
        }
    }
}

fn open_image_externally(path: &str) {
    #[cfg(target_os = "linux")]
    let program = "xdg-open";
    #[cfg(target_os = "macos")]
    let program = "open";
    #[cfg(target_os = "windows")]
    let program = "start";

    let mut cmd = std::process::Command::new(program);
    #[cfg(target_os = "windows")]
    {
        cmd.args(["", path]);
    }
    #[cfg(not(target_os = "windows"))]
    {
        cmd.arg(path);
    }
    let _ = cmd.spawn();
}

#[cfg(test)]
mod server_attachment_tests {
    use crate::tui::image_utils::images_to_data_urls_sync;

    #[test]
    fn image_to_data_url_png() {
        let bytes = b"\x89PNG\r\n\x1a\n\x00\x00\x00";
        let result = images_to_data_urls_sync(&[("/tmp/test.png", bytes)]);
        assert_eq!(result.len(), 1);
        assert!(result[0].starts_with("data:image/png;name=test.png;base64,"));
    }
}

#[cfg(test)]
mod memory_manifest_tests {
    #[test]
    fn build_local_host_manifest_json_has_memory_and_attachments_sections() {
        let manifest = super::build_local_host_manifest(
            std::path::Path::new("/tmp/workspace"),
            std::path::Path::new("/tmp/global_memory"),
            std::path::Path::new("/tmp/sessions"),
            "session-123",
            &[blazer_common::llm::ImageAttachment::from_path(
                "/tmp/screen.png",
            )],
            true,
        );
        let v: serde_json::Value = serde_json::from_str(&manifest).unwrap();
        assert!(v.get("memory").is_some());
        assert!(v.get("attachments").is_some());
        assert_eq!(v["attachments"]["currentTurnCount"].as_u64().unwrap(), 1);
        assert!(v["multimodal"]["nativeVisionInput"].as_bool().unwrap());
        let tool_ids = v["tools"]["available"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|entry| entry["id"].as_str())
            .collect::<Vec<_>>();
        assert!(tool_ids.contains(&"host_capabilities"));
        assert!(!tool_ids.contains(&"image_analysis"));
        assert!(!tool_ids.contains(&"canvas"));
        assert!(!tool_ids.contains(&"canvas_edit"));
        // Workspace memory must be in the centralised blazer workspaces dir,
        // NOT inside the project directory.
        let ws_path = v["memory"]["workspace"].as_str().unwrap();
        assert!(
            !ws_path.contains("/tmp/workspace"),
            "workspace memory must not live inside the project dir"
        );
        assert!(
            ws_path.ends_with("/memory"),
            "workspace memory path must end with /memory"
        );
        assert_eq!(
            v["memory"]["global"].as_str().unwrap(),
            "/tmp/global_memory"
        );
    }
}
