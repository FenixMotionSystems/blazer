pub mod utils;
pub use self::utils::*;

pub mod models;
pub use self::models::*;

pub mod modals;
pub use self::modals::*;

pub mod session_state;

pub mod render;

pub mod chrome;
pub mod messages;
pub mod theme;
pub mod tools_ui;
mod app_scroll;
mod app_undo_redo;
mod config_paths;
mod clipboard;
mod image_utils;
mod text_utils;

use crate::tui::messages::{truncate_display_text, wrap_char_ranges};
use crate::tui::render::utils::generate_mock_side_by_side;
use crate::tui::theme::Theme;
use crate::tui::tools_ui::{DiffLine, DiffType, ToolModal};
use config_paths::{find_client_config_path, find_server_config_path};
use clipboard::{clipboard_has_image, try_copy_to_clipboard, try_paste_from_clipboard};
use image_utils::{images_to_data_urls_sync, pending_images_to_data_urls, is_image_path};
use text_utils::{agent_message_kind, compact_token_count, delete_range, next_char_boundary, next_word_boundary, prev_char_boundary, previous_word_boundary};
use anyhow::Result;
use codex_common::llm::{
    create_provider, fetch_openai_compat_models, load_direct_provider_catalog,
    resolve_direct_provider, valid_efforts_for_provider, ChatInput, ChatMessage as LlmChatMessage,
    ProviderConfig, ProviderKind, StreamEvent, DIRECT_PROVIDER_PRESETS,
};
use codex_common::ClientSurface;
use codex_common::{
    auth_lookup_namespaces, remove_provider_credential, resolve_provider_api_key,
    store_provider_api_key,
};
use codex_common::{
    build_memory_prompt_with_roots, build_system_prompt_with_workspace, ChatMessage, ClientMessage,
    MemoryRoot, MemoryScope, MessageRole, PromptExecutionMode, PromptProfile, PromptWorkload,
    ServerMessage, Session, ToolExecution, ToolExecutionResult, ToolMetadata, ToolPermissions,
    ToolStatus, ToolType,
};
use codex_common::{expand_env_placeholders, load_dotenv_for_path};
use codex_core::{
    blazer_sessions_dir_for_project, build_away_summary, build_tool_definitions,
    compute_context_window_metrics, estimate_context_window_tokens, estimate_conversation_tokens,
    latest_assistant_token_usage, load_entries_from_path,
    load_protocol_session as load_local_protocol_session, now_ts, parse_compaction_output,
    prompt_tools_from_host_manifest, session_file_path, Agent, AgentBuilder, AgentMessage,
    CommandPriority, CommandQueue, HostMessage, PermissionMode, QueuedCommand, SessionEntry,
    SessionIndexEntry, SessionStore, ToolResult as CoreToolResult, WorkspaceChangeHook,
    AWAY_SUMMARY_PREFIX, COMPACTION_PROMPT, DEFAULT_AUTO_COMPACT_THRESHOLD_PCT,
};
use codex_core::lsp::hook::LspDiagnosticsHook;
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers, MouseEventKind};
use futures::{SinkExt, StreamExt};
use ratatui::{backend::Backend, layout::Rect, Terminal};
use regex::RegexBuilder;
use std::collections::BTreeMap;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio_tungstenite::{connect_async, tungstenite::Message as WsMessage};
use tokio_util::sync::CancellationToken;

// =============================================================================
// Session metadata — stored in ~/.config/codex/codex/sessions/{uuid}.json
// Only metadata, never message content. Messages come from the JSONL.
// =============================================================================

/// Slim metadata file stored in ~/.config/codex/codex/sessions/{uuid}.json.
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

/// Application state
pub struct App {
    // Connection state
    status: AppStatus,

    // Theme
    theme: Theme,

    // Animation state
    frame_count: u64,
    startup_complete: bool,
    startup_frame: usize,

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

    // Cached backend state while running in server mode
    server_backend_state: Option<ServerBackendStateView>,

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
    tool_executor: Arc<codex_core::ToolExecutor>,

    // Undo/redo stacks for the input field: (text, cursor)
    undo_stack: Vec<(String, usize)>,
    redo_stack: Vec<(String, usize)>,

    // --- Parallel session management ---
    pub(crate) sessions: std::collections::HashMap<String, session_state::TuiSessionState>,
    pub(crate) active_session_id: Option<String>,
    /// Unified channel: every running agent forwards (session_id, AgentMessage) here.
    /// The event loop drains this each frame instead of polling a single agent_rx.
    pub(crate) session_events_tx:
        tokio::sync::mpsc::UnboundedSender<(String, codex_core::protocol::AgentMessage)>,
    pub(crate) session_events_rx:
        tokio::sync::mpsc::UnboundedReceiver<(String, codex_core::protocol::AgentMessage)>,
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
            startup_complete: false,
            startup_frame: 0,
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
            server_backend_state: None,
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
            tool_executor: Arc::new(codex_core::ToolExecutor::new(30)),
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            sessions,
            active_session_id: Some(initial_id),
            session_events_tx,
            session_events_rx,
        }
    }
}

impl App {
    pub fn new() -> Self {
        let mut app = Self::default();
        app.load_permissions();
        // Sessions are only loaded explicitly (--resume flag or session picker).
        // Silently auto-loading the last session causes the LLM to start fresh
        // while the token counter shows stale history — confusing and misleading.
        let mode = Self::normalize_mode_value("chat");
        if let Some(s) = app.active_session_mut() {
            s.mode = mode;
        }
        app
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

    pub(crate) fn session_list(&self) -> Vec<&session_state::TuiSessionState> {
        let mut v: Vec<_> = self.sessions.values().collect();
        v.sort_by_key(|s| &s.id);
        v
    }

    fn normalize_mode_value(mode: &str) -> String {
        match mode.trim().to_lowercase().as_str() {
            "question" => "chat".to_string(),
            "chat" | "ask" | "edit" | "auto" | "plan" => mode.trim().to_lowercase(),
            _ => "chat".to_string(),
        }
    }

    fn is_chat_mode(&self) -> bool {
        self.active_session()
            .map_or(false, |s| matches!(s.mode.as_str(), "chat" | "question"))
    }

    fn display_mode_name(&self) -> &str {
        if self.is_chat_mode() {
            "chat"
        } else if let Some(s) = self.active_session() {
            match s.mode.as_str() {
                "ask" | "edit" | "auto" | "plan" => s.mode.as_str(),
                _ => "chat",
            }
        } else {
            "chat"
        }
    }

    /// Devuelve la carpeta del proyecto en config dir, creándola si falta.
    fn project_config_dir() -> Option<std::path::PathBuf> {
        let base = dirs::config_dir()?.join("codex");
        let folder_name = std::env::current_dir()
            .ok()?
            .file_name()?
            .to_string_lossy()
            .to_string();
        let project_dir = base.join(folder_name);
        std::fs::create_dir_all(&project_dir).ok()?;
        Some(project_dir)
    }

    fn project_sessions_dir() -> Option<PathBuf> {
        let dir = Self::project_config_dir()?.join("sessions");
        std::fs::create_dir_all(&dir).ok()?;
        Some(dir)
    }

    fn project_current_session_path() -> Option<PathBuf> {
        Some(Self::project_config_dir()?.join("current_session.json"))
    }

    fn project_session_history_path(session_id: &str) -> Option<PathBuf> {
        Some(Self::project_sessions_dir()?.join(format!("{}.json", session_id)))
    }

    fn sync_session_metadata(&mut self) {
        if let Some(s) = self.active_session_mut() {
            if let Some(session) = s.session.as_mut() {
                session.last_updated = chrono::Utc::now().to_rfc3339();
            }
        }
    }

    fn apply_local_session_metadata(&mut self, title: Option<String>, preview: Option<String>) {
        let title = title
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string);
        let preview = preview
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string);

        if let Some(s) = self.active_session_mut() {
            if let Some(session) = s.session.as_mut() {
                if let Some(title) = title.clone() {
                    session.title = Some(title);
                }
                if preview.is_some() {
                    session.preview = preview.clone();
                }
                session.last_updated = chrono::Utc::now().to_rfc3339();
            }
        }

        if let Some(s) = self.active_session() {
            if let Some(session) = &s.session {
                if let Ok(mut store) = SessionStore::new_for_project(
                    &std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from(".")),
                    &session.id,
                ) {
                    let _ = store.append_metadata(title.as_deref(), preview.as_deref(), None);
                }
            }
        }
    }

    fn maybe_generate_local_session_metadata(&mut self) {
        if Self::resolved_connection_mode() == "server" {
            return;
        }

        let s = match self.active_session() {
            Some(s) => s,
            None => return,
        };

        let Some(session) = s.session.as_ref() else {
            return;
        };

        let first_user = s
            .messages
            .iter()
            .find(|message| matches!(message.role, MessageRole::User))
            .map(|message| message.content.trim().to_string())
            .filter(|content| !content.is_empty());
        let first_assistant = s
            .messages
            .iter()
            .find(|message| matches!(message.role, MessageRole::Assistant))
            .map(|message| message.content.trim().to_string())
            .filter(|content| !content.is_empty());

        let (Some(first_user), Some(first_assistant)) = (first_user, first_assistant) else {
            return;
        };

        if !metadata_needs_refresh(
            &session.title.as_deref().unwrap_or(""),
            session.preview.as_deref(),
            &first_user,
        ) {
            return;
        }

        let system = "You generate chat session metadata. Given a conversation, output ONLY the following XML with no other text — replace the placeholders with real content:\n<META><TITLE>{{2-6 word title specific to the topic, never repeat a generic greeting}}</TITLE><SUMMARY>{{one-line summary, max 90 characters}}</SUMMARY></META>".to_string();
        let prompt = format!(
            "User asked:\n{}\n\nAssistant replied:\n{}",
            truncate_inline(&first_user, 500),
            truncate_inline(&first_assistant, 700),
        );

        let raw = tokio::task::block_in_place(|| {
            tokio::runtime::Handle::current().block_on(Self::backend_complete(system, prompt, 120))
        });

        let metadata_xml = raw.ok();
        let title = metadata_xml
            .as_deref()
            .and_then(|value| extract_meta_tag(value, "TITLE"))
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| metadata_fallback_session_title(&first_user));
        let preview = metadata_xml
            .as_deref()
            .and_then(|value| extract_meta_tag(value, "SUMMARY"))
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| truncate_inline(&first_assistant, 90));

        self.apply_local_session_metadata(Some(title), Some(preview));
    }

    fn load_permissions(&mut self) {
        // 1) Per-project: tool_permissions.json en CWD
        if let Ok(content) = std::fs::read_to_string("tool_permissions.json") {
            if let Ok(perms) = serde_json::from_str::<ToolPermissions>(&content) {
                self.permissions = Some(perms);
                return;
            }
        }
        // 2) Global: config_dir / codex / tool_permissions.json
        if let Some(base) = dirs::config_dir().map(|d| d.join("codex")) {
            std::fs::create_dir_all(&base).ok();
            if let Ok(content) = std::fs::read_to_string(base.join("tool_permissions.json")) {
                if let Ok(perms) = serde_json::from_str::<ToolPermissions>(&content) {
                    self.permissions = Some(perms);
                }
            }
        }
    }

    /// Carga historial desde la última sesión activa del proyecto.
    /// Los mensajes se leen SIEMPRE del JSONL (fuente de verdad).
    /// El JSON solo contiene metadatos (título, preview, away_summary…).
    fn load_history(&mut self) {
        // Step 1: read current_session.json → get session_id
        let session_id = if let Some(current_path) = Self::project_current_session_path() {
            std::fs::read_to_string(&current_path)
                .ok()
                .and_then(|content| {
                    // Try new slim format first
                    serde_json::from_str::<CurrentSessionRef>(&content)
                        .map(|r| r.session_id)
                        .ok()
                        // Fallback: old format was a full Session JSON
                        .or_else(|| serde_json::from_str::<Session>(&content).map(|s| s.id).ok())
                })
        } else {
            None
        };

        let Some(session_id) = session_id else {
            // No current session reference; nothing to load
            return;
        };

        // Step 2: read SessionMetadata from sessions/{uuid}.json if it exists
        let metadata: Option<SessionMetadata> = Self::project_session_history_path(&session_id)
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|content| serde_json::from_str::<SessionMetadata>(&content).ok());

        // Step 3: locate the JSONL
        let workspace_dir =
            std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
        let sessions_base = blazer_sessions_dir_for_project(&workspace_dir);
        let jsonl_path = session_file_path(&sessions_base, &session_id);

        // Step 4: load entries from JSONL and convert to ChatMessages
        let entries = if jsonl_path.exists() {
            load_entries_from_path(&jsonl_path).unwrap_or_default()
        } else {
            Vec::new()
        };

        let messages = Self::session_entries_to_chat_messages(&entries);

        // Step 5: derive a Session object from the JSONL + metadata
        let (title, preview, mode, workspace, created_at, updated_at) = {
            let mut title: Option<String> = None;
            let mut preview: Option<String> = None;
            let mut mode: Option<String> = None;
            let mut created_at = chrono::Utc::now();
            let mut updated_at = created_at;

            for entry in &entries {
                match entry {
                    SessionEntry::SessionStart { ts, .. } => {
                        if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(ts) {
                            created_at = dt.with_timezone(&chrono::Utc);
                            updated_at = created_at;
                        }
                    }
                    SessionEntry::SessionMeta {
                        title: t,
                        preview: p,
                        mode: m,
                        ts,
                    } => {
                        if t.as_deref().is_some_and(|v| !v.trim().is_empty()) {
                            title = t.clone();
                        }
                        if p.as_deref().is_some_and(|v| !v.trim().is_empty()) {
                            preview = p.clone();
                        }
                        if m.as_deref().is_some_and(|v| !v.trim().is_empty()) {
                            mode = m.clone();
                        }
                        if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(ts) {
                            updated_at = dt.with_timezone(&chrono::Utc);
                        }
                    }
                    SessionEntry::User { ts, .. }
                    | SessionEntry::Assistant { ts, .. }
                    | SessionEntry::ToolCall { ts, .. }
                    | SessionEntry::Compaction { ts, .. } => {
                        if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(ts) {
                            updated_at = dt.with_timezone(&chrono::Utc);
                        }
                    }
                    _ => {}
                }
            }

            // Prefer metadata file for title/preview if JSONL didn't have them
            let title = title
                .or_else(|| {
                    metadata.as_ref().and_then(|m| {
                        if m.title.is_empty() {
                            None
                        } else {
                            Some(m.title.clone())
                        }
                    })
                })
                .unwrap_or_else(|| "Blazer Session".to_string());
            let preview = preview.or_else(|| metadata.as_ref().and_then(|m| m.preview.clone()));
            let mode = mode.unwrap_or_else(|| "chat".to_string());
            let workspace = metadata
                .as_ref()
                .map(|m| m.workspace.clone())
                .filter(|w| !w.is_empty())
                .unwrap_or_else(|| workspace_dir.to_string_lossy().to_string());

            (title, preview, mode, workspace, created_at, updated_at)
        };

        let session_entry = SessionIndexEntry {
            id: session_id.clone(),
            title: Some(title.clone()),
            preview,
            project_dir: Some(workspace_dir.to_string_lossy().to_string()),
            created_at: created_at.to_rfc3339(),
            last_updated: updated_at.to_rfc3339(),
        };

        let session_for_summary = Session {
            id: session_id.clone(),
            name: title,
            preview: session_entry.preview.clone(),
            mode: mode.clone(),
            workspace,
            created_at,
            updated_at,
            message_count: messages
                .iter()
                .filter(|m| matches!(m.role, MessageRole::User | MessageRole::Assistant))
                .count(),
            ephemeral: false,
        };

        if let Some(s) = self.active_session_mut() {
            s.mode = Self::normalize_mode_value(&mode);
            s.session = Some(session_entry);
            s.messages = messages;
            s.scroll_offset = usize::MAX;
        }

        // Step 6: away summary — use pre-computed value from metadata if session
        // was idle ≥10 min when last saved; otherwise fall back to computing it.
        let precomputed = metadata
            .as_ref()
            .and_then(|m| m.away_summary.as_ref())
            .filter(|s| !s.trim().is_empty());
        let last_opened = metadata.as_ref().and_then(|m| m.last_opened);

        let idle_long_enough = last_opened.map_or(false, |lo| {
            chrono::Utc::now().signed_duration_since(lo) >= chrono::Duration::minutes(10)
        });

        if let Some(summary) = precomputed.filter(|_| idle_long_enough) {
            // Inject the pre-computed summary directly without recalculating
            if let Some(s) = self.active_session_mut() {
                s.messages.retain(|msg| {
                    !matches!(msg.role, MessageRole::System)
                        || !msg.content.starts_with(AWAY_SUMMARY_PREFIX)
                });
            }
            self.push_system_message(summary.clone());
        } else {
            self.inject_away_summary_if_needed();
        }
    }

    /// Guarda los metadatos de la sesión activa en JSON.
    /// Los mensajes NO se guardan aquí — solo viven en el JSONL (fuente de verdad).
    fn save_history(&mut self) {
        self.sync_session_metadata();

        let s = match self.active_session() {
            Some(s) => s,
            None => return,
        };
        let Some(session) = &s.session else {
            return;
        };

        // current_session.json: solo el ID de la sesión activa
        if let Some(current_path) = Self::project_current_session_path() {
            let slim = CurrentSessionRef {
                session_id: session.id.clone(),
            };
            if let Ok(json) = serde_json::to_string_pretty(&slim) {
                let _ = std::fs::write(current_path, json);
            }
        }

        // sessions/{uuid}.json: solo metadatos, sin mensajes
        if let Some(metadata_path) = Self::project_session_history_path(&session.id) {
            // Build a temporary Session for away_summary computation
            let updated_at = chrono::DateTime::parse_from_rfc3339(&session.last_updated)
                .map(|dt| dt.with_timezone(&chrono::Utc))
                .unwrap_or_else(|_| chrono::Utc::now());
            let created_at = chrono::DateTime::parse_from_rfc3339(&session.created_at)
                .map(|dt| dt.with_timezone(&chrono::Utc))
                .unwrap_or_else(|_| updated_at);
            let msg_count = s
                .messages
                .iter()
                .filter(|m| matches!(m.role, MessageRole::User | MessageRole::Assistant))
                .count();
            let temp_session = Session {
                id: session.id.clone(),
                name: session
                    .title
                    .clone()
                    .unwrap_or_else(|| "Blazer Session".into()),
                preview: session.preview.clone(),
                mode: s.mode.clone(),
                workspace: session.project_dir.clone().unwrap_or_else(|| ".".into()),
                created_at,
                updated_at,
                message_count: msg_count,
                ephemeral: false,
            };

            // Pre-compute the away summary so that on next load we can inject it
            // instantly without needing an LLM call or expensive computation.
            let away_summary = build_away_summary(&temp_session, &s.messages, chrono::Utc::now());

            let metadata = SessionMetadata {
                session_id: session.id.clone(),
                title: session.title.clone().unwrap_or_default(),
                preview: session.preview.clone(),
                last_opened: Some(chrono::Utc::now()),
                message_count: msg_count,
                away_summary,
                workspace: session.project_dir.clone().unwrap_or_default(),
            };
            if let Ok(json) = serde_json::to_string_pretty(&metadata) {
                let _ = std::fs::write(metadata_path, json);
            }
        }
    }

    fn resolve_api_key(
        provider_id: Option<&str>,
        auth_namespace: Option<&str>,
        api_key: Option<String>,
        api_key_env: Option<String>,
    ) -> Option<String> {
        api_key
            .map(|value| expand_env_placeholders(&value))
            .filter(|value| !value.trim().is_empty())
            .or_else(|| {
                api_key_env
                    .map(|name| expand_env_placeholders(&name))
                    .filter(|name| !name.trim().is_empty())
                    .and_then(|name| std::env::var(&name).ok())
                    .filter(|value| !value.trim().is_empty())
            })
            .or_else(|| {
                provider_id.and_then(|provider_id| {
                    let namespaces = auth_lookup_namespaces(auth_namespace.or(Some("tui")));
                    resolve_provider_api_key(&namespaces, provider_id)
                })
            })
    }

    /// Parse a TOML config file and extract endpoint/model/api_key.
    fn llm_config_from_toml(path: &std::path::Path) -> Option<ResolvedLlmConfig> {
        load_dotenv_for_path(path.parent());
        let content = std::fs::read_to_string(path).ok()?;
        let config: CodexServerToml = toml::from_str(&content).ok()?;

        if let Some(cfg) = Self::llm_config_from_multi_provider(&config) {
            return Some(cfg);
        }

        let llm = config.llm?;
        let _provider = llm
            .provider
            .unwrap_or_else(|| "openai_compat".to_string())
            .to_lowercase();
        // All provider strings are openai-compat — only guard against empty provider field
        let endpoint = expand_env_placeholders(&llm.base_url?).trim().to_string();
        let model = expand_env_placeholders(&llm.model_name.or(llm.model)?)
            .trim()
            .to_string();
        if endpoint.is_empty() || model.is_empty() {
            return None;
        }
        Some(ResolvedLlmConfig {
            endpoint,
            model,
            api_key: Self::resolve_api_key(None, Some("tui"), llm.api_key, llm.api_key_env),
            reasoning_effort: llm
                .reasoning_effort
                .map(|value| expand_env_placeholders(&value))
                .filter(|value| !value.trim().is_empty()),
        })
    }

    fn llm_config_from_multi_provider(config: &CodexServerToml) -> Option<ResolvedLlmConfig> {
        let providers = config.providers.as_ref()?;
        if providers.is_empty() {
            return None;
        }

        let requested_active = config
            .backend
            .as_ref()
            .and_then(|backend| backend.active_provider.as_deref())
            .map(expand_env_placeholders);

        let active_id = requested_active
            .filter(|id| providers.contains_key(id))
            .or_else(|| providers.get("default").map(|_| "default".to_string()))
            .or_else(|| providers.keys().next().cloned())?;

        let provider = providers.get(&active_id)?;
        let endpoint = provider
            .base_url
            .as_deref()
            .map(expand_env_placeholders)?
            .trim()
            .to_string();

        let model = provider
            .model_name
            .as_deref()
            .map(expand_env_placeholders)
            .or_else(|| provider.model.as_deref().map(expand_env_placeholders))
            .or_else(|| {
                provider
                    .models
                    .as_ref()
                    .and_then(|models| models.first())
                    .map(|value| expand_env_placeholders(value))
            })?
            .trim()
            .to_string();

        if endpoint.is_empty() || model.is_empty() {
            return None;
        }

        Some(ResolvedLlmConfig {
            endpoint,
            model,
            api_key: Self::resolve_api_key(
                Some(&active_id),
                config
                    .backend
                    .as_ref()
                    .and_then(|backend| backend.auth_namespace.as_deref())
                    .or(Some("server")),
                provider.api_key.clone(),
                provider.api_key_env.clone(),
            ),
            reasoning_effort: provider
                .reasoning_effort
                .clone()
                .map(|value| expand_env_placeholders(&value))
                .filter(|value| !value.trim().is_empty()),
        })
    }

    fn llm_config_from_client_toml(path: &std::path::Path) -> Option<ResolvedLlmConfig> {
        load_dotenv_for_path(path.parent());
        let content = std::fs::read_to_string(path).ok()?;
        let config: CodexClientToml = toml::from_str(&content).ok()?;
        let connection = config.connection?;
        let mode = connection
            .mode
            .as_deref()
            .map(str::trim)
            .unwrap_or("direct")
            .to_lowercase();

        if mode != "direct" {
            return None;
        }

        let provider_id = connection
            .provider
            .map(|value| value.trim().to_lowercase())
            .filter(|value| !value.is_empty());
        let catalog_entry = provider_id
            .as_deref()
            .and_then(|provider| resolve_direct_provider(path.parent(), provider));
        let endpoint = expand_env_placeholders(
            &connection
                .base_url
                .or_else(|| catalog_entry.as_ref().map(|entry| entry.base_url.clone()))?,
        )
        .trim()
        .to_string();
        let model =
            expand_env_placeholders(&connection.model.or(connection.model_name).or_else(|| {
                catalog_entry
                    .as_ref()
                    .and_then(|entry| entry.default_model.clone())
            })?)
            .trim()
            .to_string();

        if endpoint.is_empty() || model.is_empty() {
            return None;
        }

        Some(ResolvedLlmConfig {
            endpoint,
            model,
            api_key: Self::resolve_api_key(
                provider_id.as_deref(),
                connection.auth_namespace.as_deref().or(Some("tui")),
                connection.api_key,
                connection.api_key_env.or_else(|| {
                    catalog_entry
                        .as_ref()
                        .and_then(|entry| entry.api_key_env.clone())
                }),
            ),
            reasoning_effort: connection
                .reasoning_effort
                .or_else(|| {
                    catalog_entry
                        .as_ref()
                        .and_then(|entry| entry.reasoning_effort.clone())
                })
                .map(|value| expand_env_placeholders(&value))
                .filter(|value| !value.trim().is_empty()),
        })
    }

    /// Try `~/.blazer/tui.toml` (user's TUI-specific config).
    fn llm_from_tui_toml() -> Option<ResolvedLlmConfig> {
        let path = dirs::home_dir()?.join(".blazer").join("tui.toml");
        Self::llm_config_from_toml(&path)
    }

    /// Try `codex-client.toml` found by walking CWD → ancestors → `~/.blazer/client.toml`.
    fn llm_from_client_toml() -> Option<ResolvedLlmConfig> {
        let path = find_client_config_path()?;
        Self::llm_config_from_client_toml(&path)
    }

    /// Try `codex-server.toml` found by walking CWD → ancestors → `~/.blazer/config.toml`.
    fn llm_from_codex_server_toml() -> Option<ResolvedLlmConfig> {
        let path = find_server_config_path()?;
        Self::llm_config_from_toml(&path)
    }

    /// LLM resolution priority:
    ///   1. Env vars CODEX_LLM_ENDPOINT / CODEX_LLM_MODEL / CODEX_LLM_API_KEY (partial overrides allowed)
    ///   2. codex-client.toml / ~/.blazer/client.toml
    ///   3. ~/.blazer/tui.toml
    ///   4. codex-server.toml (CWD → ancestors → ~/.blazer/config.toml)
    fn llm_from_env() -> std::result::Result<ResolvedLlmConfig, String> {
        let endpoint = std::env::var("CODEX_LLM_ENDPOINT")
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty());
        let model = std::env::var("CODEX_LLM_MODEL")
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty());
        let api_key = std::env::var("CODEX_LLM_API_KEY")
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty());

        let file_cfg = Self::llm_from_client_toml()
            .or_else(Self::llm_from_tui_toml)
            .or_else(Self::llm_from_codex_server_toml);

        if endpoint.is_some() || model.is_some() || api_key.is_some() {
            let mut resolved = file_cfg.clone().unwrap_or(ResolvedLlmConfig {
                endpoint: String::new(),
                model: String::new(),
                api_key: None,
                reasoning_effort: None,
            });

            if let Some(ep) = endpoint {
                resolved.endpoint = ep;
            }
            if let Some(m) = model {
                resolved.model = m;
            }
            if let Some(key) = api_key {
                resolved.api_key = Some(key);
            }

            if !resolved.endpoint.trim().is_empty() && !resolved.model.trim().is_empty() {
                return Ok(resolved);
            }
        }

        if let Some(cfg) = file_cfg {
            return Ok(cfg);
        }

        Err(concat!(
            "LLM no configurado. Opciones:\n",
            "  • CODEX_LLM_ENDPOINT + CODEX_LLM_MODEL (+ CODEX_LLM_API_KEY)\n",
            "  • codex-client.toml o ~/.blazer/client.toml con [connection]\n",
            "  • ~/.blazer/tui.toml con [llm] o [providers.*]\n",
            "  • codex-server.toml en el directorio del proyecto (active_provider + providers)\n",
            "  • .env.local / .env junto al TOML para secretos y overrides"
        )
        .to_string())
    }

    fn current_client_connection() -> std::result::Result<CodexClientTomlConnection, String> {
        let (_, config) = Self::load_client_toml_for_write()?;
        Ok(config
            .connection
            .unwrap_or_else(|| CodexClientTomlConnection {
                mode: Some("direct".into()),
                provider: Some("custom".into()),
                auth_namespace: Some("tui".into()),
                server_url: Some("http://localhost:8080".into()),
                ..CodexClientTomlConnection::default()
            }))
    }

    fn current_client_workspace_max_context_tokens() -> Option<usize> {
        let (_, config) = Self::load_client_toml_for_write().ok()?;
        config
            .workspace
            .and_then(|workspace| workspace.max_context_tokens)
            .filter(|value| *value > 0)
    }

    fn resolved_connection_mode() -> String {
        Self::current_client_connection()
            .ok()
            .and_then(|connection| connection.mode)
            .map(|mode| mode.trim().to_lowercase())
            .filter(|mode| !mode.is_empty())
            .unwrap_or_else(|| "direct".into())
    }

    fn resolved_api_format() -> String {
        Self::current_client_connection()
            .ok()
            .and_then(|connection| connection.api_format)
            .map(|f| f.trim().to_lowercase())
            .filter(|f| matches!(f.as_str(), "openai" | "anthropic"))
            .unwrap_or_else(|| "openai".into())
    }

    fn resolved_provider_kind() -> ProviderKind {
        match Self::resolved_api_format().as_str() {
            "anthropic" => ProviderKind::AnthropicCompat,
            _ => ProviderKind::OpenAiCompat,
        }
    }

    fn resolved_server_url() -> String {
        Self::current_client_connection()
            .ok()
            .and_then(|connection| connection.server_url)
            .map(|url| url.trim().trim_end_matches('/').to_string())
            .filter(|url| !url.is_empty())
            .unwrap_or_else(|| "http://localhost:8080".into())
    }

    fn preferred_server_provider_id() -> Option<String> {
        Self::current_client_connection()
            .ok()
            .and_then(|connection| connection.server_provider)
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
    }

    fn preferred_server_model() -> Option<String> {
        Self::current_client_connection()
            .ok()
            .and_then(|connection| connection.server_model)
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
    }

    fn remember_server_backend_selection(
        &mut self,
        provider_id: &str,
        model_name: Option<&str>,
    ) -> std::result::Result<(), String> {
        let provider_id = provider_id.trim().to_string();
        let model_name = model_name
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string);
        self.update_client_connection(|connection| {
            connection.server_provider = Some(provider_id);
            connection.server_model = model_name;
        })
        .map(|_| ())
    }

    fn current_server_provider_kind(state: &ServerBackendStateView) -> String {
        state
            .providers
            .iter()
            .find(|provider| provider.id == state.active_provider_id)
            .map(|provider| provider.provider.clone())
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| state.active_provider_kind.clone())
    }

    fn server_provider_display_name(state: &ServerBackendStateView) -> String {
        provider_kind_label(&Self::current_server_provider_kind(state)).to_string()
    }

    fn server_chat_ws_url(server_url: &str) -> String {
        let normalized = server_url.trim().trim_end_matches('/');
        let with_scheme = if normalized.starts_with("ws://")
            || normalized.starts_with("wss://")
            || normalized.starts_with("http://")
            || normalized.starts_with("https://")
        {
            normalized.to_string()
        } else {
            format!("http://{}", normalized)
        };

        if with_scheme.ends_with("/ws/chat") {
            return with_scheme
                .replacen("https://", "wss://", 1)
                .replacen("http://", "ws://", 1);
        }

        let ws_base = with_scheme
            .replacen("https://", "wss://", 1)
            .replacen("http://", "ws://", 1);
        format!("{}/ws/chat", ws_base)
    }

    fn active_provider_config() -> std::result::Result<ProviderConfig, String> {
        let llm = Self::llm_from_env()?;
        Ok(ProviderConfig {
            provider: Self::resolved_provider_kind(),
            base_url: llm.endpoint,
            api_key: llm.api_key,
            model_name: Some(llm.model),
            reasoning_effort: llm.reasoning_effort,
            ..ProviderConfig::default()
        })
    }

    fn server_http_base_url(server_url: &str) -> String {
        let trimmed = server_url.trim().trim_end_matches('/');
        if trimmed.ends_with("/ws/chat") {
            return trimmed
                .trim_end_matches("/ws/chat")
                .replacen("ws://", "http://", 1)
                .replacen("wss://", "https://", 1);
        }
        trimmed
            .replacen("ws://", "http://", 1)
            .replacen("wss://", "https://", 1)
    }

    fn fetch_server_backend_state(
        server_url: &str,
    ) -> std::result::Result<ServerBackendStateView, String> {
        let base = Self::server_http_base_url(server_url);
        tokio::task::block_in_place(|| {
            tokio::runtime::Handle::current().block_on(async move {
                let res = reqwest::Client::new()
                    .get(format!("{}/api/backend", base))
                    .send()
                    .await
                    .map_err(|e| e.to_string())?;
                if !res.status().is_success() {
                    return Err(format!("HTTP {}", res.status()));
                }
                let value = res
                    .json::<serde_json::Value>()
                    .await
                    .map_err(|e| e.to_string())?;
                if let Some(error) = value.get("error").and_then(|v| v.as_str()) {
                    return Err(error.to_string());
                }
                serde_json::from_value::<ServerBackendStateView>(value).map_err(|e| e.to_string())
            })
        })
    }

    fn select_server_backend(
        server_url: &str,
        provider_id: &str,
        model_name: Option<&str>,
    ) -> std::result::Result<ServerBackendStateView, String> {
        let base = Self::server_http_base_url(server_url);
        let provider_id = provider_id.trim().to_string();
        let model_name = model_name
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_string);
        tokio::task::block_in_place(|| {
            tokio::runtime::Handle::current().block_on(async move {
                let payload = serde_json::json!({
                    "providerId": provider_id,
                    "modelName": model_name,
                });
                let res = reqwest::Client::new()
                    .post(format!("{}/api/backend/select", base))
                    .json(&payload)
                    .send()
                    .await
                    .map_err(|e| e.to_string())?;
                if !res.status().is_success() {
                    return Err(format!("HTTP {}", res.status()));
                }
                let value = res
                    .json::<serde_json::Value>()
                    .await
                    .map_err(|e| e.to_string())?;
                if let Some(error) = value.get("error").and_then(|v| v.as_str()) {
                    return Err(error.to_string());
                }
                serde_json::from_value::<ServerBackendStateView>(value).map_err(|e| e.to_string())
            })
        })
    }

    fn refresh_server_backend_models(
        server_url: &str,
        provider_id: &str,
    ) -> std::result::Result<ServerBackendStateView, String> {
        let base = Self::server_http_base_url(server_url);
        let provider_id = provider_id.trim().to_string();
        tokio::task::block_in_place(|| {
            tokio::runtime::Handle::current().block_on(async move {
                let payload = serde_json::json!({
                    "providerId": provider_id,
                });
                let res = reqwest::Client::new()
                    .post(format!("{}/api/backend/refresh-models", base))
                    .json(&payload)
                    .send()
                    .await
                    .map_err(|e| e.to_string())?;
                if !res.status().is_success() {
                    return Err(format!("HTTP {}", res.status()));
                }
                let value = res
                    .json::<serde_json::Value>()
                    .await
                    .map_err(|e| e.to_string())?;
                if let Some(error) = value.get("error").and_then(|v| v.as_str()) {
                    return Err(error.to_string());
                }
                serde_json::from_value::<ServerBackendStateView>(value).map_err(|e| e.to_string())
            })
        })
    }

    fn update_server_backend_routes(
        server_url: &str,
        oracle_provider_id: Option<&str>,
    ) -> std::result::Result<ServerBackendStateView, String> {
        let base = Self::server_http_base_url(server_url);
        let oracle = oracle_provider_id.map(str::to_string);
        tokio::task::block_in_place(|| {
            tokio::runtime::Handle::current().block_on(async move {
                let mut payload = serde_json::Map::new();
                if let Some(id) = oracle {
                    payload.insert(
                        "oracleProviderId".to_string(),
                        serde_json::Value::String(id),
                    );
                } else {
                    payload.insert(
                        "oracleProviderId".to_string(),
                        serde_json::Value::String(String::new()),
                    );
                }
                let res = reqwest::Client::new()
                    .post(format!("{}/api/backend/routes", base))
                    .json(&serde_json::Value::Object(payload))
                    .send()
                    .await
                    .map_err(|e| e.to_string())?;
                if !res.status().is_success() {
                    return Err(format!("HTTP {}", res.status()));
                }
                let value = res
                    .json::<serde_json::Value>()
                    .await
                    .map_err(|e| e.to_string())?;
                if let Some(error) = value.get("error").and_then(|v| v.as_str()) {
                    return Err(error.to_string());
                }
                serde_json::from_value::<ServerBackendStateView>(value).map_err(|e| e.to_string())
            })
        })
    }

    fn update_server_backend_reasoning_effort(
        server_url: &str,
        provider_id: &str,
        reasoning_effort: Option<&str>,
    ) -> std::result::Result<ServerBackendStateView, String> {
        let base = Self::server_http_base_url(server_url);
        let provider_id = provider_id.trim().to_string();
        let reasoning_effort = reasoning_effort
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or("")
            .to_string();
        tokio::task::block_in_place(|| {
            tokio::runtime::Handle::current().block_on(async move {
                let payload = serde_json::json!({
                    "providerId": provider_id,
                    "reasoningEffort": reasoning_effort,
                });
                let res = reqwest::Client::new()
                    .post(format!("{}/api/backend/update", base))
                    .json(&payload)
                    .send()
                    .await
                    .map_err(|e| e.to_string())?;
                if !res.status().is_success() {
                    return Err(format!("HTTP {}", res.status()));
                }
                let value = res
                    .json::<serde_json::Value>()
                    .await
                    .map_err(|e| e.to_string())?;
                if let Some(error) = value.get("error").and_then(|v| v.as_str()) {
                    return Err(error.to_string());
                }
                serde_json::from_value::<ServerBackendStateView>(value).map_err(|e| e.to_string())
            })
        })
    }

    fn update_server_backend_cache(&mut self, state: ServerBackendStateView) {
        self.server_backend_state = Some(state);
    }

    fn clear_server_backend_cache(&mut self) {
        self.server_backend_state = None;
    }

    fn refresh_server_backend_state(
        &mut self,
    ) -> std::result::Result<ServerBackendStateView, String> {
        if Self::resolved_connection_mode() != "server" {
            self.clear_server_backend_cache();
            return Err("modo directo activo".into());
        }

        let server_url = Self::resolved_server_url();
        let mut state = Self::fetch_server_backend_state(&server_url)?;
        if let Some(preferred_provider_id) = Self::preferred_server_provider_id() {
            let preferred_model = Self::preferred_server_model();
            let provider_exists = state
                .providers
                .iter()
                .any(|provider| provider.id == preferred_provider_id);
            let current_model = state
                .providers
                .iter()
                .find(|provider| provider.id == state.active_provider_id)
                .and_then(|provider| provider.active_model.clone())
                .or_else(|| state.active_model.clone());
            let provider_differs = state.active_provider_id != preferred_provider_id;
            let model_differs = preferred_model
                .as_deref()
                .is_some_and(|model| current_model.as_deref() != Some(model));

            if provider_exists && (provider_differs || model_differs) {
                state = Self::select_server_backend(
                    &server_url,
                    &preferred_provider_id,
                    preferred_model.as_deref(),
                )?;
            }
        }

        self.update_server_backend_cache(state.clone());
        let _ = self.remember_server_backend_selection(
            &state.active_provider_id,
            state.active_model.as_deref(),
        );
        Ok(state)
    }

    async fn fetch_server_mcp_overview(
        server_url: &str,
    ) -> std::result::Result<ServerMcpOverviewView, String> {
        let base = Self::server_http_base_url(server_url);
        let res = reqwest::Client::new()
            .get(format!("{}/api/mcp", base))
            .send()
            .await
            .map_err(|e| e.to_string())?;
        if !res.status().is_success() {
            return Err(format!("HTTP {}", res.status()));
        }
        let value = res
            .json::<serde_json::Value>()
            .await
            .map_err(|e| e.to_string())?;
        if let Some(error) = value.get("error").and_then(|v| v.as_str()) {
            return Err(error.to_string());
        }
        serde_json::from_value::<ServerMcpOverviewView>(value).map_err(|e| e.to_string())
    }

    async fn post_server_mcp_action(
        server_url: &str,
        action: &str,
        server_name: &str,
    ) -> std::result::Result<ServerMcpActionView, String> {
        let base = Self::server_http_base_url(server_url);
        let res = reqwest::Client::new()
            .post(format!(
                "{}/api/mcp/{}/{}",
                base,
                action,
                server_name.trim()
            ))
            .send()
            .await
            .map_err(|e| e.to_string())?;
        let status = res.status();
        let value = res
            .json::<serde_json::Value>()
            .await
            .map_err(|e| e.to_string())?;
        if let Some(error) = value.get("error").and_then(|v| v.as_str()) {
            return Err(error.to_string());
        }
        if !status.is_success() {
            return Err(format!("HTTP {}", status));
        }
        serde_json::from_value::<ServerMcpActionView>(value).map_err(|e| e.to_string())
    }

    async fn reload_server_mcp_overview(
        server_url: &str,
    ) -> std::result::Result<ServerMcpOverviewView, String> {
        let base = Self::server_http_base_url(server_url);
        let res = reqwest::Client::new()
            .post(format!("{}/api/mcp/reload", base))
            .send()
            .await
            .map_err(|e| e.to_string())?;
        let status = res.status();
        let value = res
            .json::<serde_json::Value>()
            .await
            .map_err(|e| e.to_string())?;
        if let Some(error) = value.get("error").and_then(|v| v.as_str()) {
            return Err(error.to_string());
        }
        if !status.is_success() {
            return Err(format!("HTTP {}", status));
        }
        serde_json::from_value::<ServerMcpOverviewView>(value).map_err(|e| e.to_string())
    }

    async fn fetch_server_mcp_resources(
        server_url: &str,
        server_name: Option<&str>,
    ) -> std::result::Result<ServerMcpResourcesView, String> {
        let base = Self::server_http_base_url(server_url);
        let url = match server_name.map(str::trim).filter(|value| !value.is_empty()) {
            Some(server_name) => format!("{}/api/mcp/resources?server={}", base, server_name),
            None => format!("{}/api/mcp/resources", base),
        };
        let res = reqwest::Client::new()
            .get(url)
            .send()
            .await
            .map_err(|e| e.to_string())?;
        let status = res.status();
        let value = res
            .json::<serde_json::Value>()
            .await
            .map_err(|e| e.to_string())?;
        if let Some(error) = value.get("error").and_then(|v| v.as_str()) {
            return Err(error.to_string());
        }
        if !status.is_success() {
            return Err(format!("HTTP {}", status));
        }
        serde_json::from_value::<ServerMcpResourcesView>(value).map_err(|e| e.to_string())
    }

    async fn fetch_server_mcp_prompts(
        server_url: &str,
        server_name: Option<&str>,
    ) -> std::result::Result<ServerMcpPromptsView, String> {
        let base = Self::server_http_base_url(server_url);
        let url = match server_name.map(str::trim).filter(|value| !value.is_empty()) {
            Some(server_name) => format!("{}/api/mcp/prompts?server={}", base, server_name),
            None => format!("{}/api/mcp/prompts", base),
        };
        let res = reqwest::Client::new()
            .get(url)
            .send()
            .await
            .map_err(|e| e.to_string())?;
        let status = res.status();
        let value = res
            .json::<serde_json::Value>()
            .await
            .map_err(|e| e.to_string())?;
        if let Some(error) = value.get("error").and_then(|v| v.as_str()) {
            return Err(error.to_string());
        }
        if !status.is_success() {
            return Err(format!("HTTP {}", status));
        }
        serde_json::from_value::<ServerMcpPromptsView>(value).map_err(|e| e.to_string())
    }

    async fn fetch_server_mcp_config_path(
        server_url: &str,
    ) -> std::result::Result<ServerMcpConfigPathView, String> {
        let base = Self::server_http_base_url(server_url);
        let res = reqwest::Client::new()
            .get(format!("{}/api/mcp/config", base))
            .send()
            .await
            .map_err(|e| e.to_string())?;
        let status = res.status();
        let value = res
            .json::<serde_json::Value>()
            .await
            .map_err(|e| e.to_string())?;
        if let Some(error) = value.get("error").and_then(|v| v.as_str()) {
            return Err(error.to_string());
        }
        if !status.is_success() {
            return Err(format!("HTTP {}", status));
        }
        serde_json::from_value::<ServerMcpConfigPathView>(value).map_err(|e| e.to_string())
    }

    async fn fetch_server_mcp_registry(
        server_url: &str,
    ) -> std::result::Result<ServerMcpRegistryView, String> {
        let base = Self::server_http_base_url(server_url);
        let res = reqwest::Client::new()
            .get(format!("{}/api/mcp/registry", base))
            .send()
            .await
            .map_err(|e| e.to_string())?;
        let status = res.status();
        let value = res
            .json::<serde_json::Value>()
            .await
            .map_err(|e| e.to_string())?;
        if let Some(error) = value.get("error").and_then(|v| v.as_str()) {
            return Err(error.to_string());
        }
        if !status.is_success() {
            return Err(format!("HTTP {}", status));
        }
        serde_json::from_value::<ServerMcpRegistryView>(value).map_err(|e| e.to_string())
    }

    async fn upsert_server_mcp_config(
        server_url: &str,
        payload: serde_json::Value,
    ) -> std::result::Result<ServerMcpActionView, String> {
        let base = Self::server_http_base_url(server_url);
        let res = reqwest::Client::new()
            .post(format!("{}/api/mcp/config/upsert", base))
            .json(&payload)
            .send()
            .await
            .map_err(|e| e.to_string())?;
        let status = res.status();
        let value = res
            .json::<serde_json::Value>()
            .await
            .map_err(|e| e.to_string())?;
        if let Some(error) = value.get("error").and_then(|v| v.as_str()) {
            return Err(error.to_string());
        }
        if !status.is_success() {
            return Err(format!("HTTP {}", status));
        }
        serde_json::from_value::<ServerMcpActionView>(value).map_err(|e| e.to_string())
    }

    async fn remove_server_mcp_config(
        server_url: &str,
        name: &str,
    ) -> std::result::Result<ServerMcpRemoveView, String> {
        let base = Self::server_http_base_url(server_url);
        let payload = serde_json::json!({ "name": name.trim() });
        let res = reqwest::Client::new()
            .post(format!("{}/api/mcp/config/remove", base))
            .json(&payload)
            .send()
            .await
            .map_err(|e| e.to_string())?;
        let status = res.status();
        let value = res
            .json::<serde_json::Value>()
            .await
            .map_err(|e| e.to_string())?;
        if let Some(error) = value.get("error").and_then(|v| v.as_str()) {
            return Err(error.to_string());
        }
        if !status.is_success() {
            return Err(format!("HTTP {}", status));
        }
        serde_json::from_value::<ServerMcpRemoveView>(value).map_err(|e| e.to_string())
    }

    fn parse_mcp_stdio_args(
        parts: &[&str],
    ) -> std::result::Result<(Vec<String>, BTreeMap<String, String>), String> {
        let mut args = Vec::new();
        let mut env = BTreeMap::new();
        let mut idx = 0usize;
        while idx < parts.len() {
            let current = parts[idx];
            if current == "--env" {
                let Some(next) = parts.get(idx + 1) else {
                    return Err("Falta KEY=VALUE después de --env".to_string());
                };
                let (key, value) = next
                    .split_once('=')
                    .ok_or_else(|| "Las variables de entorno deben usar KEY=VALUE".to_string())?;
                if key.trim().is_empty() {
                    return Err("La clave de entorno no puede estar vacía".to_string());
                }
                env.insert(key.trim().to_string(), value.to_string());
                idx += 2;
                continue;
            }
            if let Some(raw) = current.strip_prefix("--env=") {
                let (key, value) = raw
                    .split_once('=')
                    .ok_or_else(|| "Las variables de entorno deben usar KEY=VALUE".to_string())?;
                if key.trim().is_empty() {
                    return Err("La clave de entorno no puede estar vacía".to_string());
                }
                env.insert(key.trim().to_string(), value.to_string());
                idx += 1;
                continue;
            }

            args.push(current.to_string());
            idx += 1;
        }

        Ok((args, env))
    }

    fn summarize_name_list(names: &[String]) -> String {
        if names.is_empty() {
            return "—".to_string();
        }
        let preview = names.iter().take(4).cloned().collect::<Vec<_>>().join(", ");
        if names.len() > 4 {
            format!("{} (+{} más)", preview, names.len() - 4)
        } else {
            preview
        }
    }

    fn format_mcp_overview(overview: ServerMcpOverviewView) -> String {
        if !overview.enabled {
            return match overview.config_path {
                Some(path) => format!(
                    "Este server no tiene MCP configurado todavía.\nConfig MCP: {}\n\nAbre /mcp o /mcp add para usar el picker.\nTambién puedes usar /mcp registry, /mcp add stdio <name> <command> [args...] [--env KEY=VALUE ...], /mcp add http <name> <url> o /mcp add sse <name> <url>.\nDespués puedes aplicar cambios con /mcp reload.",
                    path
                ),
                None => "Este server no tiene MCP configurado.".to_string(),
            };
        }
        if overview.servers.is_empty() {
            return "MCP activo, pero no hay servidores configurados.".to_string();
        }

        let mut lines = vec!["MCP del server:".to_string()];
        if let Some(path) = overview.config_path {
            lines.push(format!("config: {}", path));
        }
        for server in overview.servers {
            lines.push(format!("• {} — {}", server.name, server.display));
            lines.push(format!(
                "  tools: {} · resources: {} · prompts: {}",
                server.tool_count, server.resource_count, server.prompt_count
            ));
            if server.connected {
                if !server.resources.is_empty() {
                    lines.push(format!(
                        "  resources: {}",
                        Self::summarize_name_list(&server.resources)
                    ));
                }
                if !server.prompts.is_empty() {
                    lines.push(format!(
                        "  prompts: {}",
                        Self::summarize_name_list(&server.prompts)
                    ));
                }
            } else if let Some(error) = server.last_error {
                lines.push(format!("  error: {}", truncate_inline(&error, 120)));
            } else if let Some(retry_in_secs) = server.retry_in_secs {
                lines.push(format!("  retry: {}s", retry_in_secs));
            } else {
                lines.push(format!("  state: {}", server.status));
            }
        }
        lines.push(
            "\nUsa /mcp para abrir el hub, /mcp registry para plantillas, /mcp add|remove|reload|file, /mcp connect|disconnect|restart <server>, /mcp resources [server] o /mcp prompts [server]."
                .to_string(),
        );
        lines.join("\n")
    }

    fn format_mcp_action(action: &str, response: ServerMcpActionView) -> String {
        if !response.enabled && response.message.is_none() {
            return "Este server no tiene MCP configurado.".to_string();
        }
        let server = response.server;
        let mut lines = vec![format!(
            "MCP {}: {}\nEstado: {}\nTools: {} · Resources: {} · Prompts: {}",
            action,
            server.name,
            server.display,
            server.tool_count,
            server.resource_count,
            server.prompt_count
        )];
        if let Some(path) = response.config_path {
            lines.push(format!("config: {}", path));
        }
        if let Some(message) = response.message {
            lines.push(message);
        }
        lines.join("\n")
    }

    fn format_mcp_remove(response: ServerMcpRemoveView) -> String {
        let state = if response.enabled {
            "activo"
        } else {
            "sin manager activo"
        };
        if response.ok {
            format!(
                "MCP eliminado: {}\nconfig: {}\nestado MCP: {}",
                response.removed, response.config_path, state
            )
        } else {
            format!(
                "No se pudo eliminar el MCP '{}'.\nconfig: {}",
                response.removed, response.config_path
            )
        }
    }

    fn format_mcp_resources(response: ServerMcpResourcesView) -> String {
        if !response.enabled {
            return "Este server no tiene MCP configurado.".to_string();
        }
        if response.resources.is_empty() {
            return "No hay resources MCP disponibles.".to_string();
        }

        let mut lines = vec![format!(
            "MCP resources disponibles: {}",
            response.resources.len()
        )];
        for resource in response.resources {
            let meta = match resource.mime_type.as_deref() {
                Some(mime) => format!("{} · {}", resource.uri, mime),
                None => resource.uri.clone(),
            };
            lines.push(format!("• [{}] {}", resource.server, resource.name));
            lines.push(format!("  {}", truncate_inline(&meta, 140)));
            if let Some(description) = resource.description {
                let description = description.trim();
                if !description.is_empty() {
                    lines.push(format!("  {}", truncate_inline(description, 140)));
                }
            }
        }
        lines.join("\n")
    }

    fn format_mcp_prompts(response: ServerMcpPromptsView) -> String {
        if !response.enabled {
            return "Este server no tiene MCP configurado.".to_string();
        }
        if response.prompts.is_empty() {
            return "No hay prompts MCP disponibles.".to_string();
        }

        let mut lines = vec![format!(
            "MCP prompts disponibles: {}",
            response.prompts.len()
        )];
        for prompt in response.prompts {
            let args = if prompt.arguments.is_empty() {
                "sin argumentos".to_string()
            } else {
                prompt
                    .arguments
                    .iter()
                    .map(|argument| {
                        if argument.required {
                            argument.name.clone()
                        } else {
                            format!("{}?", argument.name)
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            lines.push(format!("• [{}] {}({})", prompt.server, prompt.name, args));
            if let Some(description) = prompt.description {
                let description = description.trim();
                if !description.is_empty() {
                    lines.push(format!("  {}", truncate_inline(description, 140)));
                }
            }
        }
        lines.join("\n")
    }

    async fn handle_mcp_command_async(&mut self, cmd: &str) -> String {
        if Self::resolved_connection_mode() != "server" {
            return "MCP solo está disponible en modo server. Usa /server <url> primero."
                .to_string();
        }

        let parts: Vec<&str> = cmd.split_whitespace().collect();
        let server_url = Self::resolved_server_url();

        match parts.get(1).copied() {
            None => self.open_mcp_action_picker(false),
            Some("status") => match Self::fetch_server_mcp_overview(&server_url).await {
                Ok(overview) => Self::format_mcp_overview(overview),
                Err(error) => format!("No se pudo leer MCP del server: {}", error),
            },
            Some("help") => "Sintaxis MCP:\n\
                /mcp\n\
                /mcp registry\n\
                /mcp file\n\
                /mcp reload\n\
                /mcp add stdio <name> <command> [args...] [--env KEY=VALUE ...]\n\
                /mcp add http <name> <url>\n\
                /mcp add sse <name> <url>\n\
                /mcp remove <name>\n\
                /mcp connect <server>\n\
                /mcp disconnect <server>\n\
                /mcp restart <server>\n\
                /mcp resources [server]\n\
                /mcp prompts [server]"
                .to_string(),
            Some("file") | Some("config") => match Self::fetch_server_mcp_config_path(&server_url).await
            {
                Ok(view) => format!(
                    "Config MCP del server: {}\n\nSintaxis rápida:\n/mcp add stdio <name> <command> [args...] [--env KEY=VALUE ...]\n/mcp add http <name> <url>\n/mcp add sse <name> <url>\n/mcp remove <name>\n/mcp reload",
                    view.config_path
                ),
                Err(error) => format!("No se pudo resolver la ruta de config MCP: {}", error),
            },
            Some("registry") => self.open_mcp_registry_picker().await,
            Some("reload") => match Self::reload_server_mcp_overview(&server_url).await {
                Ok(overview) => Self::format_mcp_overview(overview),
                Err(error) => format!("No se pudo recargar la config MCP: {}", error),
            },
            Some("add") if parts.get(2).is_none() => self.open_mcp_action_picker(true),
            Some("add") => match parts.get(2).copied() {
                Some("stdio") => match (parts.get(3).copied(), parts.get(4).copied()) {
                    (Some(name), Some(command))
                        if !name.trim().is_empty() && !command.trim().is_empty() =>
                    {
                        match Self::parse_mcp_stdio_args(&parts[5..]) {
                            Ok((args, env)) => {
                                let payload = serde_json::json!({
                                    "name": name.trim(),
                                    "serverType": "stdio",
                                    "command": command.trim(),
                                    "args": args,
                                    "env": env,
                                    "url": serde_json::Value::Null,
                                });
                                match Self::upsert_server_mcp_config(&server_url, payload).await {
                                    Ok(response) => Self::format_mcp_action("guardado", response),
                                    Err(error) => {
                                        format!("No se pudo guardar el MCP '{}': {}", name, error)
                                    }
                                }
                            }
                            Err(error) => error,
                        }
                    }
                    _ => "Usa /mcp add stdio <name> <command> [args...] [--env KEY=VALUE ...]"
                        .to_string(),
                },
                Some("http") | Some("sse") => {
                    let server_type = parts.get(2).copied().unwrap_or("http");
                    match (parts.get(3).copied(), parts.get(4).copied()) {
                        (Some(name), Some(url))
                            if !name.trim().is_empty() && !url.trim().is_empty() =>
                        {
                            let payload = serde_json::json!({
                                "name": name.trim(),
                                "serverType": server_type,
                                "command": serde_json::Value::Null,
                                "args": Vec::<String>::new(),
                                "env": BTreeMap::<String, String>::new(),
                                "url": url.trim(),
                            });
                            match Self::upsert_server_mcp_config(&server_url, payload).await {
                                Ok(response) => Self::format_mcp_action("guardado", response),
                                Err(error) => {
                                    format!("No se pudo guardar el MCP '{}': {}", name, error)
                                }
                            }
                        }
                        _ => format!("Usa /mcp add {} <name> <url>", server_type),
                    }
                }
                _ => "Usa /mcp add stdio <name> <command> [args...] [--env KEY=VALUE ...], /mcp add http <name> <url> o /mcp add sse <name> <url>".to_string(),
            },
            Some("remove") => match parts.get(2).copied() {
                Some(name) if !name.trim().is_empty() => {
                    match Self::remove_server_mcp_config(&server_url, name).await {
                        Ok(response) => Self::format_mcp_remove(response),
                        Err(error) => format!("No se pudo eliminar el MCP '{}': {}", name, error),
                    }
                }
                _ => "Usa /mcp remove <name>".to_string(),
            },
            Some("connect") => match parts.get(2).copied() {
                Some(server_name) if !server_name.trim().is_empty() => {
                    match Self::post_server_mcp_action(&server_url, "connect", server_name).await {
                        Ok(response) => Self::format_mcp_action("connect", response),
                        Err(error) => format!("No se pudo conectar el MCP '{}': {}", server_name, error),
                    }
                }
                _ => "Usa /mcp connect <server>".to_string(),
            },
            Some("disconnect") => match parts.get(2).copied() {
                Some(server_name) if !server_name.trim().is_empty() => match Self::post_server_mcp_action(
                    &server_url,
                    "disconnect",
                    server_name,
                )
                .await
                {
                    Ok(response) => Self::format_mcp_action("disconnect", response),
                    Err(error) => {
                        format!("No se pudo desconectar el MCP '{}': {}", server_name, error)
                    }
                },
                _ => "Usa /mcp disconnect <server>".to_string(),
            },
            Some("restart") => match parts.get(2).copied() {
                Some(server_name) if !server_name.trim().is_empty() => {
                    match Self::post_server_mcp_action(&server_url, "restart", server_name).await {
                        Ok(response) => Self::format_mcp_action("restart", response),
                        Err(error) => format!("No se pudo reiniciar el MCP '{}': {}", server_name, error),
                    }
                }
                _ => "Usa /mcp restart <server>".to_string(),
            },
            Some("resources") => {
                match Self::fetch_server_mcp_resources(&server_url, parts.get(2).copied()).await {
                    Ok(resources) => Self::format_mcp_resources(resources),
                    Err(error) => format!("No se pudieron leer los resources MCP: {}", error),
                }
            }
            Some("prompts") => {
                match Self::fetch_server_mcp_prompts(&server_url, parts.get(2).copied()).await {
                    Ok(prompts) => Self::format_mcp_prompts(prompts),
                    Err(error) => format!("No se pudieron leer los prompts MCP: {}", error),
                }
            }
            Some(other) => format!(
                "Subcomando MCP '{}' inválido. Opciones: /mcp, /mcp registry, /mcp file, /mcp reload, /mcp add ..., /mcp remove <name>, /mcp connect <server>, /mcp disconnect <server>, /mcp restart <server>, /mcp resources [server], /mcp prompts [server]",
                other
            ),
        }
    }

    fn active_model_provider_label(&self) -> String {
        match Self::resolved_connection_mode().as_str() {
            "server" => {
                if let Some(state) = &self.server_backend_state {
                    state.active_model.clone().unwrap_or_else(|| "—".into())
                } else {
                    "sincronizando...".into()
                }
            }
            "offline" => "offline".into(),
            _ => Self::llm_from_env()
                .map(|cfg| cfg.model)
                .unwrap_or_else(|_| "sin modelo".into()),
        }
    }

    fn context_usage_text(&self) -> String {
        let entries = self.session_entries_for_current_context();
        let system_prompt = self.current_system_prompt_for_metrics();
        let metrics = compute_context_window_metrics(
            &entries,
            self.resolved_max_context_tokens(),
            None,
            system_prompt.as_deref(),
            DEFAULT_AUTO_COMPACT_THRESHOLD_PCT,
            Some(self.last_response_tokens_used),
        );
        let latest_usage = latest_assistant_token_usage(&entries);
        let pct = metrics.auto_compact_percent_of_threshold.min(999);
        if let (Some(last_in), Some(last_out)) = (latest_usage.input, latest_usage.output) {
            format!(
                "{}/{} ctx est · {}% · in {} · out {}",
                compact_token_count(metrics.estimated_context_tokens as u64),
                compact_token_count(metrics.max_context_tokens as u64),
                pct,
                compact_token_count(last_in),
                compact_token_count(last_out),
            )
        } else if let Some(last_tok) = metrics.last_response_tokens_used.filter(|&t| t > 0) {
            format!(
                "{}/{} ctx est · {}% · +{}",
                compact_token_count(metrics.estimated_context_tokens as u64),
                compact_token_count(metrics.max_context_tokens as u64),
                pct,
                compact_token_count(last_tok as u64),
            )
        } else {
            format!(
                "{}/{} ctx est · {}%",
                compact_token_count(metrics.estimated_context_tokens as u64),
                compact_token_count(metrics.max_context_tokens as u64),
                pct,
            )
        }
    }

    fn context_meter_text(&self) -> String {
        let model = self.active_model_provider_label();
        let ctx = self.context_usage_text();
        format!("{model} · {ctx}")
    }

    fn resolved_max_context_tokens(&self) -> usize {
        if let Ok(value) = std::env::var("CODEX_MAX_CONTEXT_TOKENS") {
            if let Ok(parsed) = value.trim().parse::<usize>() {
                if parsed > 0 {
                    return parsed;
                }
            }
        }

        if let Some(configured) = Self::current_client_workspace_max_context_tokens() {
            return configured;
        }

        if let Some(state) = &self.server_backend_state {
            if let Some(provider) = state
                .providers
                .iter()
                .find(|provider| provider.id == state.active_provider_id)
            {
                if let Some(size) = provider.context_size.filter(|value| *value > 0) {
                    return size as usize;
                }
            }
        }

        if let Some(path) = find_server_config_path() {
            load_dotenv_for_path(path.parent());
            if let Ok(content) = std::fs::read_to_string(path) {
                if let Ok(config) = toml::from_str::<CodexServerToml>(&content) {
                    let requested_active = config
                        .backend
                        .as_ref()
                        .and_then(|backend| backend.active_provider.as_deref())
                        .map(expand_env_placeholders);
                    if let Some(providers) = config.providers {
                        if let Some(active_id) = requested_active
                            .filter(|id| providers.contains_key(id))
                            .or_else(|| providers.get("default").map(|_| "default".to_string()))
                            .or_else(|| providers.keys().next().cloned())
                        {
                            if let Some(provider) = providers.get(&active_id) {
                                let active_model = provider
                                    .model_name
                                    .as_ref()
                                    .or(provider.model.as_ref())
                                    .map(|value| expand_env_placeholders(value))
                                    .map(|value| value.trim().to_string())
                                    .filter(|value| !value.is_empty());
                                if let Some(size) = active_model
                                    .as_deref()
                                    .and_then(|model| {
                                        provider.model_context_sizes.get(model).copied().or_else(
                                            || {
                                                provider.model_context_sizes.iter().find_map(
                                                    |(known_model, size)| {
                                                        known_model
                                                            .rsplit_once('/')
                                                            .map(|(_, suffix)| suffix == model)
                                                            .or_else(|| {
                                                                model.rsplit_once('/').map(
                                                                    |(_, suffix)| {
                                                                        suffix
                                                                            == known_model.as_str()
                                                                    },
                                                                )
                                                            })
                                                            .filter(|matches| *matches)
                                                            .map(|_| *size)
                                                    },
                                                )
                                            },
                                        )
                                    })
                                    .filter(|value| *value > 0)
                                {
                                    return size as usize;
                                }
                                if let Some(size) = provider.context_size.filter(|value| *value > 0)
                                {
                                    return size as usize;
                                }

                                let url = provider.base_url.as_deref().unwrap_or("").to_lowercase();
                                let provider_kind =
                                    provider.provider.as_deref().unwrap_or("").to_lowercase();
                                if url.contains("anthropic")
                                    || url.contains("minimax")
                                    || provider_kind.contains("anthropic")
                                    || provider_kind.contains("minimax")
                                {
                                    return 200_000;
                                }
                            }
                        }
                    } else if let Some(llm) = config.llm {
                        let active_model = llm
                            .model_name
                            .as_ref()
                            .or(llm.model.as_ref())
                            .map(|value| expand_env_placeholders(value))
                            .map(|value| value.trim().to_string())
                            .filter(|value| !value.is_empty());
                        if let Some(size) = active_model
                            .as_deref()
                            .and_then(|model| {
                                llm.model_context_sizes.get(model).copied().or_else(|| {
                                    llm.model_context_sizes.iter().find_map(
                                        |(known_model, size)| {
                                            known_model
                                                .rsplit_once('/')
                                                .map(|(_, suffix)| suffix == model)
                                                .or_else(|| {
                                                    model.rsplit_once('/').map(|(_, suffix)| {
                                                        suffix == known_model.as_str()
                                                    })
                                                })
                                                .filter(|matches| *matches)
                                                .map(|_| *size)
                                        },
                                    )
                                })
                            })
                            .filter(|value| *value > 0)
                        {
                            return size as usize;
                        }
                        if let Some(size) = llm.context_size.filter(|value| *value > 0) {
                            return size as usize;
                        }
                    }
                }
            }
        }

        DEFAULT_MAX_CONTEXT_TOKENS
    }

    fn push_system_message(&mut self, content: impl Into<String>) {
        if let Some(s) = self.active_session_mut() {
            s.messages.push(ChatMessage {
                id: uuid::Uuid::new_v4().to_string(),
                role: MessageRole::System,
                content: content.into(),
                thinking: None,
                tools: vec![],
                attachments: vec![],

                timestamp: chrono::Local::now().into(),
            });
        }
    }

    fn push_user_message(&mut self, content: impl Into<String>) {
        if let Some(s) = self.active_session_mut() {
            s.messages.push(ChatMessage {
                id: uuid::Uuid::new_v4().to_string(),
                role: MessageRole::User,
                content: content.into(),
                thinking: None,
                tools: vec![],
                attachments: vec![],
                timestamp: chrono::Local::now().into(),
            });
        }
    }

    fn inject_away_summary_if_needed(&mut self) {
        let s = match self.active_session_mut() {
            Some(s) => s,
            None => return,
        };

        let Some(session_entry) = s.session.as_ref() else {
            return;
        };

        s.messages.retain(|message| {
            !matches!(message.role, MessageRole::System)
                || !message.content.starts_with(AWAY_SUMMARY_PREFIX)
        });

        let updated_at = chrono::DateTime::parse_from_rfc3339(&session_entry.last_updated)
            .map(|dt| dt.with_timezone(&chrono::Utc))
            .unwrap_or_else(|_| chrono::Utc::now());
        let created_at = chrono::DateTime::parse_from_rfc3339(&session_entry.created_at)
            .map(|dt| dt.with_timezone(&chrono::Utc))
            .unwrap_or_else(|_| updated_at);
        let temp_session = Session {
            id: session_entry.id.clone(),
            name: session_entry
                .title
                .clone()
                .unwrap_or_else(|| "Blazer Session".into()),
            preview: session_entry.preview.clone(),
            mode: s.mode.clone(),
            workspace: session_entry
                .project_dir
                .clone()
                .unwrap_or_else(|| ".".into()),
            created_at,
            updated_at,
            message_count: s
                .messages
                .iter()
                .filter(|m| matches!(m.role, MessageRole::User | MessageRole::Assistant))
                .count(),
            ephemeral: false,
        };

        let Some(summary) = build_away_summary(&temp_session, &s.messages, chrono::Utc::now())
        else {
            return;
        };

        s.messages.push(ChatMessage {
            id: uuid::Uuid::new_v4().to_string(),
            role: MessageRole::System,
            content: summary,
            thinking: None,
            tools: vec![],
            attachments: vec![],
            timestamp: chrono::Local::now().into(),
        });
    }
}

/// Returns a human-readable relative time string for an RFC3339 timestamp.
/// E.g. "hace 2h", "hace 3d", "hace 1s", "ahora mismo".

impl App {
    fn ensure_session(&mut self) -> &SessionIndexEntry {
        if self
            .active_session()
            .and_then(|s| s.session.as_ref())
            .is_none()
        {
            if let Some(s) = self.active_session_mut() {
                let now = chrono::Utc::now().to_rfc3339();
                s.session = Some(SessionIndexEntry {
                    id: uuid::Uuid::new_v4().to_string(),
                    title: Some("Blazer Session".into()),
                    preview: None,
                    project_dir: Some(".".into()),
                    created_at: now.clone(),
                    last_updated: now,
                });
            }
        }
        self.active_session()
            .and_then(|s| s.session.as_ref())
            .expect("session must exist")
    }

    fn reset_runtime_state(&mut self) {
        if let Some(s) = self.active_session_mut() {
            s.messages.clear();
            s.scroll_offset = 0;
            s.streaming_response = None;
            s.agent_host_tx = None;
            s.pending_approvals.clear();
            s.pending_user_question = None;
            s.denied_tool_ids.clear();
            s.active_tool_catalog.clear();
            s.tool_start_times.clear();
            s.collapsed_thinking.clear();
            s.collapsed_tools.clear();
            s.session_approved.clear();
        }
        self.server_ws_tx = None;
        self.command_queue.clear();
        self.last_response_tokens_used = 0;
        self.modal = None;
        self.modal_scroll = 0;
        self.command_menu_selected = None;
        self.mention_popup_selected = None;
        self.pending_approval_click = None;
        self.deny_input = None;
        self.deny_input_cursor = 0;
        self.chat_area = None;
        self.selectable_chat_area = None;
        self.scroll_area = None;
        self.clear_selection();
        self.pending_selection_copy = false;
        self.mouse_dragged = false;
        self.status = AppStatus::Ready;
    }

    fn clear_selection(&mut self) {
        self.selection_anchor = None;
        self.selection_focus = None;
        self.selection_text.clear();
    }

    fn clear_input_selection(&mut self) {
        self.input_selection_anchor = None;
    }

    fn input_selection_range(&self) -> Option<(usize, usize)> {
        let anchor = self.input_selection_anchor?;
        let cursor = self.active_session().map(|s| s.input_cursor)?;
        if anchor == cursor {
            return None;
        }
        Some((anchor.min(cursor), anchor.max(cursor)))
    }

    fn input_selection_text(&self) -> Option<String> {
        let (start, end) = self.input_selection_range()?;
        self.active_session()?
            .input
            .get(start..end)
            .map(str::to_string)
    }

    fn set_input_cursor(&mut self, new_cursor: usize, extend_selection: bool) {
        let input_len = self.active_session().map_or(0, |s| s.input.len());
        let old_cursor = self.active_session().map_or(0, |s| s.input_cursor);
        let new_cursor = new_cursor.min(input_len);
        if extend_selection {
            if self.input_selection_anchor.is_none() {
                self.input_selection_anchor = Some(old_cursor);
            }
        }
        if let Some(s) = self.active_session_mut() {
            s.input_cursor = new_cursor;
        }
        if extend_selection {
            if self.input_selection_anchor == Some(new_cursor) {
                self.clear_input_selection();
            }
        } else {
            self.clear_input_selection();
        }
    }

    /// Move the input cursor up (-1) or down (+1) within wrapped lines.
    /// Returns true if the cursor moved (caller should NOT scroll), false if
    /// we're already on the first/last visual line (caller should scroll).
    fn move_input_cursor_vertical(&mut self, delta: i32) -> bool {
        let available = self.last_input_available_width;
        if available == 0 {
            return false;
        }
        {
            let s = match self.active_session_mut() {
                Some(s) => s,
                None => return false,
            };
            let chars: Vec<char> = s.input.chars().collect();
            let ranges = wrap_char_ranges(&chars, available);
            if ranges.len() <= 1 {
                return false;
            }
            let cursor_char_idx = s.input[..s.input_cursor].chars().count();
            let current_line = ranges
                .iter()
                .position(|&(s, e)| cursor_char_idx >= s && cursor_char_idx <= e)
                .unwrap_or(0);
            let col = cursor_char_idx.saturating_sub(ranges[current_line].0);
            let target_line = if delta < 0 {
                if current_line == 0 {
                    return false;
                }
                current_line - 1
            } else {
                if current_line == ranges.len() - 1 {
                    return false;
                }
                current_line + 1
            };
            let (ts, te) = ranges[target_line];
            let target_char_idx = (ts + col).min(te);
            let byte_offset = s
                .input
                .char_indices()
                .nth(target_char_idx)
                .map(|(b, _)| b)
                .unwrap_or(s.input.len());
            s.input_cursor = byte_offset;
        }
        self.clear_input_selection();
        true
    }

    fn delete_input_selection(&mut self) -> bool {
        let Some((start, end)) = self.input_selection_range() else {
            return false;
        };

        if let Some(s) = self.active_session_mut() {
            delete_range(&mut s.input, start, end);
            s.input_cursor = start;
        }
        self.clear_input_selection();
        self.refresh_command_menu();

        if self.mention_popup_selected.is_some() {
            if let Some(s) = self.active_session() {
                let before = &s.input[..s.input_cursor];
                if !before.contains('@') || self.filtered_mentions().is_empty() {
                    self.mention_popup_selected = None;
                }
            }
        }

        true
    }

    fn queued_command_preview(&self) -> Option<String> {
        let queued = self.command_queue.peek()?;
        let summary = match queued {
            QueuedCommand::SlashCommand(cmd) => format!("slash {}", cmd),
            QueuedCommand::UserMessage(message) => message,
        };
        Some(truncate_inline(&summary, 120))
    }

    fn queue_next_command_into_input(&mut self) -> bool {
        let Some(next) = self.command_queue.pop() else {
            return false;
        };

        match next {
            QueuedCommand::SlashCommand(cmd) | QueuedCommand::UserMessage(cmd) => {
                self.prefill_input(cmd);
            }
        }
        true
    }

    fn has_persisted_context_entries(entries: &[SessionEntry]) -> bool {
        entries.iter().any(|entry| {
            matches!(
                entry,
                SessionEntry::User { .. }
                    | SessionEntry::Assistant { .. }
                    | SessionEntry::Compaction { .. }
                    | SessionEntry::ToolCall { .. }
                    | SessionEntry::Attachment { .. }
                    | SessionEntry::Artifact { .. }
            )
        })
    }

    /// Convert JSONL SessionEntries to the ChatMessage vec used by the TUI.
    /// Only produces User, Assistant, ToolCall and Compaction entries as chat
    /// messages; structural entries (SessionStart, SessionMeta, CompactionLink,
    /// Attachment, Artifact) are skipped or aggregated.
    fn session_entries_to_chat_messages(entries: &[SessionEntry]) -> Vec<ChatMessage> {
        use codex_common::ChatAttachment;

        let mut messages: Vec<ChatMessage> = Vec::new();
        let mut pending_attachments: Vec<ChatAttachment> = Vec::new();

        for entry in entries {
            match entry {
                SessionEntry::User { content, ts } => {
                    let timestamp = chrono::DateTime::parse_from_rfc3339(ts)
                        .map(|dt| dt.with_timezone(&chrono::Utc))
                        .unwrap_or_else(|_| chrono::Utc::now());
                    messages.push(ChatMessage {
                        id: uuid::Uuid::new_v4().to_string(),
                        role: MessageRole::User,
                        content: content.clone(),
                        thinking: None,
                        tools: vec![],
                        attachments: std::mem::take(&mut pending_attachments),
                        timestamp,
                    });
                }
                SessionEntry::Assistant {
                    content,
                    thinking,
                    ts,
                    ..
                } => {
                    let timestamp = chrono::DateTime::parse_from_rfc3339(ts)
                        .map(|dt| dt.with_timezone(&chrono::Utc))
                        .unwrap_or_else(|_| chrono::Utc::now());
                    messages.push(ChatMessage {
                        id: uuid::Uuid::new_v4().to_string(),
                        role: MessageRole::Assistant,
                        content: content.clone(),
                        thinking: thinking.clone(),
                        tools: vec![],
                        attachments: vec![],
                        timestamp,
                    });
                }
                SessionEntry::ToolCall {
                    name,
                    args,
                    result,
                    ts,
                } => {
                    let timestamp = chrono::DateTime::parse_from_rfc3339(ts)
                        .map(|dt| dt.with_timezone(&chrono::Utc))
                        .unwrap_or_else(|_| chrono::Utc::now());
                    // Attach to the last assistant message if there is one
                    if let Some(last_assistant) = messages
                        .iter_mut()
                        .rev()
                        .find(|m| matches!(m.role, MessageRole::Assistant))
                    {
                        last_assistant.tools.push(ToolExecution {
                            id: uuid::Uuid::new_v4().to_string(),
                            tool_name: name.clone(),
                            args: args.clone(),
                            status: ToolStatus::Success { duration_ms: 0 },
                            result: Some(ToolExecutionResult {
                                success: true,
                                output: result.clone(),
                                error: None,
                                metadata: ToolMetadata {
                                    duration_ms: 0,
                                    bytes_read: None,
                                    bytes_written: None,
                                    files_affected: vec![],
                                },
                            }),
                        });
                    } else {
                        // Orphaned tool call — create a synthetic assistant message
                        messages.push(ChatMessage {
                            id: uuid::Uuid::new_v4().to_string(),
                            role: MessageRole::Assistant,
                            content: String::new(),
                            thinking: None,
                            tools: vec![ToolExecution {
                                id: uuid::Uuid::new_v4().to_string(),
                                tool_name: name.clone(),
                                args: args.clone(),
                                status: ToolStatus::Success { duration_ms: 0 },
                                result: Some(ToolExecutionResult {
                                    success: true,
                                    output: result.clone(),
                                    error: None,
                                    metadata: ToolMetadata {
                                        duration_ms: 0,
                                        bytes_read: None,
                                        bytes_written: None,
                                        files_affected: vec![],
                                    },
                                }),
                            }],
                            attachments: vec![],
                            timestamp,
                        });
                    }
                }
                SessionEntry::Compaction { summary, ts, .. } => {
                    let timestamp = chrono::DateTime::parse_from_rfc3339(&ts)
                        .map(|dt| dt.with_timezone(&chrono::Utc))
                        .unwrap_or_else(|_| chrono::Utc::now());
                    messages.push(ChatMessage {
                        id: uuid::Uuid::new_v4().to_string(),
                        role: MessageRole::System,
                        content: format!("[Compactado]\n{}", summary),
                        thinking: None,
                        tools: vec![],
                        attachments: vec![],
                        timestamp,
                    });
                }
                SessionEntry::Attachment {
                    file_id,
                    original_name,
                    stored_path,
                    mime_type,
                    kind,
                    size_bytes,
                    ..
                } => {
                    pending_attachments.push(ChatAttachment {
                        id: file_id.clone(),
                        name: original_name.clone(),
                        mime_type: Some(mime_type.clone()),
                        kind: Some(kind.clone()),
                        relative_path: Some(stored_path.clone()),
                        size_bytes: Some(*size_bytes),
                    });
                }
                // SessionStart, SessionMeta, CompactionLink, Artifact → skip
                _ => {}
            }
        }

        messages
    }

    fn start_new_session(&mut self, reason: Option<&str>) {
        let name = format!("Blazer Session {}", chrono::Local::now().format("%H:%M"));
        let now = chrono::Utc::now().to_rfc3339();
        if let Some(s) = self.active_session_mut() {
            s.session = Some(SessionIndexEntry {
                id: uuid::Uuid::new_v4().to_string(),
                title: Some(name.clone()),
                preview: None,
                project_dir: Some(".".into()),
                created_at: now.clone(),
                last_updated: now,
            });
        }
        self.reset_runtime_state();
        self.add_welcome_message();
        if let Some(reason) = reason {
            self.push_system_message(reason);
        }
        self.save_history();
    }

    fn refresh_command_menu(&mut self) {
        let input_empty = self
            .active_session()
            .map_or(true, |s| slash_menu_query(&s.input).is_none());
        if input_empty {
            self.command_menu_selected = None;
            return;
        }

        let filtered = self.filtered_commands();
        let selected = self.command_menu_selected.unwrap_or(0);
        self.command_menu_selected = Some(if filtered.is_empty() {
            0
        } else {
            selected.min(filtered.len() - 1)
        });
    }

    fn execute_or_queue_command(&mut self, cmd: String) {
        let command = cmd.split_whitespace().next().unwrap_or_default();
        let immediate_while_busy = matches!(
            command,
            "/clear"
                | "/c"
                | "/mode"
                | "/m"
                | "/thinking"
                | "/t"
                | "/effort"
                | "/e"
                | "/attach"
                | "/att"
                | "/sessions"
                | "/ls"
                | "/help"
                | "/h"
                | "/?"
        );
        if matches!(
            self.status,
            AppStatus::Generating | AppStatus::WaitingApproval | AppStatus::WaitingUserInput
        ) && !immediate_while_busy
            || matches!(command, "/compact" | "/cmp" | "/mcp")
        {
            let priority = if matches!(command, "/compact" | "/cmp") {
                CommandPriority::High
            } else {
                CommandPriority::Normal
            };
            self.command_queue
                .push(QueuedCommand::SlashCommand(cmd), priority);
        } else {
            self.handle_command(&cmd);
        }
    }

    async fn process_next_queued_command(&mut self) {
        if !matches!(self.status, AppStatus::Ready) || self.modal.is_some() {
            return;
        }

        let Some(next) = self.command_queue.pop() else {
            return;
        };

        match next {
            QueuedCommand::SlashCommand(cmd) => self.handle_command_async(&cmd).await,
            QueuedCommand::UserMessage(message) => {
                if let Some(s) = self.active_session_mut() {
                    s.input = message;
                    s.input_cursor = s.input.len();
                }
                self.handle_submit().await;
            }
        }
    }

    fn refilter_model_picker(modal: &mut ModelPickerModal) {
        let filter = modal.filter.trim();
        modal.regex_error = None;

        if filter.is_empty() {
            modal.filtered_indices = (0..modal.all_models.len()).collect();
        } else {
            let regexes = filter
                .split_whitespace()
                .map(|fragment| RegexBuilder::new(fragment).case_insensitive(true).build())
                .collect::<std::result::Result<Vec<_>, _>>();

            match regexes {
                Ok(regexes) => {
                    modal.filtered_indices = modal
                        .all_models
                        .iter()
                        .enumerate()
                        .filter(|(_, model)| regexes.iter().all(|regex| regex.is_match(model)))
                        .map(|(idx, _)| idx)
                        .collect();
                }
                Err(error) => {
                    modal.filtered_indices.clear();
                    modal.regex_error = Some(error.to_string());
                }
            }
        }

        if modal.filtered_indices.is_empty() {
            modal.selected = 0;
            modal.scroll = 0;
        } else {
            modal.selected = modal.selected.min(modal.filtered_indices.len() - 1);
            modal.scroll = modal.scroll.min(modal.selected);
        }
    }

    fn update_model_picker_filter(&mut self, push: Option<char>, backspace: bool) -> bool {
        let Some(AppModal::ModelPicker(modal)) = self.modal.as_mut() else {
            return false;
        };

        if let Some(ch) = push {
            modal.filter.push(ch);
        } else if backspace {
            modal.filter.pop();
        }

        Self::refilter_model_picker(modal);
        true
    }

    fn current_model_picker_model(&self) -> Option<String> {
        let Some(AppModal::ModelPicker(modal)) = self.modal.as_ref() else {
            return None;
        };
        let model_idx = *modal.filtered_indices.get(modal.selected)?;
        modal.all_models.get(model_idx).cloned()
    }

    fn normalize_reasoning_effort_arg(value: &str) -> std::result::Result<Option<String>, String> {
        let normalized = value.trim().to_lowercase();
        if normalized.is_empty()
            || matches!(normalized.as_str(), "auto" | "default" | "clear" | "off")
        {
            return Ok(None);
        }

        if matches!(
            normalized.as_str(),
            "minimal" | "low" | "medium" | "high" | "max" | "none" | "xhigh"
        ) {
            return Ok(Some(normalized));
        }

        Err(format!(
            "Effort '{}' desconocido. Valores posibles: auto | none | minimal | low | medium | high | max | xhigh",
            value
        ))
    }

    fn current_reasoning_effort_status(&mut self) -> String {
        match Self::resolved_connection_mode().as_str() {
            "server" => match self.refresh_server_backend_state() {
                Ok(state) => {
                    let current = state
                        .providers
                        .iter()
                        .find(|provider| provider.id == state.active_provider_id)
                        .and_then(|provider| provider.reasoning_effort.clone())
                        .unwrap_or_else(|| "auto".into());
                    format!(
                        "Reasoning effort actual: {}  ·  provider: {}",
                        current,
                        Self::server_provider_display_name(&state)
                    )
                }
                Err(error) => format!("No se pudo leer el effort del server: {}", error),
            },
            _ => match Self::current_client_connection() {
                Ok(connection) => {
                    let current = connection.reasoning_effort.unwrap_or_else(|| "auto".into());
                    format!("Reasoning effort actual: {}", current)
                }
                Err(error) => format!("No se pudo leer el effort: {}", error),
            },
        }
    }

    fn set_reasoning_effort_for_current_connection(&mut self, value: Option<&str>) -> String {
        let Some(value) = value else {
            return self.current_reasoning_effort_status();
        };

        let effort = match Self::normalize_reasoning_effort_arg(value) {
            Ok(effort) => effort,
            Err(error) => return error,
        };

        let label = effort.as_deref().unwrap_or("auto");

        // Warn if the chosen effort isn't valid for the current provider/model
        let provider_warning = if let Some(effort_str) = effort.as_deref() {
            let (provider_id, model) = self.server_backend_state.as_ref()
                .map(|s| {
                    let pid = s.active_provider_id.clone();
                    let mid = s.active_model.clone().unwrap_or_default();
                    (pid, mid)
                })
                .unwrap_or_default();
            let (valid, provider_name) = valid_efforts_for_provider(&provider_id, &model);
            if !valid.contains(&effort_str) {
                Some(format!(
                    "  ⚠ '{}' podría no ser válido para {} — valores recomendados: {}",
                    effort_str, provider_name, valid.join(" | ")
                ))
            } else {
                None
            }
        } else {
            None
        };

        match Self::resolved_connection_mode().as_str() {
            "server" => {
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

                match active_provider_id {
                    Some(provider_id) => match Self::update_server_backend_reasoning_effort(
                        &server_url,
                        &provider_id,
                        effort.as_deref(),
                    ) {
                        Ok(updated) => {
                            self.update_server_backend_cache(updated.clone());
                            let base = format!(
                                "Reasoning effort activo: {}  ·  provider: {}",
                                label,
                                Self::server_provider_display_name(&updated)
                            );
                            if let Some(warn) = provider_warning {
                                format!("{}{}", base, warn)
                            } else {
                                base
                            }
                        }
                        Err(error) => {
                            format!(
                                "No se pudo cambiar el reasoning effort en el server: {}",
                                error
                            )
                        }
                    },
                    None => "No se pudo resolver el provider activo del server.".into(),
                }
            }
            _ => match self.update_client_connection(|connection| {
                connection.mode = Some("direct".into());
                connection.reasoning_effort = effort.clone();
            }) {
                Ok(path) => {
                    let base = format!("Reasoning effort activo: {}  —  guardado en {}", label, path);
                    if let Some(warn) = provider_warning {
                        format!("{}{}", base, warn)
                    } else {
                        base
                    }
                }
                Err(error) => format!("No se pudo guardar el reasoning effort: {}", error),
            },
        }
    }

    fn set_model_for_current_connection(&mut self, model: &str) -> String {
        let trimmed = model.trim();
        if trimmed.is_empty() {
            return "Usa /model <model-id>".into();
        }

        match Self::resolved_connection_mode().as_str() {
            "server" => {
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

                match active_provider_id {
                    Some(provider_id) => {
                        match Self::select_server_backend(&server_url, &provider_id, Some(trimmed))
                        {
                            Ok(updated) => {
                                self.update_server_backend_cache(updated.clone());
                                let _ = self.remember_server_backend_selection(
                                    &updated.active_provider_id,
                                    updated.active_model.as_deref().or(Some(trimmed)),
                                );
                                let active_model = updated
                                    .active_model
                                    .clone()
                                    .unwrap_or_else(|| trimmed.to_string());
                                format!(
                                    "Modelo activo en server: {}  ·  provider: {}",
                                    active_model,
                                    Self::server_provider_display_name(&updated)
                                )
                            }
                            Err(error) => {
                                format!("No se pudo cambiar el modelo en el server: {}", error)
                            }
                        }
                    }
                    None => "No se pudo resolver el provider activo del server.".into(),
                }
            }
            _ => match self.update_client_connection(|connection| {
                connection.mode = Some("direct".into());
                connection.model = Some(trimmed.to_string());
                connection.model_name = None;
            }) {
                Ok(path) => format!("Modelo activo: {}  —  guardado en {}", trimmed, path),
                Err(error) => format!("No se pudo guardar el modelo: {}", error),
            },
        }
    }

    fn open_model_picker_modal(
        &mut self,
        title: impl Into<String>,
        subtitle: impl Into<String>,
        models: Vec<String>,
        current_model: Option<String>,
    ) -> String {
        if models.is_empty() {
            return "El provider actual no anunció modelos para mostrar.".into();
        }

        let selected = current_model
            .as_ref()
            .and_then(|current| models.iter().position(|model| model == current))
            .unwrap_or(0);

        self.modal = Some(AppModal::ModelPicker(ModelPickerModal {
            title: title.into(),
            subtitle: subtitle.into(),
            all_models: models.clone(),
            filtered_indices: (0..models.len()).collect(),
            filter: String::new(),
            regex_error: None,
            selected,
            scroll: 0,
        }));
        self.modal_scroll = 0;
        "Selector de modelos abierto. Usa ↑↓ y Enter para elegir, escribe para filtrar.".into()
    }

    fn apply_mode_selection(&mut self, idx: usize) {
        let modes = [
            ("ask", "✋ Ask before"),
            ("edit", "✍ Edit auto"),
            ("auto", "⚡ Auto"),
            ("plan", "📋 Plan"),
            ("chat", "💬 Chat"),
        ];
        if let Some(&(new_mode, _)) = modes.get(idx) {
            if let Some(s) = self.active_session_mut() {
                s.mode = new_mode.to_string();
            }
            self.push_system_message(&format!("Modo cambiado a: {}", self.display_mode_name()));
        }
        self.mode_menu_selected = None;
    }

    fn open_mode_picker(&mut self) {
        let modes = ["ask", "edit", "auto", "plan", "chat"];
        let selected = modes
            .iter()
            .position(|mode| *mode == self.display_mode_name())
            .unwrap_or(4);
        self.mode_menu_selected = Some(selected);
    }

    fn open_model_picker(&mut self) -> String {
        match Self::resolved_connection_mode().as_str() {
            "server" => {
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

                match active_provider_id {
                    Some(provider_id) => {
                        let refreshed =
                            Self::refresh_server_backend_models(&server_url, &provider_id);
                        let state = match refreshed {
                            Ok(state) => {
                                self.update_server_backend_cache(state.clone());
                                state
                            }
                            Err(refresh_error) => match self.refresh_server_backend_state() {
                                Ok(state) => {
                                    let picker_msg = if let Some(provider) = state
                                        .providers
                                        .iter()
                                        .find(|provider| provider.id == state.active_provider_id)
                                    {
                                        self.open_model_picker_modal(
                                            format!(
                                                "Modelos de {}",
                                                provider_kind_label(&provider.provider)
                                            ),
                                            format!(
                                                "Server {}  │  {}  │  lista cacheada",
                                                server_url,
                                                provider_kind_label(&provider.provider)
                                            ),
                                            provider.models.clone(),
                                            state.active_model.clone(),
                                        )
                                    } else {
                                        "No se encontró el provider activo en la respuesta del server.".into()
                                    };
                                    return format!(
                                        "{}\nNo se pudieron refrescar modelos ahora mismo: {}",
                                        picker_msg, refresh_error
                                    );
                                }
                                Err(snapshot_error) => {
                                    return format!(
                                        "No se pudieron leer los modelos del server: {} (refresh también falló: {})",
                                        snapshot_error, refresh_error
                                    );
                                }
                            },
                        };

                        if let Some(provider) = state
                            .providers
                            .iter()
                            .find(|provider| provider.id == state.active_provider_id)
                        {
                            self.open_model_picker_modal(
                                format!("Modelos de {}", provider_kind_label(&provider.provider)),
                                format!(
                                    "Server {}  │  {}",
                                    server_url,
                                    provider_kind_label(&provider.provider)
                                ),
                                provider.models.clone(),
                                state.active_model.clone(),
                            )
                        } else {
                            "No se encontró el provider activo en la respuesta del server.".into()
                        }
                    }
                    None => "No se pudo resolver el provider activo del server.".into(),
                }
            }
            _ => match Self::active_provider_config() {
                Ok(provider_config) => match tokio::task::block_in_place(|| {
                    tokio::runtime::Handle::current()
                        .block_on(fetch_openai_compat_models(&provider_config))
                }) {
                    Ok(models) => self.open_model_picker_modal(
                        "Modelos directos",
                        provider_config.base_url.clone(),
                        models,
                        provider_config.model_name.clone(),
                    ),
                    Err(error) => format!("No se pudieron consultar modelos: {}", error),
                },
                Err(error) => format!("Configura primero el provider: {}", error),
            },
        }
    }

    fn move_model_picker_selection(&mut self, delta: isize) -> bool {
        let Some(AppModal::ModelPicker(modal)) = self.modal.as_mut() else {
            return false;
        };
        if modal.filtered_indices.is_empty() {
            return true;
        }

        let len = modal.filtered_indices.len() as isize;
        let current = modal.selected as isize;
        let next = (current + delta).clamp(0, len - 1) as usize;
        modal.selected = next;
        true
    }

    async fn confirm_model_picker(&mut self) -> bool {
        let Some(AppModal::ModelPicker(_)) = self.modal.as_ref() else {
            return false;
        };
        let Some(model) = self.current_model_picker_model() else {
            self.push_system_message("No hay modelos que coincidan con el filtro actual.");
            return true;
        };

        self.close_modal();
        let message = self.set_model_for_current_connection(&model);
        self.push_system_message(message);
        true
    }

    fn open_provider_picker_modal(
        &mut self,
        title: impl Into<String>,
        subtitle: impl Into<String>,
        entries: Vec<ProviderPickerEntry>,
    ) -> String {
        if entries.is_empty() {
            return "No hay providers disponibles para mostrar.".into();
        }

        let selected = entries.iter().position(|entry| entry.current).unwrap_or(0);
        self.modal = Some(AppModal::ProviderPicker(ProviderPickerModal {
            title: title.into(),
            subtitle: subtitle.into(),
            filtered_indices: (0..entries.len()).collect(),
            entries,
            filter: String::new(),
            regex_error: None,
            selected,
            scroll: 0,
            api_key_step: None,
        }));
        self.modal_scroll = 0;
        String::new()
    }

    fn refilter_provider_picker(modal: &mut ProviderPickerModal) {
        let filter = modal.filter.trim();
        modal.regex_error = None;

        if filter.is_empty() {
            modal.filtered_indices = (0..modal.entries.len()).collect();
        } else {
            let regexes = filter
                .split_whitespace()
                .map(|fragment| RegexBuilder::new(fragment).case_insensitive(true).build())
                .collect::<std::result::Result<Vec<_>, _>>();

            match regexes {
                Ok(regexes) => {
                    modal.filtered_indices = modal
                        .entries
                        .iter()
                        .enumerate()
                        .filter(|(_, entry)| {
                            let haystack =
                                format!("{} {} {}", entry.label, entry.detail, entry.provider_id);
                            regexes.iter().all(|regex| regex.is_match(&haystack))
                        })
                        .map(|(idx, _)| idx)
                        .collect();
                }
                Err(error) => {
                    modal.filtered_indices.clear();
                    modal.regex_error = Some(error.to_string());
                }
            }
        }

        if modal.filtered_indices.is_empty() {
            modal.selected = 0;
            modal.scroll = 0;
        } else {
            modal.selected = modal.selected.min(modal.filtered_indices.len() - 1);
            modal.scroll = modal.scroll.min(modal.selected);
        }
    }

    fn update_provider_picker_filter(&mut self, push: Option<char>, backspace: bool) -> bool {
        let Some(AppModal::ProviderPicker(modal)) = self.modal.as_mut() else {
            return false;
        };

        // When in API key step, route input to the key field instead of the filter.
        if let Some(ref mut step) = modal.api_key_step {
            if let Some(ch) = push {
                step.input.insert(step.cursor, ch);
                step.cursor += ch.len_utf8();
            } else if backspace && step.cursor > 0 {
                let new_cur = prev_char_boundary(&step.input, step.cursor);
                step.input.remove(new_cur);
                step.cursor = new_cur;
            }
            return true;
        }

        if let Some(ch) = push {
            modal.filter.push(ch);
        } else if backspace {
            modal.filter.pop();
        }

        Self::refilter_provider_picker(modal);
        true
    }

    fn move_provider_picker_selection(&mut self, delta: isize) -> bool {
        let Some(AppModal::ProviderPicker(modal)) = self.modal.as_mut() else {
            return false;
        };
        if modal.filtered_indices.is_empty() {
            return true;
        }

        let len = modal.filtered_indices.len() as isize;
        let current = modal.selected as isize;
        modal.selected = (current + delta).clamp(0, len - 1) as usize;
        true
    }

    fn current_provider_picker_entry(&self) -> Option<ProviderPickerEntry> {
        let Some(AppModal::ProviderPicker(modal)) = self.modal.as_ref() else {
            return None;
        };
        let idx = *modal.filtered_indices.get(modal.selected)?;
        modal.entries.get(idx).cloned()
    }

    async fn confirm_provider_picker(&mut self) -> bool {
        // If we're already in the API key step, confirm the key.
        if let Some(AppModal::ProviderPicker(modal)) = self.modal.as_ref() {
            if modal.api_key_step.is_some() {
                return self.confirm_api_key_step().await;
            }
        }

        let Some(entry) = self.current_provider_picker_entry() else {
            return false;
        };

        if !entry.api_key_configured {
            // Provider needs a key — switch to API key input step instead of confirming.
            if let Some(AppModal::ProviderPicker(modal)) = self.modal.as_mut() {
                modal.api_key_step = Some(ApiKeyStep {
                    provider_id: entry.provider_id.clone(),
                    label: entry.label.clone(),
                    api_key_env: entry.api_key_env.clone(),
                    source: entry.source,
                    input: String::new(),
                    cursor: 0,
                });
            }
            return true;
        }

        self.close_modal();
        self.handle_command(&format!("/provider {}", entry.provider_id));
        true
    }

    async fn confirm_api_key_step(&mut self) -> bool {
        let step = match self.modal.as_mut() {
            Some(AppModal::ProviderPicker(modal)) => modal.api_key_step.take(),
            _ => None,
        };
        let Some(step) = step else {
            return false;
        };

        let provider_id = step.provider_id.clone();
        let api_key = step.input.trim().to_string();

        if api_key.is_empty() {
            // User pressed Enter on empty input — cancel, go back to list.
            return true;
        }

        let msg = match step.source {
            ProviderPickerSource::Server => {
                let server_url = Self::resolved_server_url();
                match Self::update_server_backend_api_key(&server_url, &provider_id, &api_key) {
                    Ok(()) => {
                        // Now select the provider.
                        match Self::select_server_backend(&server_url, &provider_id, None) {
                            Ok(updated) => {
                                self.update_server_backend_cache(updated.clone());
                                let _ = self.remember_server_backend_selection(
                                    &updated.active_provider_id,
                                    updated.active_model.as_deref(),
                                );
                                self.close_modal();
                                format!(
                                    "API key guardada y provider activo en server: {}\nModelo: {}",
                                    Self::server_provider_display_name(&updated),
                                    updated.active_model.unwrap_or_else(|| "—".into())
                                )
                            }
                            Err(error) => {
                                self.close_modal();
                                format!(
                                    "API key guardada pero no se pudo cambiar el provider: {}",
                                    error
                                )
                            }
                        }
                    }
                    Err(error) => {
                        self.close_modal();
                        format!("No se pudo guardar la API key en el server: {}", error)
                    }
                }
            }
            ProviderPickerSource::Direct => {
                let auth_namespace = Self::current_client_connection()
                    .ok()
                    .and_then(|c| c.auth_namespace)
                    .unwrap_or_else(|| "tui".into());
                match store_provider_api_key(&auth_namespace, &provider_id, &api_key) {
                    Ok(_) => {
                        self.close_modal();
                        self.handle_command(&format!("/provider {}", provider_id));
                        format!("API key guardada para {} y provider activado.", provider_id)
                    }
                    Err(error) => {
                        self.close_modal();
                        format!("No se pudo guardar la API key: {}", error)
                    }
                }
            }
            ProviderPickerSource::ServerAddable => {
                let server_url = Self::resolved_server_url();
                match Self::add_server_provider(&server_url, &provider_id, &api_key) {
                    Ok(()) => {
                        self.close_modal();
                        // Refrescar el estado del server con el nuevo provider
                        if let Ok(updated) = self.refresh_server_backend_state() {
                            let _ = self.remember_server_backend_selection(
                                &updated.active_provider_id,
                                updated.active_model.as_deref(),
                            );
                        }
                        format!(
                            "Provider '{}' añadido al server y API key guardada.",
                            provider_id
                        )
                    }
                    Err(error) => {
                        self.close_modal();
                        format!("No se pudo añadir el provider al server: {}", error)
                    }
                }
            }
        };

        self.push_system_message(msg);
        true
    }

    fn update_server_backend_api_key(
        server_url: &str,
        provider_id: &str,
        api_key: &str,
    ) -> std::result::Result<(), String> {
        let base = Self::server_http_base_url(server_url);
        let provider_id = provider_id.trim().to_string();
        let api_key = api_key.trim().to_string();
        tokio::task::block_in_place(|| {
            tokio::runtime::Handle::current().block_on(async move {
                let payload = serde_json::json!({
                    "providerId": provider_id,
                    "apiKey": api_key,
                });
                let res = reqwest::Client::new()
                    .post(format!("{}/api/backend/update", base))
                    .json(&payload)
                    .send()
                    .await
                    .map_err(|e| e.to_string())?;
                if !res.status().is_success() {
                    return Err(format!("HTTP {}", res.status()));
                }
                let value = res
                    .json::<serde_json::Value>()
                    .await
                    .map_err(|e| e.to_string())?;
                if let Some(error) = value.get("error").and_then(|v| v.as_str()) {
                    return Err(error.to_string());
                }
                Ok(())
            })
        })
    }

    /// Añade un preset conocido al server enviando su API key vía `/api/backend/add-provider`.
    fn add_server_provider(
        server_url: &str,
        provider_id: &str,
        api_key: &str,
    ) -> std::result::Result<(), String> {
        let base = Self::server_http_base_url(server_url);
        let provider_id = provider_id.trim().to_string();
        let api_key = api_key.trim().to_string();
        tokio::task::block_in_place(|| {
            tokio::runtime::Handle::current().block_on(async move {
                let payload = serde_json::json!({
                    "id": provider_id,
                    "apiKey": api_key,
                });
                let res = reqwest::Client::new()
                    .post(format!("{}/api/backend/add-provider", base))
                    .json(&payload)
                    .send()
                    .await
                    .map_err(|e| e.to_string())?;
                if !res.status().is_success() {
                    return Err(format!("HTTP {}", res.status()));
                }
                let value = res
                    .json::<serde_json::Value>()
                    .await
                    .map_err(|e| e.to_string())?;
                if let Some(error) = value.get("error").and_then(|v| v.as_str()) {
                    return Err(error.to_string());
                }
                Ok(())
            })
        })
    }

    fn open_provider_picker(&mut self) -> String {
        match Self::resolved_connection_mode().as_str() {
            "server" => {
                let server_url = Self::resolved_server_url();
                match self.refresh_server_backend_state() {
                    Ok(state) => {
                        let active = state.active_provider_id.clone();
                        // IDs ya configurados en el server
                        let configured_ids: std::collections::HashSet<String> =
                            state.providers.iter().map(|p| p.id.clone()).collect();

                        let mut entries: Vec<ProviderPickerEntry> = state
                            .providers
                            .iter()
                            .map(|provider| ProviderPickerEntry {
                                label: provider.label.clone(),
                                detail: format!(
                                    "{} · {}",
                                    provider
                                        .active_model
                                        .clone()
                                        .unwrap_or_else(|| "sin modelo".into()),
                                    provider.base_url
                                ),
                                provider_id: provider.id.clone(),
                                current: provider.id == active,
                                source: ProviderPickerSource::Server,
                                api_key_configured: provider.api_key_configured,
                                api_key_env: provider.api_key_env.clone(),
                            })
                            .collect();

                        // Añadir presets conocidos que no están configurados en el server
                        for preset in DIRECT_PROVIDER_PRESETS {
                            if !configured_ids.contains(preset.id) {
                                entries.push(ProviderPickerEntry {
                                    label: preset.label.to_string(),
                                    detail: preset.base_url.to_string(),
                                    provider_id: preset.id.to_string(),
                                    current: false,
                                    source: ProviderPickerSource::ServerAddable,
                                    api_key_configured: false,
                                    api_key_env: preset.api_key_env.map(|s| s.to_string()),
                                });
                            }
                        }

                        self.open_provider_picker_modal(
                            "Providers",
                            format!("Server {}", server_url),
                            entries,
                        )
                    }
                    Err(error) => format!("No se pudo leer el backend del server: {}", error),
                }
            }
            _ => {
                let cwd = std::env::current_dir().ok();
                let current_provider = Self::current_client_connection()
                    .ok()
                    .and_then(|connection| connection.provider);
                let auth_namespaces = auth_lookup_namespaces(Some("tui"));
                let entries = load_direct_provider_catalog(cwd.as_deref())
                    .into_iter()
                    .map(|entry| {
                        // Only flag as unconfigured when the catalog entry explicitly declares
                        // an api_key_env (i.e., it's a cloud provider) but we can't resolve it.
                        let api_key_configured = if let Some(ref k) = entry.api_key {
                            !k.trim().is_empty()
                        } else if let Some(ref env_var) = entry.api_key_env {
                            std::env::var(env_var)
                                .map(|v| !v.trim().is_empty())
                                .unwrap_or(false)
                                || resolve_provider_api_key(&auth_namespaces, &entry.id).is_some()
                        } else {
                            // No key info in catalog — assume local provider, no key needed
                            resolve_provider_api_key(&auth_namespaces, &entry.id).is_some() || true
                        };
                        ProviderPickerEntry {
                            label: entry.label.clone().unwrap_or_else(|| entry.id.clone()),
                            detail: format!(
                                "{} · {}",
                                entry.base_url,
                                entry
                                    .default_model
                                    .clone()
                                    .unwrap_or_else(|| "sin modelo por defecto".into())
                            ),
                            current: current_provider.as_deref() == Some(entry.id.as_str()),
                            api_key_env: entry.api_key_env.clone(),
                            provider_id: entry.id,
                            source: ProviderPickerSource::Direct,
                            api_key_configured,
                        }
                    })
                    .collect::<Vec<_>>();
                self.open_provider_picker_modal("Providers", "Modo directo", entries)
            }
        }
    }

    fn local_sessions_dir() -> PathBuf {
        codex_core::blazer_sessions_dir_for_project(
            &std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
        )
    }

    fn open_session_picker(&mut self) -> String {
        let sessions_dir = Self::local_sessions_dir();
        match codex_core::load_session_index_in_dir(&sessions_dir) {
            Ok(mut entries) => {
                entries.sort_by(|a, b| b.last_updated.cmp(&a.last_updated));
                if entries.is_empty() {
                    return "No hay sesiones guardadas. Usa /new para crear una.".into();
                }

                let selected = self
                    .active_session()
                    .and_then(|s| s.session.as_ref())
                    .and_then(|session| entries.iter().position(|entry| entry.id == session.id))
                    .unwrap_or(0);

                self.modal = Some(AppModal::SessionPicker(SessionPickerModal {
                    title: "Sesiones".into(),
                    subtitle: format!("{} guardadas para este proyecto", entries.len()),
                    filtered_indices: (0..entries.len()).collect(),
                    entries,
                    filter: String::new(),
                    regex_error: None,
                    selected,
                    scroll: 0,
                }));
                self.modal_scroll = 0;
                String::new()
            }
            Err(error) => format!("No se pudieron leer las sesiones: {}", error),
        }
    }

    fn refilter_session_picker(modal: &mut SessionPickerModal) {
        let filter = modal.filter.trim();
        modal.regex_error = None;

        if filter.is_empty() {
            modal.filtered_indices = (0..modal.entries.len()).collect();
        } else {
            let regexes = filter
                .split_whitespace()
                .map(|fragment| RegexBuilder::new(fragment).case_insensitive(true).build())
                .collect::<std::result::Result<Vec<_>, _>>();

            match regexes {
                Ok(regexes) => {
                    modal.filtered_indices = modal
                        .entries
                        .iter()
                        .enumerate()
                        .filter(|(_, entry)| {
                            let haystack = format!(
                                "{} {} {} {}",
                                entry.title.as_deref().unwrap_or(""),
                                entry.preview.as_deref().unwrap_or(""),
                                entry.id,
                                entry.project_dir.as_deref().unwrap_or("")
                            );
                            regexes.iter().all(|regex| regex.is_match(&haystack))
                        })
                        .map(|(idx, _)| idx)
                        .collect();
                }
                Err(error) => {
                    modal.filtered_indices.clear();
                    modal.regex_error = Some(error.to_string());
                }
            }
        }

        if modal.filtered_indices.is_empty() {
            modal.selected = 0;
            modal.scroll = 0;
        } else {
            modal.selected = modal.selected.min(modal.filtered_indices.len() - 1);
            modal.scroll = modal.scroll.min(modal.selected);
        }
    }

    fn update_session_picker_filter(&mut self, push: Option<char>, backspace: bool) -> bool {
        let Some(AppModal::SessionPicker(modal)) = self.modal.as_mut() else {
            return false;
        };

        if let Some(ch) = push {
            modal.filter.push(ch);
        } else if backspace {
            modal.filter.pop();
        }

        Self::refilter_session_picker(modal);
        true
    }

    fn update_session_picker_filter_word(&mut self, backspace: bool) -> bool {
        let Some(AppModal::SessionPicker(modal)) = self.modal.as_mut() else {
            return false;
        };
        if backspace {
            let cur = modal.filter.len();
            let start = previous_word_boundary(&modal.filter, cur);
            delete_range(&mut modal.filter, start, cur);
        }
        Self::refilter_session_picker(modal);
        true
    }

    fn update_model_picker_filter_word(&mut self, _backspace: bool) -> bool {
        // Model picker filter doesn't have word-boundary logic yet — no-op placeholder
        // so Ctrl+Backspace doesn't fall through to the main input.
        matches!(self.modal, Some(AppModal::ModelPicker(_)))
    }

    fn update_provider_picker_filter_word(&mut self, _backspace: bool) -> bool {
        matches!(self.modal, Some(AppModal::ProviderPicker(_)))
    }

    fn move_session_picker_selection(&mut self, delta: isize) -> bool {
        let Some(AppModal::SessionPicker(modal)) = self.modal.as_mut() else {
            return false;
        };
        if modal.filtered_indices.is_empty() {
            return true;
        }

        let len = modal.filtered_indices.len() as isize;
        let current = modal.selected as isize;
        modal.selected = (current + delta).clamp(0, len - 1) as usize;
        true
    }

    fn load_session_from_picker_entry(&mut self, entry: &SessionIndexEntry) -> Result<String> {
        let sessions_dir = Self::local_sessions_dir();
        let (session, mut messages) = if let Some((session, messages)) =
            load_local_protocol_session(&sessions_dir, &entry.id)?
        {
            (session, messages)
        } else if let Some(history_messages) = Self::load_session_history_messages(&entry.id) {
            let now = chrono::Utc::now();
            (
                Session {
                    id: entry.id.clone(),
                    name: entry
                        .title
                        .clone()
                        .filter(|value| !value.trim().is_empty())
                        .unwrap_or_else(|| "Sin título".to_string()),
                    preview: entry.preview.clone(),
                    mode: "chat".to_string(),
                    workspace: std::env::current_dir()
                        .unwrap_or_else(|_| PathBuf::from("."))
                        .display()
                        .to_string(),
                    created_at: chrono::DateTime::parse_from_rfc3339(&entry.created_at)
                        .map(|value| value.with_timezone(&chrono::Utc))
                        .unwrap_or(now),
                    updated_at: chrono::DateTime::parse_from_rfc3339(&entry.last_updated)
                        .map(|value| value.with_timezone(&chrono::Utc))
                        .unwrap_or(now),
                    message_count: history_messages
                        .iter()
                        .filter(|message| {
                            matches!(message.role, MessageRole::User | MessageRole::Assistant)
                        })
                        .count(),
                    ephemeral: false,
                },
                history_messages,
            )
        } else {
            anyhow::bail!("No se pudo cargar la sesión '{}'", entry.id);
        };

        if let Some(history_messages) = Self::load_session_history_messages(&entry.id) {
            if history_messages.len() > messages.len() {
                messages = history_messages;
            }
        }

        self.reset_runtime_state();
        if let Some(s) = self.active_session_mut() {
            s.mode = session.mode.clone();
            s.session = Some(SessionIndexEntry {
                id: session.id.clone(),
                title: Some(session.name.clone()),
                preview: session.preview.clone(),
                project_dir: Some(session.workspace.clone()),
                created_at: session.created_at.to_rfc3339(),
                last_updated: session.updated_at.to_rfc3339(),
            });
            s.messages = messages;
            s.scroll_offset = usize::MAX;
        }
        // Build a temp Session for away_summary/save_history
        let temp_session = session;
        if let Some(s) = self.active_session() {
            let session_entry = s.session.as_ref().unwrap();
            let updated_at = chrono::DateTime::parse_from_rfc3339(&session_entry.last_updated)
                .map(|dt| dt.with_timezone(&chrono::Utc))
                .unwrap_or_else(|_| chrono::Utc::now());
            let created_at = chrono::DateTime::parse_from_rfc3339(&session_entry.created_at)
                .map(|dt| dt.with_timezone(&chrono::Utc))
                .unwrap_or_else(|_| updated_at);
            let _temp = Session {
                id: session_entry.id.clone(),
                name: session_entry
                    .title
                    .clone()
                    .unwrap_or_else(|| "Blazer Session".into()),
                preview: session_entry.preview.clone(),
                mode: s.mode.clone(),
                workspace: session_entry
                    .project_dir
                    .clone()
                    .unwrap_or_else(|| ".".into()),
                created_at,
                updated_at,
                message_count: s
                    .messages
                    .iter()
                    .filter(|m| matches!(m.role, MessageRole::User | MessageRole::Assistant))
                    .count(),
                ephemeral: false,
            };
        }
        self.inject_away_summary_if_needed();
        self.save_history();

        Ok(format!(
            "Sesión cargada: {}",
            entry.title.as_deref().unwrap_or("Sin título")
        ))
    }

    fn load_session_history_messages(session_id: &str) -> Option<Vec<ChatMessage>> {
        let history_path = Self::project_session_history_path(session_id)?;
        let raw = std::fs::read_to_string(history_path).ok()?;
        serde_json::from_str::<Vec<ChatMessage>>(&raw).ok()
    }

    fn current_session_picker_entry(&self) -> Option<SessionIndexEntry> {
        let Some(AppModal::SessionPicker(modal)) = self.modal.as_ref() else {
            return None;
        };
        let idx = *modal.filtered_indices.get(modal.selected)?;
        modal.entries.get(idx).cloned()
    }

    async fn confirm_session_picker(&mut self) -> bool {
        let Some(entry) = self.current_session_picker_entry() else {
            return false;
        };

        self.close_modal();
        match self.load_session_from_picker_entry(&entry) {
            Ok(message) => self.push_system_message(message),
            Err(error) => self.push_system_message(format!(
                "No se pudo abrir la sesión '{}': {}",
                entry.id, error
            )),
        }
        true
    }

    fn open_mcp_action_picker(&mut self, add_only: bool) -> String {
        let mut items = Vec::new();
        if add_only {
            items.push(McpActionPickerItem {
                label: "Registry".into(),
                detail: "Elegir un MCP conocido y pre-rellenar el comando".into(),
                action: McpActionPickerKind::OpenRegistry,
            });
        } else {
            items.push(McpActionPickerItem {
                label: "Status".into(),
                detail: "Ver MCPs conectados, resources y prompts".into(),
                action: McpActionPickerKind::ShowStatus,
            });
            items.push(McpActionPickerItem {
                label: "Registry".into(),
                detail: "Explorar MCPs conocidos y preparar el alta".into(),
                action: McpActionPickerKind::OpenRegistry,
            });
            items.push(McpActionPickerItem {
                label: "Reload".into(),
                detail: "Recargar ~/.blazer/mcp.json sin reiniciar el server".into(),
                action: McpActionPickerKind::Reload,
            });
            items.push(McpActionPickerItem {
                label: "Config file".into(),
                detail: "Ver la ruta del JSON persistente".into(),
                action: McpActionPickerKind::ShowConfigFile,
            });
        }

        items.push(McpActionPickerItem {
            label: "Add stdio".into(),
            detail: "Configurar un MCP local basado en comando".into(),
            action: McpActionPickerKind::PrefillCommand("/mcp add stdio ".into()),
        });
        items.push(McpActionPickerItem {
            label: "Add http".into(),
            detail: "Configurar un MCP remoto por HTTP".into(),
            action: McpActionPickerKind::PrefillCommand("/mcp add http ".into()),
        });
        items.push(McpActionPickerItem {
            label: "Add sse".into(),
            detail: "Configurar un MCP remoto por SSE".into(),
            action: McpActionPickerKind::PrefillCommand("/mcp add sse ".into()),
        });

        self.modal = Some(AppModal::McpActionPicker(McpActionPickerModal {
            title: if add_only {
                "Añadir MCP".into()
            } else {
                "MCP".into()
            },
            subtitle: if add_only {
                "Elige cómo quieres dar de alta el servidor".into()
            } else {
                format!("Server {}", Self::resolved_server_url())
            },
            filtered_indices: (0..items.len()).collect(),
            items,
            filter: String::new(),
            regex_error: None,
            selected: 0,
            scroll: 0,
        }));
        self.modal_scroll = 0;
        String::new()
    }

    fn refilter_mcp_action_picker(modal: &mut McpActionPickerModal) {
        let filter = modal.filter.trim();
        modal.regex_error = None;

        if filter.is_empty() {
            modal.filtered_indices = (0..modal.items.len()).collect();
        } else {
            let regexes = filter
                .split_whitespace()
                .map(|fragment| RegexBuilder::new(fragment).case_insensitive(true).build())
                .collect::<std::result::Result<Vec<_>, _>>();

            match regexes {
                Ok(regexes) => {
                    modal.filtered_indices = modal
                        .items
                        .iter()
                        .enumerate()
                        .filter(|(_, item)| {
                            let haystack = format!("{} {}", item.label, item.detail);
                            regexes.iter().all(|regex| regex.is_match(&haystack))
                        })
                        .map(|(idx, _)| idx)
                        .collect();
                }
                Err(error) => {
                    modal.filtered_indices.clear();
                    modal.regex_error = Some(error.to_string());
                }
            }
        }

        if modal.filtered_indices.is_empty() {
            modal.selected = 0;
            modal.scroll = 0;
        } else {
            modal.selected = modal.selected.min(modal.filtered_indices.len() - 1);
            modal.scroll = modal.scroll.min(modal.selected);
        }
    }

    fn refilter_mcp_registry_picker(modal: &mut McpRegistryPickerModal) {
        let filter = modal.filter.trim();
        modal.regex_error = None;

        if filter.is_empty() {
            modal.filtered_indices = (0..modal.entries.len()).collect();
        } else {
            let regexes = filter
                .split_whitespace()
                .map(|fragment| RegexBuilder::new(fragment).case_insensitive(true).build())
                .collect::<std::result::Result<Vec<_>, _>>();

            match regexes {
                Ok(regexes) => {
                    modal.filtered_indices = modal
                        .entries
                        .iter()
                        .enumerate()
                        .filter(|(_, entry)| {
                            let haystack = format!(
                                "{} {} {} {}",
                                entry.name,
                                entry.description,
                                entry.homepage,
                                entry.categories.join(" ")
                            );
                            regexes.iter().all(|regex| regex.is_match(&haystack))
                        })
                        .map(|(idx, _)| idx)
                        .collect();
                }
                Err(error) => {
                    modal.filtered_indices.clear();
                    modal.regex_error = Some(error.to_string());
                }
            }
        }

        if modal.filtered_indices.is_empty() {
            modal.selected = 0;
            modal.scroll = 0;
        } else {
            modal.selected = modal.selected.min(modal.filtered_indices.len() - 1);
            modal.scroll = modal.scroll.min(modal.selected);
        }
    }

    fn update_mcp_picker_filter(&mut self, push: Option<char>, backspace: bool) -> bool {
        match self.modal.as_mut() {
            Some(AppModal::McpActionPicker(modal)) => {
                if let Some(ch) = push {
                    modal.filter.push(ch);
                } else if backspace {
                    modal.filter.pop();
                }
                Self::refilter_mcp_action_picker(modal);
                true
            }
            Some(AppModal::McpRegistryPicker(modal)) => {
                if let Some(ch) = push {
                    modal.filter.push(ch);
                } else if backspace {
                    modal.filter.pop();
                }
                Self::refilter_mcp_registry_picker(modal);
                true
            }
            _ => false,
        }
    }

    fn move_mcp_picker_selection(&mut self, delta: isize) -> bool {
        match self.modal.as_mut() {
            Some(AppModal::McpActionPicker(modal)) => {
                if modal.filtered_indices.is_empty() {
                    return true;
                }
                let len = modal.filtered_indices.len() as isize;
                let current = modal.selected as isize;
                modal.selected = (current + delta).clamp(0, len - 1) as usize;
                true
            }
            Some(AppModal::McpRegistryPicker(modal)) => {
                if modal.filtered_indices.is_empty() {
                    return true;
                }
                let len = modal.filtered_indices.len() as isize;
                let current = modal.selected as isize;
                modal.selected = (current + delta).clamp(0, len - 1) as usize;
                true
            }
            _ => false,
        }
    }

    async fn open_mcp_registry_picker(&mut self) -> String {
        let server_url = Self::resolved_server_url();
        match Self::fetch_server_mcp_registry(&server_url).await {
            Ok(registry) => {
                if registry.entries.is_empty() {
                    return "El registry MCP no devolvió servidores.".into();
                }
                let total = registry.entries.len();
                self.modal = Some(AppModal::McpRegistryPicker(McpRegistryPickerModal {
                    title: "Registry MCP".into(),
                    subtitle: format!("{} entradas oficiales", total),
                    filtered_indices: (0..total).collect(),
                    entries: registry.entries,
                    filter: String::new(),
                    regex_error: None,
                    selected: 0,
                    scroll: 0,
                }));
                self.modal_scroll = 0;
                String::new()
            }
            Err(error) => format!("No se pudo leer el registry MCP: {}", error),
        }
    }

    fn prefill_input(&mut self, value: String) {
        if let Some(s) = self.active_session_mut() {
            s.input = value;
            s.input_cursor = s.input.len();
        }
        self.clear_input_selection();
        self.command_menu_selected = None;
        self.mention_popup_selected = None;
    }

    fn suggested_command_for_registry_entry(entry: &ServerMcpRegistryEntryView) -> Option<String> {
        let install = entry.install_command.as_deref()?.trim();
        if install.is_empty() {
            return None;
        }

        let mut command = format!("/mcp add stdio {} {}", entry.name, install);
        if entry.name == "filesystem" {
            if let Ok(cwd) = std::env::current_dir() {
                command.push(' ');
                command.push_str(&cwd.display().to_string());
            }
        }
        Some(command)
    }

    async fn confirm_mcp_action_picker(&mut self) -> bool {
        let Some(action) = (match self.modal.as_ref() {
            Some(AppModal::McpActionPicker(modal)) => modal
                .filtered_indices
                .get(modal.selected)
                .and_then(|idx| modal.items.get(*idx))
                .map(|item| item.action.clone()),
            _ => None,
        }) else {
            return false;
        };

        match action {
            McpActionPickerKind::ShowStatus => {
                self.close_modal();
                let message = self.handle_mcp_command_async("/mcp status").await;
                if !message.trim().is_empty() {
                    self.push_system_message(message);
                }
            }
            McpActionPickerKind::OpenRegistry => {
                let message = self.open_mcp_registry_picker().await;
                if !message.trim().is_empty() {
                    self.close_modal();
                    self.push_system_message(message);
                }
            }
            McpActionPickerKind::Reload => {
                self.close_modal();
                let message = self.handle_mcp_command_async("/mcp reload").await;
                if !message.trim().is_empty() {
                    self.push_system_message(message);
                }
            }
            McpActionPickerKind::ShowConfigFile => {
                self.close_modal();
                let message = self.handle_mcp_command_async("/mcp file").await;
                if !message.trim().is_empty() {
                    self.push_system_message(message);
                }
            }
            McpActionPickerKind::PrefillCommand(template) => {
                self.close_modal();
                self.prefill_input(template);
                self.push_system_message(
                    "Plantilla MCP preparada. Completa nombre/comando/url y pulsa Enter.",
                );
            }
        }

        true
    }

    async fn confirm_mcp_registry_picker(&mut self) -> bool {
        let Some(entry) = (match self.modal.as_ref() {
            Some(AppModal::McpRegistryPicker(modal)) => modal
                .filtered_indices
                .get(modal.selected)
                .and_then(|idx| modal.entries.get(*idx))
                .cloned(),
            _ => None,
        }) else {
            return false;
        };

        self.close_modal();
        if let Some(command) = Self::suggested_command_for_registry_entry(&entry) {
            self.prefill_input(command);
            self.push_system_message(format!(
                "Plantilla MCP preparada para '{}'. Ajusta args/env si hace falta y pulsa Enter.",
                entry.name
            ));
        } else {
            self.push_system_message(format!(
                "El registry no trae un comando instalable para '{}'. Usa /mcp add manualmente.",
                entry.name
            ));
        }
        true
    }

    fn session_entries_for_current_context(&self) -> Vec<SessionEntry> {
        if let Some(s) = self.active_session() {
            if let Some(session) = &s.session {
                if let Ok(store) = SessionStore::new_for_project(
                    &std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from(".")),
                    &session.id,
                ) {
                    if let Ok(entries) = store.load() {
                        if Self::has_persisted_context_entries(&entries) {
                            return entries;
                        }
                    }
                }
            }
        }

        self.active_session().map_or(Vec::new(), |s| {
            s.messages
                .iter()
                .filter_map(|message| match message.role {
                    MessageRole::User => Some(SessionEntry::User {
                        content: message.content.clone(),
                        ts: now_ts(),
                    }),
                    MessageRole::Assistant => Some(SessionEntry::Assistant {
                        content: message.content.clone(),
                        thinking: None,
                        ts: now_ts(),
                        input_tokens: None,
                        output_tokens: None,
                        model: None,
                        provider: None,
                    }),
                    MessageRole::System => None,
                })
                .collect()
        })
    }

    fn estimated_context_tokens(&self, next_user_input: Option<&str>) -> usize {
        let system_prompt = self.current_system_prompt_for_metrics();
        estimate_context_window_tokens(
            &self.session_entries_for_current_context(),
            next_user_input,
            system_prompt.as_deref(),
        )
    }

    fn current_system_prompt_for_metrics(&self) -> Option<String> {
        let connection_mode = Self::resolved_connection_mode();
        let cwd = std::env::current_dir().ok();
        let profile = Self::current_prompt_profile(connection_mode.as_str());
        let base_prompt = build_system_prompt_with_workspace(&profile, cwd.as_deref());
        let permission_mode = match self
            .active_session()
            .map_or("chat".to_string(), |s| s.mode.clone())
            .as_str()
        {
            "auto" => PermissionMode::BypassPermissions,
            "plan" => PermissionMode::Plan,
            "edit" => PermissionMode::AcceptEdits,
            "ask" => PermissionMode::Ask,
            "chat" | "question" => PermissionMode::Default,
            _ => PermissionMode::Default,
        };
        let prompt_tools = prompt_tools_from_host_manifest(None);
        Some(format!(
            "{}\n\n{}\n\n{}",
            build_tool_definitions(None, &prompt_tools),
            Agent::permission_mode_system_prompt(&permission_mode),
            base_prompt
        ))
    }

    fn should_auto_compact(
        &self,
        next_user_input: &str,
    ) -> Option<(codex_core::CompactionLevel, usize, usize)> {
        let current_tokens = self.estimated_context_tokens(Some(next_user_input));
        let max_context_tokens = self.resolved_max_context_tokens();
        let enough_history = self.active_session().map_or(0, |s| {
            s.messages
                .iter()
                .filter(|message| {
                    matches!(message.role, MessageRole::User | MessageRole::Assistant)
                })
                .count()
        }) >= 4;

        if !enough_history {
            return None;
        }

        let level = codex_core::check_compaction_level(
            current_tokens,
            max_context_tokens,
            &codex_core::CompactionThresholds::default(),
        )?;

        Some((level, current_tokens, max_context_tokens))
    }

    fn compaction_prompt_payload(
        entries: &[SessionEntry],
        original_jsonl: &str,
        max_context_tokens: usize,
    ) -> (String, usize, usize, u32) {
        let mut rendered = String::new();
        let mut compacted_messages = 0usize;
        let mut part = 1u32;

        for entry in entries {
            match entry {
                SessionEntry::SessionStart {
                    session_id,
                    project_dir,
                    ts,
                } => {
                    rendered.push_str(&format!(
                        "SESSION_START id={} project_dir={:?} ts={}\n\n",
                        session_id, project_dir, ts
                    ));
                }
                SessionEntry::User { content, ts } => {
                    compacted_messages += 1;
                    rendered.push_str(&format!("USER [{}]\n{}\n\n", ts, content));
                }
                SessionEntry::Assistant { content, ts, .. } => {
                    compacted_messages += 1;
                    rendered.push_str(&format!("ASSISTANT [{}]\n{}\n\n", ts, content));
                }
                SessionEntry::ToolCall {
                    name,
                    args,
                    result,
                    ts,
                } => {
                    rendered.push_str(&format!(
                        "TOOL_CALL [{}] {} args={}\n{}\n\n",
                        ts,
                        name,
                        args,
                        result.chars().take(1_200).collect::<String>()
                    ));
                }
                SessionEntry::Attachment {
                    original_name,
                    stored_path,
                    kind,
                    preview,
                    ts,
                    ..
                } => {
                    rendered.push_str(&format!(
                        "ATTACHMENT [{}] {} kind={} path={}\n{}\n\n",
                        ts,
                        original_name,
                        kind,
                        stored_path,
                        preview.as_deref().unwrap_or("")
                    ));
                }
                SessionEntry::Artifact {
                    original_name,
                    stored_path,
                    kind,
                    preview,
                    label,
                    publication_mode,
                    ts,
                    ..
                } => {
                    rendered.push_str(&format!(
                        "ARTIFACT [{}] {} kind={} path={} label={:?} publication_mode={:?}\n{}\n\n",
                        ts,
                        original_name,
                        kind,
                        stored_path,
                        label,
                        publication_mode,
                        preview.as_deref().unwrap_or("")
                    ));
                }
                SessionEntry::Compaction {
                    summary,
                    part: existing_part,
                    ts,
                } => {
                    part = part.max(existing_part.saturating_add(1));
                    rendered.push_str(&format!(
                        "PREVIOUS_COMPACTION [{} part={}]\n{}\n\n",
                        ts, existing_part, summary
                    ));
                }
                SessionEntry::SessionMeta {
                    title,
                    preview,
                    mode,
                    ts,
                } => {
                    rendered.push_str(&format!(
                        "SESSION_META [{}] title={:?} preview={:?} mode={:?}\n\n",
                        ts, title, preview, mode
                    ));
                }
                SessionEntry::CompactionLink { .. } => {}
            }
        }

        let original_tokens = estimate_conversation_tokens(
            &entries
                .iter()
                .filter_map(|entry| match entry {
                    SessionEntry::User { content, .. } => {
                        Some(("user".to_string(), content.clone()))
                    }
                    SessionEntry::Assistant { content, .. } => {
                        Some(("assistant".to_string(), content.clone()))
                    }
                    SessionEntry::Compaction { summary, .. } => Some((
                        "user".to_string(),
                        format!("[Session summary]\n{}", summary),
                    )),
                    SessionEntry::ToolCall { .. }
                    | SessionEntry::Attachment { .. }
                    | SessionEntry::Artifact { .. }
                    | SessionEntry::SessionStart { .. }
                    | SessionEntry::SessionMeta { .. }
                    | SessionEntry::CompactionLink { .. } => None,
                })
                .collect::<Vec<_>>(),
        );

        let user_prompt = format!(
            "Max context tokens available for the next session: {}.\n\
             Preserve enough detail for coding work to resume immediately.\n\
             Replace {{jsonl_path}} with this path: {}\n\n\
             Conversation transcript:\n{}",
            max_context_tokens, original_jsonl, rendered
        );

        (
            user_prompt,
            compacted_messages.max(1),
            original_tokens,
            part,
        )
    }

    async fn backend_complete(
        system: String,
        prompt: String,
        max_tokens: u32,
    ) -> std::result::Result<String, String> {
        match Self::resolved_connection_mode().as_str() {
            "server" => {
                let base = Self::server_http_base_url(&Self::resolved_server_url());
                let response = reqwest::Client::new()
                    .post(format!("{}/api/backend/complete", base))
                    .json(&serde_json::json!({
                        "system": system,
                        "prompt": prompt,
                        "maxTokens": max_tokens,
                        "temperature": 0.2,
                    }))
                    .send()
                    .await
                    .map_err(|error| error.to_string())?;

                if !response.status().is_success() {
                    return Err(format!("HTTP {}", response.status()));
                }

                let payload = response
                    .json::<BackendCompletionResponse>()
                    .await
                    .map_err(|error| error.to_string())?;
                Ok(payload.content)
            }
            _ => {
                let mut config = Self::active_provider_config()?;
                config.temperature = 0.2;
                config.max_tokens = max_tokens;
                let provider = create_provider(config);
                let input = ChatInput {
                    system,
                    messages: vec![LlmChatMessage::text("user", prompt)],
                };
                let cancel = CancellationToken::new();
                let mut rx = provider.stream_completion(input, cancel);
                let mut content = String::new();
                while let Some(event) = rx.recv().await {
                    match event {
                        StreamEvent::Token { content: chunk } => content.push_str(&chunk),
                        StreamEvent::Done { .. } => break,
                        StreamEvent::Error { message } => return Err(message),
                    }
                }
                Ok(content)
            }
        }
    }

    async fn compact_current_session(
        &mut self,
        automatic: bool,
        current_tokens: Option<usize>,
        threshold: Option<usize>,
        level: Option<codex_core::CompactionLevel>,
    ) -> std::result::Result<String, String> {
        // Fast path: micro-compact (no LLM required)
        if matches!(level, Some(codex_core::CompactionLevel::Micro)) {
            return self.micro_compact_current_session();
        }

        // Fast path: emergency compact (no LLM required)
        if matches!(level, Some(codex_core::CompactionLevel::Emergency)) {
            return self.emergency_compact_current_session();
        }
        // Auto-compact falls through to the existing LLM-based path below.

        if matches!(
            self.status,
            AppStatus::Generating | AppStatus::WaitingApproval | AppStatus::WaitingUserInput
        ) {
            return Err("No se puede compactar mientras hay una respuesta en curso.".into());
        }

        let entries = self.session_entries_for_current_context();
        if entries.is_empty() {
            return Err("No hay historial suficiente para compactar.".into());
        }

        let old_session = self.active_session().and_then(|s| s.session.clone());
        let old_store = old_session.as_ref().and_then(|session| {
            SessionStore::new_for_project(
                &std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from(".")),
                &session.id,
            )
            .ok()
        });
        let original_jsonl = old_store
            .as_ref()
            .map(|store: &SessionStore| store.path().display().to_string())
            .unwrap_or_else(|| "history.json".to_string());
        let max_context_tokens = self.resolved_max_context_tokens();
        let (prompt, compacted_messages, original_tokens, part) =
            Self::compaction_prompt_payload(&entries, &original_jsonl, max_context_tokens);
        if compacted_messages < 2 {
            return Err("No hay suficiente conversación acumulada para compactar todavía.".into());
        }
        let raw_summary = Self::backend_complete(
            COMPACTION_PROMPT.to_string(),
            prompt,
            COMPACTION_RESPONSE_MAX_TOKENS,
        )
        .await?;
        let summary = parse_compaction_output(
            &raw_summary,
            compacted_messages,
            original_tokens,
            part,
            &original_jsonl,
            None,
        )
        .map_err(|error| format!("La respuesta de compactación no fue válida: {}", error))?;

        let previous_session = old_session
            .as_ref()
            .and_then(|s| s.title.as_ref())
            .cloned()
            .unwrap_or_else(|| "sesión anterior".into());
        let new_session_name = format!("Blazer Session {}", chrono::Local::now().format("%H:%M"));
        let now = chrono::Utc::now().to_rfc3339();
        let new_session = SessionIndexEntry {
            id: uuid::Uuid::new_v4().to_string(),
            title: Some(new_session_name),
            preview: None,
            project_dir: Some(".".into()),
            created_at: now.clone(),
            last_updated: now,
        };
        let summary_message = if automatic {
            format!(
                "Auto-compactación activada ({}/{} tokens, umbral {}).\nSesión origen: {}\n\n{}",
                current_tokens.unwrap_or(original_tokens),
                max_context_tokens,
                threshold.unwrap_or_else(|| {
                    ((max_context_tokens as f32) * DEFAULT_AUTO_COMPACT_THRESHOLD_PCT) as usize
                }),
                previous_session,
                summary.to_system_message()
            )
        } else {
            format!(
                "Compactación manual completada.\nSesión origen: {}\n\n{}",
                previous_session,
                summary.to_system_message()
            )
        };

        if let Some(s) = self.active_session_mut() {
            s.session = Some(new_session.clone());
        }
        self.reset_runtime_state();
        self.add_welcome_message();
        self.push_system_message("----------- contexto compactado -----------");
        self.push_system_message(summary_message);

        let mut store = SessionStore::new_for_project(
            &std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from(".")),
            &new_session.id,
        )
        .map_err(|error| error.to_string())?;
        store
            .append(&SessionEntry::Compaction {
                summary: summary.to_system_message(),
                part: summary.part,
                ts: now_ts(),
            })
            .map_err(|error| error.to_string())?;
        self.save_history();

        Ok(summary.ui_marker().collapsed_text)
    }

    fn micro_compact_current_session(&mut self) -> std::result::Result<String, String> {
        let entries = self.session_entries_for_current_context();
        if entries.is_empty() {
            return Err("No hay historial suficiente para micro-compactar.".into());
        }
        let thresholds = codex_core::CompactionThresholds::default();
        let compacted = codex_core::micro_compact_entries(&entries, &thresholds);
        let messages = Self::session_entries_to_chat_messages(&compacted);
        if let Some(s) = self.active_session_mut() {
            s.messages = messages;
        }
        self.push_system_message("Micro-compactación completada (sin llamada LLM).".to_string());
        Ok("Micro-compactación completada.".into())
    }

    fn emergency_compact_current_session(&mut self) -> std::result::Result<String, String> {
        let entries = self.session_entries_for_current_context();
        if entries.is_empty() {
            return Err("No hay historial suficiente para compactación de emergencia.".into());
        }
        let thresholds = codex_core::CompactionThresholds::default();
        let compacted = codex_core::emergency_compact_entries(&entries, &thresholds);
        let messages = Self::session_entries_to_chat_messages(&compacted);
        if let Some(s) = self.active_session_mut() {
            s.messages = messages;
        }
        self.push_system_message("Compactación de emergencia completada (mensajes antiguos descartados, historial completo en disco).".to_string());
        Ok("Compactación de emergencia completada.".into())
    }

    async fn handle_command_async(&mut self, cmd: &str) {
        match cmd.split_whitespace().next().unwrap_or_default() {
            "/compact" | "/cmp" => {
                match self.compact_current_session(false, None, None, None).await {
                    Ok(_) => {}
                    Err(error) => self.push_system_message(error),
                }
            }
            "/mcp" => {
                let message = self.handle_mcp_command_async(cmd).await;
                if !message.trim().is_empty() {
                    self.push_system_message(message);
                }
            }
            _ => self.handle_command(cmd),
        }
    }

    async fn stream_via_server(
        server_url: String,
        content: String,
        session_id: Option<String>,
        mode: String,
        images: Vec<codex_common::llm::ImageAttachment>,
        tx: tokio::sync::mpsc::Sender<AgentMessage>,
        mut cmd_rx: tokio::sync::mpsc::UnboundedReceiver<WsMessage>,
    ) -> std::result::Result<(), String> {
        let ws_url = Self::server_chat_ws_url(&server_url);
        tracing::info!(url = %ws_url, "connecting to server WS");
        let (mut socket, _) = connect_async(&ws_url)
            .await
            .map_err(|e| format!("No se pudo conectar al server {}: {}", ws_url, e))?;
        tracing::info!(url = %ws_url, "WS connected");

        // Send Hello to declare local tool execution capability
        let hello = ClientMessage::Hello {
            capabilities: codex_common::ClientCapabilities {
                executes_tools: true,
                surface: Some(ClientSurface::Tui),
            },
        };
        socket
            .send(WsMessage::Text(
                serde_json::to_string(&hello)
                    .map_err(|e| e.to_string())?
                    .into(),
            ))
            .await
            .map_err(|e| format!("No se pudo enviar Hello al server: {}", e))?;

        let attachment_data_urls = pending_images_to_data_urls(&images).await;
        let request = ClientMessage::Message {
            content,
            session_id,
            mode: Some(Self::normalize_mode_value(&mode)),
            attachments: attachment_data_urls,
            attachment_ids: vec![],
            surface: Some(ClientSurface::Tui),
            workload: Some(PromptWorkload::Coding),
        };

        socket
            .send(WsMessage::Text(
                serde_json::to_string(&request)
                    .map_err(|e| e.to_string())?
                    .into(),
            ))
            .await
            .map_err(|e| format!("No se pudo enviar el mensaje al server: {}", e))?;

        let mut saw_terminal = false;
        loop {
            tokio::select! {
                // Outgoing commands (approvals / rejections) from the TUI
                cmd = cmd_rx.recv() => {
                    match cmd {
                        Some(msg) => {
                            let _ = socket.send(msg).await;
                        }
                        None => break,
                    }
                }
                // Incoming messages from the server
                frame = socket.next() => {
                    let frame = match frame {
                        Some(f) => f,
                        None => {
                            tracing::warn!("WS stream ended (server closed connection)");
                            break;
                        }
                    };
                    let message = frame.map_err(|e| {
                        tracing::error!(error = %e, "WS frame error");
                        format!("WS error: {}", e)
                    })?;
                    let text = match message {
                        WsMessage::Text(text) => text,
                        WsMessage::Close(frame) => {
                            tracing::info!(frame = ?frame, "WS Close frame received");
                            break;
                        }
                        other => {
                            tracing::debug!(kind = ?std::mem::discriminant(&other), "non-text WS frame, skipping");
                            continue;
                        }
                    };

                    let server_msg =
                        serde_json::from_str::<ServerMessage>(&text).map_err(|e| {
                            tracing::error!(error = %e, raw = %text, "failed to parse server message");
                            e.to_string()
                        })?;

                    let mapped = match server_msg {
                        ServerMessage::SessionUpdated { session } => {
                            Some(AgentMessage::SessionMetadataUpdated {
                                session_id: session.id.clone(),
                                name: session.name.clone(),
                                preview: session.preview.clone(),
                            })
                        }
                        ServerMessage::Connected { .. }
                        | ServerMessage::Pong
                        | ServerMessage::SessionCreated { .. }
                        | ServerMessage::SessionLoaded { .. }
                        | ServerMessage::SessionList { .. }
                        | ServerMessage::SessionDeleted { .. }
                        | ServerMessage::ModeChanged { .. }
                        | ServerMessage::UserMessageInjected { .. }
                        | ServerMessage::CoderJobStarted { .. }
                        | ServerMessage::CoderJobProgress { .. }
                        | ServerMessage::CoderJobDone { .. }
                        | ServerMessage::CoderJobError { .. }
                        | ServerMessage::GithubDeviceCode { .. }
                        | ServerMessage::GithubAuthed { .. }
                        | ServerMessage::GithubLogout { .. }
                        | ServerMessage::GithubAccountList { .. }
                        | ServerMessage::RepoList { .. } => None,
                        ServerMessage::Chunk { content, .. } => Some(AgentMessage::ResponseChunk(content)),
                        ServerMessage::Thinking { content, .. } => Some(AgentMessage::ThinkingChunk(content)),
                        ServerMessage::ToolRequest {
                            id,
                            name,
                            args,
                            requires_approval,
                            ..
                        } => {
                            // Forward to the TUI first. The approval handler decides whether
                            // this tool may execute locally and sends ToolResult back to the server.
                            Some(AgentMessage::ToolRequest {
                                tool_id: id,
                                tool_name: name,
                                args,
                                requires_approval,
                            })
                        }
                        ServerMessage::ToolProgress {
                            id,
                            percent,
                            message,
                            ..
                        } => Some(AgentMessage::ToolProgress {
                            tool_id: id,
                            percent,
                            message,
                        }),
                        ServerMessage::ToolResult { id, output, .. } => Some(AgentMessage::ToolCompleted {
                            tool_id: id,
                            result: CoreToolResult {
                                success: true,
                                output,
                                error: None,
                            },
                        }),
                        ServerMessage::Done {
                            tokens_used,
                            duration_ms,
                            estimated_context_tokens,
                            max_context_tokens,
                            compaction_trigger_tokens,
                            ..
                        } => {
                            saw_terminal = true;
                            Some(AgentMessage::ResponseComplete {
                                tokens_used,
                                duration_ms,
                                estimated_context_tokens,
                                max_context_tokens,
                                compaction_trigger_tokens,
                            })
                        }
                        ServerMessage::Error { message, .. } => {
                            saw_terminal = true;
                            Some(AgentMessage::Error { message })
                        }
                        ServerMessage::AskUserQuestion {
                            question,
                            options,
                            allow_freeform,
                            ..
                        } => Some(AgentMessage::AskUserQuestion {
                            question,
                            options,
                            allow_freeform,
                        }),
                    };

                    if let Some(agent_msg) = mapped {
                        let terminal = matches!(
                            agent_msg,
                            AgentMessage::ResponseComplete { .. } | AgentMessage::Error { .. }
                        );
                        tracing::debug!(msg_type = agent_message_kind(&agent_msg), terminal, "sending agent event to TUI");
                        tx.send(agent_msg)
                            .await
                            .map_err(|e| {
                                tracing::error!(error = %e, "failed to send agent event to TUI channel");
                                format!("No se pudo actualizar la TUI: {}", e)
                            })?;
                        if terminal {
                            saw_terminal = true;
                            // Don't close immediately — server may send SessionUpdated
                            // with generated title/preview shortly after Done.
                            // Drain for up to 4 seconds then close.
                            let deadline = tokio::time::Instant::now()
                                + tokio::time::Duration::from_secs(4);
                            loop {
                                let remaining = deadline.saturating_duration_since(
                                    tokio::time::Instant::now(),
                                );
                                if remaining.is_zero() {
                                    break;
                                }
                                match tokio::time::timeout(remaining, socket.next()).await {
                                    Ok(Some(Ok(WsMessage::Text(t)))) => {
                                        if let Ok(m) = serde_json::from_str::<ServerMessage>(&t) {
                                            if let ServerMessage::SessionUpdated { session } = m {
                                                let _ = tx
                                                    .send(AgentMessage::SessionMetadataUpdated {
                                                        session_id: session.id,
                                                        name: session.name,
                                                        preview: session.preview,
                                                    })
                                                    .await;
                                            }
                                        }
                                    }
                                    _ => break,
                                }
                            }
                            break;
                        }
                    }
                }
            }
        }

        if !saw_terminal {
            let _ = tx
                .send(AgentMessage::ResponseComplete {
                    tokens_used: 0,
                    duration_ms: 0,
                    estimated_context_tokens: 0,
                    max_context_tokens: 0,
                    compaction_trigger_tokens: 0,
                })
                .await;
        }

        Ok(())
    }

    fn current_prompt_profile(connection_mode: &str) -> PromptProfile {
        PromptProfile {
            assistant_name: "Blazer".into(),
            surface: ClientSurface::Tui,
            workload: PromptWorkload::Coding,
            execution_mode: if connection_mode == "server" {
                PromptExecutionMode::Server
            } else {
                PromptExecutionMode::Direct
            },
            additional_instructions: None,
        }
    }

    fn client_config_path_for_write() -> std::result::Result<std::path::PathBuf, String> {
        if let Some(path) = find_client_config_path() {
            return Ok(path);
        }
        let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
        Ok(cwd.join("codex-client.toml"))
    }

    fn load_client_toml_for_write(
    ) -> std::result::Result<(std::path::PathBuf, CodexClientToml), String> {
        let path = Self::client_config_path_for_write()?;
        let config = if path.exists() {
            let content = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
            toml::from_str::<CodexClientToml>(&content).map_err(|e| e.to_string())?
        } else {
            let current = Self::llm_from_env().ok();
            CodexClientToml {
                connection: Some(CodexClientTomlConnection {
                    mode: Some("direct".into()),
                    provider: Some("custom".into()),
                    auth_namespace: Some("tui".into()),
                    server_url: Some("http://localhost:8080".into()),
                    server_provider: None,
                    server_model: None,
                    base_url: current.as_ref().map(|cfg| cfg.endpoint.clone()),
                    model: current.as_ref().map(|cfg| cfg.model.clone()),
                    model_name: None,
                    api_key: None,
                    api_key_env: None,
                    api_format: None,
                    reasoning_effort: current
                        .as_ref()
                        .and_then(|cfg| cfg.reasoning_effort.clone()),
                }),
                workspace: None,
            }
        };
        Ok((path, config))
    }

    fn save_client_toml(
        path: &std::path::Path,
        config: &CodexClientToml,
    ) -> std::result::Result<(), String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let rendered = toml::to_string_pretty(config).map_err(|e| e.to_string())?;
        std::fs::write(path, rendered).map_err(|e| e.to_string())
    }

    fn apply_connection_runtime_overrides(connection: &CodexClientTomlConnection) {
        if let Some(endpoint) = connection
            .base_url
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            std::env::set_var("CODEX_LLM_ENDPOINT", endpoint);
        }
        if let Some(model) = connection
            .model
            .as_deref()
            .or(connection.model_name.as_deref())
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            std::env::set_var("CODEX_LLM_MODEL", model);
        }
        match connection
            .api_key
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            Some(api_key) => std::env::set_var("CODEX_LLM_API_KEY", api_key),
            None => std::env::remove_var("CODEX_LLM_API_KEY"),
        }
    }

    fn update_client_connection<F>(&mut self, mutator: F) -> std::result::Result<String, String>
    where
        F: FnOnce(&mut CodexClientTomlConnection),
    {
        let (path, mut config) = Self::load_client_toml_for_write()?;
        let connection = config
            .connection
            .get_or_insert_with(|| CodexClientTomlConnection {
                mode: Some("direct".into()),
                provider: Some("openai_compat".into()),
                server_url: Some("http://localhost:8080".into()),
                ..CodexClientTomlConnection::default()
            });
        mutator(connection);
        Self::apply_connection_runtime_overrides(connection);
        Self::save_client_toml(&path, &config)?;
        Ok(path.display().to_string())
    }

    fn add_welcome_message(&mut self) {
        let connection_mode = Self::resolved_connection_mode();
        let (llm_info, status) = match connection_mode.as_str() {
            "server" => {
                let server_url = Self::resolved_server_url();
                match self.refresh_server_backend_state() {
                    Ok(state) => {
                        let active_model = state.active_model.clone().unwrap_or_else(|| "—".into());
                        (
                            format!("[server  {}  {}]", server_url, active_model),
                            AppStatus::Ready,
                        )
                    }
                    Err(error) => {
                        self.clear_server_backend_cache();
                        (
                            format!("[server  {}  sin backend: {}]", server_url, error),
                            AppStatus::Error(format!("No se pudo conectar al server: {}", error)),
                        )
                    }
                }
            }
            "offline" => ("[offline]".into(), AppStatus::Ready),
            _ => match Self::llm_from_env() {
                Ok(cfg) => (
                    format!("[{}  {}]", cfg.model, cfg.endpoint),
                    AppStatus::Ready,
                ),
                Err(err) => (
                    format!("[LLM no configurado: {}]", err),
                    AppStatus::Error(
                        "Crea codex-client.toml, ~/.blazer/client.toml o codex-server.toml"
                            .to_string(),
                    ),
                ),
            },
        };
        if let Some(s) = self.active_session_mut() {
            s.messages.push(ChatMessage {
                id: "welcome".into(),
                role: MessageRole::System,
                content: format!(
                    "Blazer listo.  {}\n\n\
                    Escribe lo que necesitas en lenguaje natural.\n\
                    Escribe / para ver los comandos disponibles.",
                    llm_info
                ),
                thinking: None,
                tools: vec![],
                attachments: vec![],

                timestamp: chrono::Local::now().into(),
            });
        }
        self.status = status;
    }

    /// Open modal for a tool execution
    fn open_tool_modal(&mut self, tool: &ToolExecution) {
        let file_path = tool
            .args
            .get("path")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();

        let (status, duration) = match &tool.status {
            ToolStatus::Success { duration_ms } => ("Success".into(), format!("{}ms", duration_ms)),
            ToolStatus::Error { message } => ("Error".into(), message.clone()),
            ToolStatus::Running {
                percent,
                elapsed_ms,
            } => ("Running".into(), format!("{}% ({}ms)", percent, elapsed_ms)),
            ToolStatus::AwaitingApproval => ("Awaiting Approval".into(), "-".into()),
            ToolStatus::Pending => ("Pending".into(), "-".into()),
            ToolStatus::Rejected => ("Rejected".into(), "-".into()),
        };

        let mut left_lines = vec![];
        let mut right_lines = vec![];
        let mut diff_lines = vec![];
        let mut output_lines = vec![];
        let mut is_diff = false;
        let mut is_creation = false;

        if let Some(result) = &tool.result {
            match tool.tool_name.as_str() {
                "edit_file" => {
                    is_diff = true;
                    // Mock side-by-side diff
                    let (left, right) = generate_mock_side_by_side(&file_path);
                    left_lines = left;
                    right_lines = right;
                }
                "write_file" => {
                    is_diff = true;
                    is_creation = true;
                    // Show the written content (args.content), not just the success message
                    let written = tool
                        .args
                        .get("content")
                        .and_then(|v| v.as_str())
                        .unwrap_or(result.output.as_str());
                    right_lines = written
                        .lines()
                        .enumerate()
                        .map(|(i, line)| DiffLine {
                            line_number: Some(i + 1),
                            content: line.to_string(),
                            diff_type: DiffType::Added,
                        })
                        .collect();
                }
                "read_file" => {
                    diff_lines = result
                        .output
                        .lines()
                        .enumerate()
                        .map(|(i, line)| DiffLine {
                            line_number: Some(i + 1),
                            content: line.to_string(),
                            diff_type: DiffType::Context,
                        })
                        .collect();
                }
                _ => {
                    output_lines = result.output.lines().map(|s| s.to_string()).collect();
                }
            }
        }

        let tool_icon = ToolType::from_name(&tool.tool_name)
            .map(|tt| tt.icon().to_string())
            .unwrap_or_else(|| "⚙".to_string());
        self.modal = Some(AppModal::Tool(ToolModal {
            tool_name: tool.tool_name.clone(),
            tool_icon,
            file_path,
            status,
            duration,
            diff_lines,
            left_lines,
            right_lines,
            output_lines,
            is_diff,
            is_creation,
        }));
        self.modal_scroll = 0;
    }

    fn close_modal(&mut self) {
        self.modal = None;
        self.modal_scroll = 0;
        self.modal_rendered_area = None;
    }

    /// Indices into COMMANDS that match the current input prefix (after `/`)
    fn filtered_commands(&self) -> Vec<usize> {
        let input = self
            .active_session()
            .map_or(String::new(), |s| s.input.clone());
        let Some(prefix) = slash_menu_query(&input) else {
            return vec![];
        };
        COMMANDS
            .iter()
            .enumerate()
            .filter(|(_, (name, short, _))| {
                prefix.is_empty() || name.starts_with(prefix) || short.starts_with(prefix)
            })
            .map(|(i, _)| i)
            .collect()
    }

    /// Build file index by walking CWD (cached after first call)
    fn build_file_index(&mut self) {
        if !self.file_index.is_empty() {
            return;
        }
        use walkdir::WalkDir;
        let mut files: Vec<String> = Vec::new();
        for entry in WalkDir::new(".")
            .follow_links(false)
            .into_iter()
            .filter_entry(|e| {
                let name = e.file_name().to_string_lossy();
                !name.starts_with('.')
                    && name != "target"
                    && name != "node_modules"
                    && name != "dist"
            })
        {
            if let Ok(entry) = entry {
                if entry.file_type().is_file() {
                    let path = entry.path().display().to_string();
                    let path = path
                        .trim_start_matches(".\\")
                        .trim_start_matches("./")
                        .to_string();
                    files.push(path);
                }
            }
        }
        files.sort();
        self.file_index = files;
    }

    /// Text after the last '@' up to cursor (the mention filter)
    fn get_mention_filter(&self) -> String {
        let input = self
            .active_session()
            .map_or(String::new(), |s| s.input.clone());
        let cursor = self.active_session().map_or(0, |s| s.input_cursor);
        let before = &input[..cursor];
        if let Some(at_pos) = before.rfind('@') {
            before[at_pos + 1..].to_string()
        } else {
            String::new()
        }
    }

    /// Filtered file indices matching the current mention filter
    fn filtered_mentions(&self) -> Vec<usize> {
        let filter = self.get_mention_filter().to_lowercase();
        self.file_index
            .iter()
            .enumerate()
            .filter(|(_, f)| filter.is_empty() || f.to_lowercase().contains(&filter))
            .map(|(i, _)| i)
            .take(8)
            .collect()
    }

    /// Insert selected mention into input, replacing @<filter> with @<path>
    fn accept_mention(&mut self) {
        let mentions = self.filtered_mentions();
        let selected = self.mention_popup_selected.unwrap_or(0);
        if let Some(&file_idx) = mentions.get(selected) {
            let file_path = self.file_index[file_idx].clone();
            if is_image_path(&file_path) {
                // Remove the @... fragment from the input and attach as image chip
                if let Some(s) = self.active_session_mut() {
                    let before = &s.input[..s.input_cursor];
                    if let Some(at_pos) = before.rfind('@') {
                        let after = s.input[s.input_cursor..].to_string();
                        s.input = format!("{}{}", &s.input[..at_pos], after.trim_start());
                        s.input_cursor = at_pos;
                    }
                    let abs_path = if std::path::Path::new(&file_path).is_absolute() {
                        file_path.clone()
                    } else {
                        std::env::current_dir()
                            .ok()
                            .map(|d| d.join(&file_path).to_string_lossy().into_owned())
                            .unwrap_or(file_path.clone())
                    };
                    s.pending_images
                        .push(codex_common::llm::ImageAttachment::from_path(abs_path));
                }
            } else {
                if let Some(s) = self.active_session_mut() {
                    let before = &s.input[..s.input_cursor];
                    if let Some(at_pos) = before.rfind('@') {
                        let new_input = format!(
                            "{}{}{}",
                            &s.input[..at_pos + 1],
                            file_path,
                            &s.input[s.input_cursor..]
                        );
                        s.input_cursor = at_pos + 1 + file_path.len();
                        s.input = new_input;
                    }
                }
            }
        }
    }

    fn approve_pending_tool(&mut self) {
        let session_id = self.active_session_id.clone();
        let s = match session_id.as_ref().and_then(|id| self.sessions.get_mut(id)) {
            Some(s) => s,
            None => return,
        };
        if s.pending_approvals.is_empty() {
            return;
        }
        let approval = s.pending_approvals.remove(0);
        tracing::debug!(
            tool = %approval.tool_name,
            id = %approval.id,
            has_agent_tx = s.agent_host_tx.is_some(),
            has_ws_tx = self.server_ws_tx.is_some(),
            "approve_pending_tool called"
        );

        // Direct mode: send ApproveTool to the local agent — it executes server-side.
        if let Some(tx) = &s.agent_host_tx {
            let _ = tx.send(HostMessage::ApproveTool {
                tool_id: approval.id.clone(),
            });
        }

        // Server mode: execute the tool locally in a spawned task so the event
        // loop (and WS keepalives) are never blocked while the tool runs.
        if let Some(ws_tx) = self.server_ws_tx.clone() {
            if let Some(tool_type) = ToolType::from_name(&approval.tool_name) {
                let executor = Arc::clone(&self.tool_executor);
                let id = approval.id.clone();
                let args = approval.args.clone();
                let tool_name_log = approval.tool_name.clone();
                let server_session_id = s
                    .session
                    .as_ref()
                    .map(|session| session.id.clone())
                    .or_else(|| session_id.clone())
                    .unwrap_or_default();
                tokio::spawn(async move {
                    tracing::debug!(tool = %tool_name_log, id = %id, "local tool execution starting");
                    let (output, is_error) = match executor.execute(tool_type, args).await {
                        Ok(r) => (r.output, false),
                        Err(e) => {
                            tracing::warn!(tool = %tool_name_log, id = %id, error = %e, "local tool execution error");
                            (format!("Error: {}", e), true)
                        }
                    };
                    tracing::debug!(tool = %tool_name_log, id = %id, is_error, output_len = output.len(), "local tool execution done, sending ToolResult");
                    if let Ok(json) = serde_json::to_string(&ClientMessage::ToolResult {
                        id,
                        output,
                        is_error,
                        approval_origin: Some("approved_by_user".to_string()),
                        session_id: server_session_id,
                    }) {
                        let _ = ws_tx.send(WsMessage::Text(json.into()));
                    }
                });
            } else {
                // Unknown tool type — fall back to plain approval so agent executes it.
                if let Ok(json) = serde_json::to_string(&ClientMessage::ApproveToolExecution {
                    id: approval.id.clone(),
                }) {
                    let _ = ws_tx.send(WsMessage::Text(json.into()));
                }
            }
        }

        if s.pending_approvals.is_empty() {
            self.status = AppStatus::Generating;
        }
        self.save_history();
    }

    async fn deny_pending_tool(&mut self) {
        let s = match self
            .active_session_id
            .as_ref()
            .and_then(|id| self.sessions.get_mut(id))
        {
            Some(s) => s,
            None => return,
        };
        if s.pending_approvals.is_empty() {
            return;
        }
        let approval = s.pending_approvals.remove(0);
        if let Some(tx) = &s.agent_host_tx {
            let _ = tx.send(HostMessage::RejectTool {
                tool_id: approval.id.clone(),
            });
        }
        if let Some(ws_tx) = &self.server_ws_tx {
            if let Ok(json) = serde_json::to_string(&ClientMessage::RejectToolExecution {
                id: approval.id.clone(),
            }) {
                let _ = ws_tx.send(WsMessage::Text(json.into()));
            }
        }
        s.denied_tool_ids.insert(approval.id.clone());
        if let Some(ref mut stream) = s.streaming_response {
            if let Some(tool) = stream.tool_results.iter_mut().find(|t| t.id == approval.id) {
                tool.status = ToolStatus::Rejected;
            }
        }
        if s.pending_approvals.is_empty() {
            self.status = AppStatus::Generating;
        }
        self.save_history();
    }

    /// Auto-approve a tool that doesn't require user confirmation.
    ///
    /// Direct mode: send ApproveTool so the local agent proceeds.
    /// Server mode: execute the tool locally and send the result back, so the
    /// server agent skips its own execution and continues immediately.
    fn auto_execute_or_approve_tool(
        &self,
        tool_id: String,
        tool_name: String,
        args: serde_json::Value,
    ) {
        let s = match self
            .active_session_id
            .as_ref()
            .and_then(|id| self.sessions.get(id))
        {
            Some(s) => s,
            None => return,
        };
        // Direct mode: if the agent marked the request as not requiring approval,
        // it is already executing. Do not enqueue a stale approval message.
        if s.agent_host_tx.is_some() && self.server_ws_tx.is_none() {
            return;
        }

        // Server mode — execute locally and return the result.
        if let Some(ws_tx) = self.server_ws_tx.clone() {
            if let Some(tool_type) = ToolType::from_name(&tool_name) {
                let executor = Arc::clone(&self.tool_executor);
                let id = tool_id.clone();
                let mode = Self::normalize_mode_value(&s.mode);
                let server_session_id = s
                    .session
                    .as_ref()
                    .map(|session| session.id.clone())
                    .or_else(|| self.active_session_id.clone())
                    .unwrap_or_default();
                tokio::spawn(async move {
                    let (output, is_error) = match executor.execute(tool_type, args).await {
                        Ok(r) => (r.output, false),
                        Err(e) => (format!("Error: {}", e), true),
                    };
                    if let Ok(json) = serde_json::to_string(&ClientMessage::ToolResult {
                        id,
                        output,
                        is_error,
                        approval_origin: Some(format!("autoapproved_by_mode:{}", mode)),
                        session_id: server_session_id,
                    }) {
                        let _ = ws_tx.send(WsMessage::Text(json.into()));
                    }
                });
            } else {
                // Unknown tool type — fall back to plain approval.
                if let Ok(json) =
                    serde_json::to_string(&ClientMessage::ApproveToolExecution { id: tool_id })
                {
                    let _ = ws_tx.send(WsMessage::Text(json.into()));
                }
            }
        }
    }

    fn submit_pending_user_answer(&mut self) {
        let Some(question) = self
            .active_session()
            .and_then(|s| s.pending_user_question.as_ref())
        else {
            return;
        };

        let question_text = question.question.trim().to_string();
        let is_freeform_selected = question.allow_freeform
            && question.selected_option == Some(question.options.len());
        let answer = if is_freeform_selected {
            question.freeform_input.trim().to_string()
        } else if let Some(index) = question.selected_option {
            question.options.get(index).cloned().unwrap_or_default()
        } else {
            String::new()
        };

        if answer.trim().is_empty() {
            self.push_system_message("Necesito una respuesta antes de continuar.");
            return;
        }

        let server_session_id = self
            .active_session()
            .and_then(|s| s.session.as_ref().map(|session| session.id.clone()))
            .or_else(|| self.active_session_id.clone())
            .unwrap_or_default();

        if let Some(s) = self.active_session_mut() {
            if let Some(tx) = &s.agent_host_tx {
                let _ = tx.send(HostMessage::UserInputResponse(answer.clone()));
            }
        }
        if let Some(ws_tx) = &self.server_ws_tx {
            if let Ok(json) = serde_json::to_string(&ClientMessage::AnswerUserQuestion {
                session_id: server_session_id,
                id: String::new(),
                answer: answer.clone(),
            }) {
                let _ = ws_tx.send(WsMessage::Text(json.into()));
            }
        }

        self.push_system_message(format!("Pregunta del agente: {}", question_text));
        self.push_user_message(answer);
        if let Some(s) = self.active_session_mut() {
            s.pending_user_question = None;
            s.input.clear();
            s.input_cursor = 0;
        }
        self.clear_input_selection();
        self.status = AppStatus::Generating;
        self.save_history();
    }

    fn handle_click(&mut self, x: u16, y: u16) {
        // If modal is open: close only when clicking outside the modal area
        if self.modal.is_some() {
            let inside = self.modal_rendered_area.map_or(false, |area| {
                x >= area.x && x < area.x + area.width && y >= area.y && y < area.y + area.height
            });
            if !inside {
                self.close_modal();
                return;
            }

            for region in &self.clickable_regions.clone() {
                if x >= region.rect.x
                    && x < region.rect.x + region.rect.width
                    && y >= region.rect.y
                    && y < region.rect.y + region.rect.height
                {
                    match region.action.clone() {
                        ClickAction::SelectProviderEntry(idx) => {
                            if let Some(AppModal::ProviderPicker(modal)) = self.modal.as_mut() {
                                modal.selected =
                                    idx.min(modal.filtered_indices.len().saturating_sub(1));
                                self.pending_modal_click =
                                    Some(ClickAction::SelectProviderEntry(idx));
                            }
                        }
                        ClickAction::SelectModelEntry(idx) => {
                            if let Some(AppModal::ModelPicker(modal)) = self.modal.as_mut() {
                                modal.selected =
                                    idx.min(modal.filtered_indices.len().saturating_sub(1));
                                self.pending_modal_click = Some(ClickAction::SelectModelEntry(idx));
                            }
                        }
                        ClickAction::SelectSessionEntry(idx) => {
                            if let Some(AppModal::SessionPicker(modal)) = self.modal.as_mut() {
                                modal.selected =
                                    idx.min(modal.filtered_indices.len().saturating_sub(1));
                                self.pending_modal_click =
                                    Some(ClickAction::SelectSessionEntry(idx));
                            }
                        }
                        _ => {}
                    }
                    return;
                }
            }
            if let Some(action) = self.modal_click_action(x, y) {
                match action.clone() {
                    ClickAction::SelectProviderEntry(idx) => {
                        if let Some(AppModal::ProviderPicker(modal)) = self.modal.as_mut() {
                            modal.selected =
                                idx.min(modal.filtered_indices.len().saturating_sub(1));
                        }
                    }
                    ClickAction::SelectModelEntry(idx) => {
                        if let Some(AppModal::ModelPicker(modal)) = self.modal.as_mut() {
                            modal.selected =
                                idx.min(modal.filtered_indices.len().saturating_sub(1));
                        }
                    }
                    ClickAction::SelectSessionEntry(idx) => {
                        if let Some(AppModal::SessionPicker(modal)) = self.modal.as_mut() {
                            modal.selected =
                                idx.min(modal.filtered_indices.len().saturating_sub(1));
                        }
                    }
                    _ => {}
                }
                self.pending_modal_click = Some(action);
            }
            return;
        }

        // If mention popup is open, only handle mention item clicks
        if self.mention_popup_selected.is_some() {
            for region in &self.clickable_regions.clone() {
                if let ClickAction::SelectMention(visual_idx) = &region.action {
                    if x >= region.rect.x
                        && x < region.rect.x + region.rect.width
                        && y >= region.rect.y
                        && y < region.rect.y + region.rect.height
                    {
                        self.mention_popup_selected = Some(*visual_idx);
                        self.accept_mention();
                        return;
                    }
                }
            }
            self.mention_popup_selected = None;
            return;
        }

        // If command menu is open, only handle menu item clicks
        if self.command_menu_selected.is_some() {
            for region in &self.clickable_regions.clone() {
                if let ClickAction::SelectCommand(cmd_idx) = &region.action {
                    if x >= region.rect.x
                        && x < region.rect.x + region.rect.width
                        && y >= region.rect.y
                        && y < region.rect.y + region.rect.height
                    {
                        let cmd_name = COMMANDS[*cmd_idx].0;
                        self.execute_or_queue_command(format!("/{}", cmd_name));
                        if let Some(s) = self.active_session_mut() {
                            s.input.clear();
                            s.input_cursor = 0;
                        }
                        self.command_menu_selected = None;
                        return;
                    }
                }
            }
            // Click outside menu - close menu
            self.command_menu_selected = None;
            return;
        }

        if self.mode_menu_selected.is_some() {
            for region in &self.clickable_regions.clone() {
                if let ClickAction::SelectMode(idx) = &region.action {
                    if x >= region.rect.x
                        && x < region.rect.x + region.rect.width
                        && y >= region.rect.y
                        && y < region.rect.y + region.rect.height
                    {
                        self.apply_mode_selection(*idx);
                        return;
                    }
                }
            }
            self.mode_menu_selected = None;
            return;
        }

        // Check scrollbar clicks first
        if let Some(scroll_area) = self.scroll_area {
            let area = scroll_area.area;
            // Scrollbar is on the right edge
            let scrollbar_x = area.x + area.width - 1;

            if x == scrollbar_x && y >= area.y && y < area.y + area.height {
                let relative_y = y - area.y;

                // Top button (▲)
                if relative_y == 0 {
                    if let Some(s) = self.active_session_mut() {
                        s.scroll_offset = s.scroll_offset.saturating_sub(3);
                    }
                    return;
                }
                // Bottom button (▼)
                if relative_y == area.height - 1 {
                    if let Some(s) = self.active_session_mut() {
                        s.scroll_offset = (s.scroll_offset + 3).min(scroll_area.max_scroll);
                    }
                    return;
                }
                // Click on track - jump to position
                let track_height = area.height.saturating_sub(2) as usize; // minus buttons
                if track_height > 0 {
                    let click_pos = (relative_y - 1) as usize; // -1 for top button
                    let new_scroll = (click_pos * scroll_area.max_scroll) / track_height;
                    if let Some(s) = self.active_session_mut() {
                        s.scroll_offset = new_scroll.min(scroll_area.max_scroll);
                    }
                }
                return;
            }
        }

        // Image chip regions are rendered outside the chat area — check them globally first
        for region in &self.clickable_regions.clone() {
            if x >= region.rect.x
                && x < region.rect.x + region.rect.width
                && y >= region.rect.y
                && y < region.rect.y + region.rect.height
            {
                match &region.action {
                    ClickAction::RemoveImage(idx) => {
                        if let Some(s) = self.active_session_mut() {
                            if *idx < s.pending_images.len() {
                                s.pending_images.remove(*idx);
                            }
                        }
                        return;
                    }
                    ClickAction::PreviewImage(idx) => {
                        let path = self
                            .active_session()
                            .and_then(|s| s.pending_images.get(*idx))
                            .map(|img| img.path.clone());
                        if let Some(path) = path {
                            self.modal = Some(AppModal::ImagePreview(path));
                        }
                        return;
                    }
                    _ => {}
                }
            }
        }

        // Check clickable regions (only if click is within chat area)
        let in_chat_area = self.chat_area.map_or(false, |area| {
            x >= area.x && x < area.x + area.width && y >= area.y && y < area.y + area.height
        });

        if !in_chat_area {
            return;
        }

        for region in &self.clickable_regions.clone() {
            if x >= region.rect.x
                && x < region.rect.x + region.rect.width
                && y >= region.rect.y
                && y < region.rect.y + region.rect.height
            {
                match &region.action {
                    ClickAction::ToggleThinking(id) => {
                        if let Some(s) = self.active_session_mut() {
                            if s.collapsed_thinking.contains(id) {
                                s.collapsed_thinking.remove(id);
                            } else {
                                s.collapsed_thinking.insert(id.clone());
                            }
                        }
                    }
                    ClickAction::ToggleTool(id) => {
                        if let Some(s) = self.active_session_mut() {
                            if s.collapsed_tools.contains(id) {
                                s.collapsed_tools.remove(id);
                            } else {
                                s.collapsed_tools.insert(id.clone());
                            }
                        }
                    }
                    ClickAction::OpenToolModal(tool) => {
                        self.open_tool_modal(tool);
                    }
                    ClickAction::SelectApproval(opt) => {
                        self.pending_approval_click = Some(*opt);
                    }
                    ClickAction::SelectUserQuestionOption(idx) => {
                        if let Some(s) = self.active_session_mut() {
                            if let Some(question) = s.pending_user_question.as_mut() {
                                question.selected_option = Some(*idx);
                            }
                        }
                    }
                    ClickAction::RemoveImage(idx) => {
                        if let Some(s) = self.active_session_mut() {
                            if *idx < s.pending_images.len() {
                                s.pending_images.remove(*idx);
                            }
                        }
                    }
                    ClickAction::SelectCommand(_)
                    | ClickAction::SelectMention(_)
                    | ClickAction::SelectMode(_)
                    | ClickAction::PreviewImage(_)
                    | ClickAction::SelectProviderEntry(_)
                    | ClickAction::SelectModelEntry(_)
                    | ClickAction::SelectSessionEntry(_) => {
                        // Handled in the global first-pass or their respective popup blocks
                    }
                }
                break;
            }
        }
    }

    fn modal_click_action(&self, x: u16, y: u16) -> Option<ClickAction> {
        let area = self.modal_rendered_area?;
        if x < area.x || x >= area.x + area.width || y < area.y || y >= area.y + area.height {
            return None;
        }

        let inner = area.inner(&ratatui::layout::Margin {
            vertical: 1,
            horizontal: 1,
        });
        let list_y = inner.y.saturating_add(4);
        if y < list_y {
            return None;
        }

        match self.modal.as_ref()? {
            AppModal::ModelPicker(modal) => {
                let visual_idx = y.saturating_sub(list_y) as usize;
                (visual_idx < modal.filtered_indices.len())
                    .then_some(ClickAction::SelectModelEntry(visual_idx))
            }
            AppModal::SessionPicker(modal) => {
                let visual_idx = (y.saturating_sub(list_y) / 2) as usize;
                (visual_idx < modal.filtered_indices.len())
                    .then_some(ClickAction::SelectSessionEntry(visual_idx))
            }
            AppModal::ProviderPicker(modal) => {
                if modal.api_key_step.is_some() {
                    return None;
                }
                let first_addable_pos = modal
                    .filtered_indices
                    .iter()
                    .enumerate()
                    .find(|(_, &idx)| {
                        modal.entries[idx].source == ProviderPickerSource::ServerAddable
                    })
                    .map(|(pos, _)| pos);

                let mut row = list_y;
                for (visual_idx, _) in modal.filtered_indices.iter().enumerate() {
                    if Some(visual_idx) == first_addable_pos {
                        if y == row {
                            return None;
                        }
                        row = row.saturating_add(1);
                    }
                    if y >= row && y < row.saturating_add(2) {
                        return Some(ClickAction::SelectProviderEntry(visual_idx));
                    }
                    row = row.saturating_add(2);
                }
                None
            }
            _ => None,
        }
    }

    async fn handle_submit(&mut self) {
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
                msg.attachments.push(codex_common::ChatAttachment {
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
        match connection_mode.as_str() {
            "server" => {
                let input = user_input.clone();
                let session_id = session_id.clone();
                let mode = self.active_session().map_or_else(
                    || "chat".to_string(),
                    |s| Self::normalize_mode_value(&s.mode),
                );
                let server_url = Self::resolved_server_url();
                tracing::info!(server_url = %server_url, session_id = %session_id, "sending message via server WS");
                let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel::<WsMessage>();
                self.server_ws_tx = Some(cmd_tx.clone());
                let images = pending_images.clone();
                tokio::spawn(async move {
                    tracing::debug!("stream_via_server task started");
                    if let Err(message) = Self::stream_via_server(
                        server_url,
                        input,
                        Some(session_id),
                        mode,
                        images,
                        tx.clone(),
                        cmd_rx,
                    )
                    .await
                    {
                        tracing::error!(error = %message, "stream_via_server error");
                        let _ = tx.send(AgentMessage::Error { message }).await;
                    } else {
                        tracing::debug!("stream_via_server completed ok");
                    }
                });
                // Forward events from rx to session_events_tx (same pattern as direct mode)
                let events_tx = self.session_events_tx.clone();
                let sid = self.active_session_id.clone().unwrap_or_default();
                tokio::spawn(async move {
                    tracing::debug!(session = %sid, "server-mode event forwarder started");
                    let mut count = 0usize;
                    while let Some(msg) = rx.recv().await {
                        count += 1;
                        tracing::debug!(session = %sid, n = count, msg_type = agent_message_kind(&msg), "forwarding agent event");
                        if events_tx.send((sid.clone(), msg)).is_err() {
                            tracing::warn!(session = %sid, "session_events_tx closed, stopping forwarder");
                            break;
                        }
                    }
                    tracing::debug!(session = %sid, total = count, "server-mode event forwarder done");
                });
            }
            _ => {
                let llm = match Self::llm_from_env() {
                    Ok(cfg) => cfg,
                    Err(err) => {
                        self.status = AppStatus::Error(format!("LLM no configurado: {}", err));
                        if let Some(s) = self.active_session_mut() {
                            s.streaming_response = None;
                        }
                        return;
                    }
                };

                let config = ProviderConfig {
                    provider: Self::resolved_provider_kind(),
                    base_url: llm.endpoint,
                    api_key: llm.api_key,
                    model_name: Some(llm.model),
                    reasoning_effort: llm.reasoning_effort,
                    ..ProviderConfig::default()
                };
                let provider = create_provider(config);
                let cwd = std::env::current_dir().ok();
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
                let workspace_dir = cwd
                    .as_deref()
                    .and_then(|path| {
                        codex_core::find_project_root(Some(path))
                            .or_else(|| Some(path.to_path_buf()))
                    })
                    .unwrap_or_else(|| std::path::PathBuf::from("."));

                // Set up memory directories
                let global_memory_dir = dirs::home_dir()
                    .map(|h| h.join(".blazer").join("memory"))
                    .unwrap_or_else(|| std::path::PathBuf::from(".blazer/memory"));
                let _ = std::fs::create_dir_all(&global_memory_dir);
                let workspace_memory_dir = codex_core::blazer_workspaces_dir()
                    .join(codex_core::workspace_id_from_path(&workspace_dir))
                    .join("memory");
                let _ = std::fs::create_dir_all(&workspace_memory_dir);

                let base_system_prompt = build_system_prompt_with_workspace(
                    &Self::current_prompt_profile(connection_mode.as_str()),
                    cwd.as_deref(),
                );

                // Build memory prompt from all memory roots
                let memory_prompt = build_memory_prompt_with_roots(
                    cwd.as_deref(),
                    &[
                        MemoryRoot::new(workspace_memory_dir.clone(), MemoryScope::Workspace),
                        MemoryRoot::new(
                            global_memory_dir.join("platform").join("tui"),
                            MemoryScope::Platform,
                        ),
                        MemoryRoot::new(global_memory_dir.clone(), MemoryScope::Global),
                    ],
                );
                let system_prompt = if memory_prompt.is_empty() {
                    base_system_prompt
                } else {
                    format!("{}\n\n{}", base_system_prompt, memory_prompt)
                };

                let local_memory_manifest =
                    build_local_memory_manifest(&workspace_dir, &global_memory_dir);

                let session_store_dir = codex_core::blazer_sessions_dir_for_project(&workspace_dir);
                let workspace_root = session_store_dir
                    .parent()
                    .map(|p| p.to_path_buf())
                    .unwrap_or_else(|| session_store_dir.clone());
                let (host_tx, host_rx) = tokio::sync::mpsc::unbounded_channel::<HostMessage>();
                let user_hooks = codex_core::UserConfigurableHook::new(
                    session_id.clone(),
                    Some(workspace_dir.clone()),
                );
                let lsp_hook_dir = workspace_dir.clone();
                let mut builder = AgentBuilder::new()
                    .main_provider(provider)
                    .system_prompt(system_prompt)
                    .host_capabilities_manifest(local_memory_manifest)
                    .session_id(session_id.clone())
                    .session_store_dir(session_store_dir.clone())
                    .workspace_root(workspace_root)
                    .workspace_dir(workspace_dir)
                    .host_message_receiver(host_rx)
                    .with_auto_approve_read_only(self.is_chat_mode())
                    .permission_mode(permission_mode)
                    .with_hook(Arc::new(WorkspaceChangeHook::new(
                        session_store_dir,
                        session_id.clone(),
                    )))
                    .with_hook(LspDiagnosticsHook::new(
                        lsp_hook_dir,
                        3,
                        3000,
                    ))
                    .with_hook(Arc::new(user_hooks));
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
                match builder.build(tx) {
                    Ok(mut agent) => {
                        // Store host_tx in the session state
                        if let Some(s) = self.active_session_mut() {
                            s.agent_host_tx = Some(host_tx);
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
            } => {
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
                        s.pending_approvals.push(PendingApproval {
                            id: tool_id,
                            tool_name,
                            args,
                        });
                    } else {
                        let tool_id2 = tool_id.clone();
                        let tool_name2 = tool_name.clone();
                        let args2 = args.clone();
                        drop(s);
                        self.auto_execute_or_approve_tool(tool_id2, tool_name2, args2);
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
                if let Some(s) = self.sessions.get_mut(session_id) {
                    if s.denied_tool_ids.contains(&tool_id) {
                        s.active_tool_catalog.remove(&tool_id);
                        s.tool_start_times.remove(&tool_id);
                        return;
                    }
                    let duration_ms = s
                        .tool_start_times
                        .remove(&tool_id)
                        .map(|t| t.elapsed().as_millis() as u64)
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
            AgentMessage::ResponseComplete { tokens_used, .. } => {
                self.last_response_tokens_used = tokens_used;
                if let Some(s) = self.sessions.get_mut(session_id) {
                    s.agent_host_tx = None;
                    s.pending_user_question = None;
                    s.is_agent_running = false;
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
                if self
                    .active_session()
                    .and_then(|s| s.session.as_ref())
                    .map_or(false, |sess| sess.id == meta_session_id)
                {
                    self.apply_local_session_metadata(Some(name), preview);
                    self.save_history();
                }
            }
            _ => {}
        }
    }

    /// Move the current streaming_response into messages list.
    fn finalize_streaming_message(&mut self) {
        let stream = {
            let s = match self.active_session_mut() {
                Some(s) => s,
                None => return,
            };
            s.streaming_response.take()
        };
        if let Some(mut stream) = stream {
            if stream.content.trim().is_empty() && !stream.tool_results.is_empty() {
                stream.content = Self::summarize_tool_activity(&stream.tool_results);
            }
            let has_visible_payload = !stream.content.trim().is_empty()
                || stream.thinking.chars().any(|ch| !ch.is_whitespace())
                || !stream.tool_results.is_empty();

            if !has_visible_payload {
                let suppress_warning = self.active_session_mut().map_or(false, |s| {
                    let suppress = s.suppress_next_empty_stream_warning;
                    s.suppress_next_empty_stream_warning = false;
                    suppress
                });
                if !suppress_warning {
                    self.push_system_message(
                        "El modelo no devolvió texto ni herramientas visibles para este mensaje.",
                    );
                }
                self.scroll_to_bottom();
                self.save_history();
                return;
            }

            let id = uuid::Uuid::new_v4().to_string();
            if let Some(s) = self.active_session_mut() {
                s.suppress_next_empty_stream_warning = false;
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
            }
        }
        if let Some(s) = self.active_session_mut() {
            s.active_tool_catalog.clear();
            s.tool_start_times.clear();
        }
        self.scroll_to_bottom();
        // In server mode the agent runs remotely and never writes to the local JSONL.
        // Persist the completed turn (last user + last assistant message) locally so
        // the session can be resumed later from the /sessions picker.
        if Self::resolved_connection_mode() == "server" {
            self.persist_server_mode_turn_to_jsonl();
        }
        self.save_history();
        self.maybe_generate_local_session_metadata();
        self.save_history();
    }

    /// Append the most recent user + assistant exchange to the local JSONL so
    /// server-mode sessions are preserved for later /sessions loading.
    fn persist_server_mode_turn_to_jsonl(&self) {
        let s = match self.active_session() {
            Some(s) => s,
            None => return,
        };
        let Some(session) = &s.session else {
            return;
        };
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let mut store = match SessionStore::new_for_project(&cwd, &session.id) {
            Ok(s) => s,
            Err(_) => return,
        };
        let ts = now_ts();
        // Find the last user message and last assistant message.
        let last_user = s
            .messages
            .iter()
            .rev()
            .find(|m| matches!(m.role, MessageRole::User));
        let last_assistant = s
            .messages
            .iter()
            .rev()
            .find(|m| matches!(m.role, MessageRole::Assistant));
        if let Some(user_msg) = last_user {
            let _ = store.append(&SessionEntry::User {
                content: user_msg.content.clone(),
                ts: ts.clone(),
            });
        }
        if let Some(asst_msg) = last_assistant {
            let _ = store.append(&SessionEntry::Assistant {
                content: asst_msg.content.clone(),
                thinking: asst_msg.thinking.clone(),
                ts: ts.clone(),
                input_tokens: None,
                output_tokens: None,
                model: None,
                provider: None,
            });
        }
    }

    fn begin_streaming_segment(&mut self) {
        if let Some(s) = self.active_session_mut() {
            if s.streaming_response.is_none() {
                s.streaming_response = Some(StreamingResponse {
                    thinking: String::new(),
                    content: String::new(),
                    tool_results: vec![],
                    partial_tool: None,
                });
            }
        }
    }

    fn should_roll_stream_before_tool(&self) -> bool {
        self.active_session()
            .and_then(|s| s.streaming_response.as_ref())
            .is_some_and(|stream| {
                !stream.thinking.trim().is_empty() || !stream.content.trim().is_empty()
            })
    }

    fn should_roll_stream_after_tool_phase(&self) -> bool {
        self.active_session()
            .and_then(|s| s.streaming_response.as_ref())
            .is_some_and(|stream| {
                !stream.tool_results.is_empty()
                    && stream.thinking.trim().is_empty()
                    && stream.content.trim().is_empty()
            })
    }

    fn ensure_tool_entry<'a>(
        stream: &'a mut StreamingResponse,
        tool_id: &str,
        tool_name: &str,
        args: serde_json::Value,
    ) -> &'a mut ToolExecution {
        if let Some(index) = stream
            .tool_results
            .iter()
            .position(|tool| tool.id == tool_id)
        {
            return &mut stream.tool_results[index];
        }
        stream.tool_results.push(ToolExecution {
            id: tool_id.to_string(),
            tool_name: tool_name.to_string(),
            args,
            status: ToolStatus::Pending,
            result: None,
        });
        let index = stream.tool_results.len().saturating_sub(1);
        &mut stream.tool_results[index]
    }

    fn ensure_tool_entry_from_stub<'a>(
        stream: &'a mut StreamingResponse,
        tool_id: &str,
        fallback: Option<ToolStub>,
    ) -> &'a mut ToolExecution {
        if let Some(index) = stream
            .tool_results
            .iter()
            .position(|tool| tool.id == tool_id)
        {
            return &mut stream.tool_results[index];
        }
        let (tool_name, args) = fallback
            .map(|stub| (stub.tool_name, stub.args))
            .unwrap_or_else(|| ("tool".to_string(), serde_json::json!({})));
        stream.tool_results.push(ToolExecution {
            id: tool_id.to_string(),
            tool_name,
            args,
            status: ToolStatus::Pending,
            result: None,
        });
        let index = stream.tool_results.len().saturating_sub(1);
        &mut stream.tool_results[index]
    }

    fn summarize_tool_activity(tool_results: &[ToolExecution]) -> String {
        let mut parts = Vec::new();
        for tool in tool_results.iter().take(4) {
            let status = match &tool.status {
                ToolStatus::Success { .. } => "ok",
                ToolStatus::Error { .. } => "error",
                ToolStatus::AwaitingApproval => "approval",
                ToolStatus::Rejected => "rejected",
                ToolStatus::Running { .. } => "running",
                ToolStatus::Pending => "pending",
            };
            parts.push(format!("{} ({})", tool.tool_name, status));
        }

        let mut summary = String::from("Actividad de herramientas:\n- ");
        summary.push_str(&parts.join("\n- "));
        if tool_results.len() > 4 {
            summary.push_str(&format!("\n- … {} más", tool_results.len() - 4));
        }
        summary
    }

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
                let msg = self.set_reasoning_effort_for_current_connection(parts.get(1).copied());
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
                                        "Crea codex-client.toml, ~/.blazer/client.toml o codex-server.toml"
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
                                .push(codex_common::llm::ImageAttachment::from_path(path));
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
                         /provider oracle [id|clear] — Ver/cambiar oracle provider (server mode)\n\
                         /server <url>  — Guardar URL del codex-server\n\
                         /thinking /t   — Toggle pensamiento\n\
                         /attach /att   — Adjuntar imagen del portapapeles\n\
                         /attach <ruta> — Adjuntar imagen desde ruta de archivo\n\
                         /help /h /?    — Este mensaje\n\n\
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
                         1/2/3          — Aprobar / Aprobar sesión / Denegar tool",
                         mode_name
                      );
                self.push_system_message(content);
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





/// Build a minimal host capabilities manifest JSON for local TUI usage.
/// Only includes the `memory` section — enough for memory_index/read/save to work.
fn build_local_memory_manifest(
    workspace_dir: &std::path::Path,
    global_memory_dir: &std::path::Path,
) -> String {
    let workspace_memory = codex_core::blazer_workspaces_dir()
        .join(codex_core::workspace_id_from_path(workspace_dir))
        .join("memory");
    let platform_memory = global_memory_dir.join("platform").join("tui");
    serde_json::json!({
        "memory": {
            "workspace": workspace_memory.display().to_string(),
            "platform": platform_memory.display().to_string(),
            "global": global_memory_dir.display().to_string(),
            "project_root": workspace_dir.display().to_string(),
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
        // PowerShell saves the clipboard image; exits 0 only if the file was written
        let script = format!(
            "$img = Get-Clipboard -Format Image; if ($img -ne $null) {{ $img.Save('{}'); exit 0 }} exit 1",
            dest.replace('\\', "\\\\")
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



pub async fn run_app<B: Backend>(
    terminal: &mut Terminal<B>,
    resume_session_id: Option<String>,
) -> Result<Option<String>> {
    let mut app = App::new();

    // Resume a previous session if requested via --resume <id>
    if let Some(ref id) = resume_session_id {
        let sessions_dir = App::local_sessions_dir();
        if let Ok(entries) = codex_core::load_session_index_in_dir(&sessions_dir) {
            if let Some(entry) = entries.into_iter().find(|e| &e.id == id) {
                let _ = app.load_session_from_picker_entry(&entry);
            }
        }
    }

    let start_time = Instant::now();
    let mut last_draw_time = Instant::now();

    loop {
        app.frame_count = app.frame_count.wrapping_add(1);

        // Clear expired exit prompt
        if app.exit_prompt_until.map_or(false, |t| Instant::now() >= t) {
            app.exit_prompt_until = None;
        }

        if !app.startup_complete {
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
                            Ok(_) => AppStatus::Ready,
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
                                    "Crea codex-client.toml, ~/.blazer/client.toml o codex-server.toml"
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
            while let Ok(pair) = app.session_events_rx.try_recv() {
                tagged.push(pair);
            }
            for (session_id, msg) in tagged {
                app.handle_session_agent_message(&session_id, msg);
            }
        }

        // Process approval option clicked via mouse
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

        app.process_next_queued_command().await;

        // During streaming throttle redraws to ~100ms so fast token streams
        // don't cause unnecessary flicker; always draw when idle.
        let should_draw = app
            .active_session()
            .and_then(|s| s.streaming_response.as_ref())
            .is_none()
            || last_draw_time.elapsed() >= Duration::from_millis(100);
        if should_draw {
            terminal.draw(|f| render::ui(f, &mut app))?;
            last_draw_time = Instant::now();
        }

        if app.pending_selection_copy {
            if !app.selection_text.trim().is_empty() {
                let _ = try_copy_to_clipboard(&app.selection_text);
            }
            app.pending_selection_copy = false;
        }

        if event::poll(Duration::from_millis(50))? {
            match event::read()? {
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
                                                codex_common::llm::ImageAttachment::from_path(path),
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
                            let is_running = app
                                .active_session()
                                .map_or(false, |s| s.agent_host_tx.is_some() || s.is_agent_running)
                                || app.status == AppStatus::Generating
                                || app.status == AppStatus::WaitingApproval
                                || app.status == AppStatus::WaitingUserInput;
                            if is_running {
                                if let Some(s) = app.active_session_mut() {
                                    if let Some(tx) = &s.agent_host_tx {
                                        let _ = tx.send(HostMessage::Cancel);
                                    }
                                    s.agent_host_tx = None;
                                    s.pending_approvals.clear();
                                    s.pending_user_question = None;
                                    s.suppress_next_empty_stream_warning = true;
                                    s.streaming_response = None;
                                }
                                app.status = AppStatus::Ready;
                                app.deny_input = None;
                                app.push_system_message("Generación cancelada por el usuario.");
                            } else {
                                // Check if ProviderPicker has api_key_step open (dismiss step only)
                                let was_api_step =
                                    if let Some(AppModal::ProviderPicker(m)) = app.modal.as_mut() {
                                        m.api_key_step.take().is_some()
                                    } else {
                                        false
                                    };
                                if was_api_step {
                                    // Step closed, modal stays open
                                } else if app.modal.is_some() {
                                    app.close_modal();
                                } else if app.mention_popup_selected.is_some() {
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
                                if app.confirm_model_picker().await {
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
                        (KeyCode::Char(c), KeyModifiers::NONE | KeyModifiers::SHIFT) => {
                            if app.startup_complete {
                                if app.update_model_picker_filter(Some(c), false) {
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
                                    let total = freeform_idx
                                        + if question.allow_freeform { 1 } else { 0 };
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
                                // Approval keys: 1/2/3 when pending and input empty
                                if app
                                    .active_session()
                                    .map_or(false, |s| !s.pending_approvals.is_empty())
                                    && app.active_session().map_or(true, |s| s.input.is_empty())
                                {
                                    match c {
                                        '1' => {
                                            app.approval_selected = 0;
                                            app.approve_pending_tool();
                                            continue;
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
                                            continue;
                                        }
                                        '3' => {
                                            app.approval_selected = 2;
                                            app.deny_input = Some(String::new());
                                            app.deny_input_cursor = 0;
                                            continue;
                                        }
                                        _ => {}
                                    }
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
                            if app.update_model_picker_filter(None, true) {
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
                            if app.modal.is_none() {
                                let input = app
                                    .active_session()
                                    .map_or(String::new(), |s| s.input.clone());
                                let cursor = app.active_session().map_or(0, |s| s.input_cursor);
                                let new_cursor = prev_char_boundary(&input, cursor);
                                app.set_input_cursor(new_cursor, false);
                            }
                        }
                        (KeyCode::Tab, modifiers) => {
                            if app.move_model_picker_selection(
                                if modifiers.contains(KeyModifiers::SHIFT) {
                                    -1
                                } else {
                                    1
                                },
                            ) {
                                continue;
                            }
                            if app.move_provider_picker_selection(
                                if modifiers.contains(KeyModifiers::SHIFT) {
                                    -1
                                } else {
                                    1
                                },
                            ) {
                                continue;
                            }
                            if app.move_session_picker_selection(
                                if modifiers.contains(KeyModifiers::SHIFT) {
                                    -1
                                } else {
                                    1
                                },
                            ) {
                                continue;
                            }
                            if app.move_mcp_picker_selection(
                                if modifiers.contains(KeyModifiers::SHIFT) {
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
                            } else if app.move_provider_picker_selection(-1) {
                                continue;
                            } else if app.move_session_picker_selection(-1) {
                                continue;
                            } else if app.move_mcp_picker_selection(-1) {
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
                                app.scroll_up();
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
                            } else if app.move_provider_picker_selection(1) {
                                continue;
                            } else if app.move_session_picker_selection(1) {
                                continue;
                            } else if app.move_mcp_picker_selection(1) {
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
                                app.scroll_down();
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
                                        .push(codex_common::llm::ImageAttachment::from_path(path));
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
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod server_attachment_tests {
    #[test]
    fn image_to_data_url_png() {
        let bytes = b"\x89PNG\r\n\x1a\n\x00\x00\x00";
        let result = super::images_to_data_urls_sync(&[("/tmp/test.png", bytes)]);
        assert_eq!(result.len(), 1);
        assert!(result[0].starts_with("data:image/png;name=test.png;base64,"));
    }
}

#[cfg(test)]
mod memory_manifest_tests {
    #[test]
    fn build_local_memory_manifest_json_has_memory_section() {
        let manifest = super::build_local_memory_manifest(
            std::path::Path::new("/tmp/workspace"),
            std::path::Path::new("/tmp/global_memory"),
        );
        let v: serde_json::Value = serde_json::from_str(&manifest).unwrap();
        assert!(v.get("memory").is_some());
        // Workspace memory must be in the centralised blazer workspaces dir,
        // NOT inside the project directory.
        let ws_path = v["memory"]["workspace"].as_str().unwrap();
        assert!(!ws_path.contains("/tmp/workspace"), "workspace memory must not live inside the project dir");
        assert!(ws_path.ends_with("/memory"), "workspace memory path must end with /memory");
        assert_eq!(
            v["memory"]["global"].as_str().unwrap(),
            "/tmp/global_memory"
        );
    }
}
