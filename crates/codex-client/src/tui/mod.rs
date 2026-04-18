// TUI components - widgets, themes, layouts

pub mod chrome;
pub mod messages;
pub mod theme;
pub mod tools_ui;

use crate::tui::chrome::{render_status_bar, render_top_bar};
use crate::tui::messages::{
    display_width, looks_like_markdown_path, preview_text_block, render_markdown_prefixed,
    truncate_display_text, visual_height_of, wrap_char_ranges, wrap_plain_text,
};
use crate::tui::theme::Theme;
use crate::tui::tools_ui::{render_tool_modal, DiffLine, DiffType, ToolModal};
use anyhow::Result;
use codex_common::llm::{
    create_provider, fetch_openai_compat_models, load_direct_provider_catalog,
    resolve_direct_provider, ChatInput, ChatMessage as LlmChatMessage, ProviderConfig,
    ProviderKind, StreamEvent,
};
use codex_common::ClientSurface;
use codex_common::{
    auth_lookup_namespaces, remove_provider_credential, resolve_provider_api_key,
    store_provider_api_key,
};
use codex_common::{
    build_system_prompt_with_workspace, ChatMessage, ClientMessage, MessageRole,
    PromptExecutionMode, PromptProfile, PromptWorkload, ServerMessage, Session, ToolExecution,
    ToolExecutionResult, ToolMetadata, ToolPermissions, ToolStatus, ToolType,
};
use codex_common::{expand_env_placeholders, load_dotenv_for_path};
use codex_core::{
    build_away_summary, compute_context_window_metrics, estimate_context_window_tokens,
    estimate_conversation_tokens, load_protocol_session as load_local_protocol_session, now_ts,
    parse_compaction_output, AgentBuilder, AgentMessage, CommandPriority, CommandQueue,
    PermissionMode, QueuedCommand, SessionEntry, SessionIndexEntry, SessionStore,
    ToolResult as CoreToolResult, WorkspaceChangeHook, AWAY_SUMMARY_PREFIX, COMPACTION_PROMPT,
    DEFAULT_AUTO_COMPACT_THRESHOLD_PCT,
};
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers, MouseEventKind};
use futures::{SinkExt, StreamExt};
use ratatui::{
    backend::Backend,
    layout::{Alignment, Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Clear, Paragraph, Wrap},
    Terminal,
};
use regex::RegexBuilder;
use std::collections::BTreeMap;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio_tungstenite::{connect_async, tungstenite::Message as WsMessage};
use tokio_util::sync::CancellationToken;

/// ASCII logo rendered during the startup splash
const BLAZER_LOGO: &[&str] = &[
    " ██████╗ ██╗      █████╗ ███████╗███████╗██████╗ ",
    " ██╔══██╗██║     ██╔══██╗╚══███╔╝██╔════╝██╔══██╗",
    " ██████╔╝██║     ███████║  ███╔╝ █████╗  ██████╔╝",
    " ██╔══██╗██║     ██╔══██║ ███╔╝  ██╔══╝  ██╔══██╗",
    " ██████╔╝███████╗██║  ██║███████╗███████╗██║  ██║",
    " ╚═════╝ ╚══════╝╚═╝  ╚═╝╚══════╝╚══════╝╚═╝  ╚═╝",
];

/// Frame count at which the splash animation is considered fully done.
/// SWEEP_END=38 + 12 buffer. At ~50 ms/frame → ~2500 ms total.
const SPLASH_DONE_FRAME: u64 = 50;

/// Characters used for the matrix rain effect
const RAIN_CHARS: &[char] = &[
    '0', '1', '2', '3', '4', '5', '6', '7', '8', '9', 'a', 'b', 'c', 'd', 'e', 'f', 'A', 'B', 'C',
    'D', 'E', 'F', '|', '/', '\\', '-', '+', '*', '#', '@', '!', '?', '%', '$', '░', '▒', '▓', '│',
    '═', '╠', '╣',
];

/// Available slash commands: (name, short, description)
const COMMANDS: &[(&str, &str, &str)] = &[
    ("clear", "c", "Limpiar el chat"),
    ("new", "n", "Crear una sesión nueva"),
    ("sessions", "ls", "Abrir selector de sesiones guardadas"),
    ("compact", "cmp", "Compactar y saltar a una nueva sesión"),
    ("mcp", "mcp", "Ver y gestionar MCP del server"),
    ("mode", "m", "Cambiar modo (chat / ask / edit / auto / plan)"),
    ("model", "lm", "Cambiar modelo LLM en caliente"),
    (
        "provider",
        "p",
        "Abrir selector de providers y configuración",
    ),
    (
        "apiformat",
        "af",
        "Cambiar formato de API (openai / anthropic)",
    ),
    ("server", "srv", "Guardar URL del server para apps remotas"),
    ("thinking", "t", "Toggle bloque de pensamiento"),
    ("help", "h", "Mostrar comandos disponibles"),
];

fn resolve_command_token(token: &str) -> Option<&'static str> {
    let token = token.trim();
    if !token.starts_with('/') {
        return None;
    }

    let command = &token[1..];
    if command.is_empty() {
        return None;
    }

    COMMANDS.iter().find_map(|(name, short, _)| {
        if command == *name || command == *short {
            Some(*name)
        } else {
            None
        }
    })
}

fn slash_menu_query(input: &str) -> Option<&str> {
    let trimmed = input.trim_start();
    if !trimmed.starts_with('/') {
        return None;
    }

    let rest = &trimmed[1..];
    if rest.chars().any(char::is_whitespace) {
        return None;
    }

    Some(rest)
}

const DEFAULT_MAX_CONTEXT_TOKENS: usize = 16_384;
const READ_ONLY_TOOL_PREVIEW_LINES: usize = 32;
const GENERIC_TOOL_PREVIEW_LINES: usize = 8;
const COMPACTION_RESPONSE_MAX_TOKENS: u32 = 1_800;

fn normalize_inline_text(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn truncate_inline(value: &str, max_chars: usize) -> String {
    let normalized = normalize_inline_text(value);
    if display_width(&normalized) <= max_chars {
        return normalized;
    }
    truncate_display_text(&normalized, max_chars)
}

fn provider_kind_label(value: &str) -> &'static str {
    match value.trim().to_lowercase().as_str() {
        "llamacpp" => "llama.cpp",
        "lmstudio" => "LM Studio",
        "ollama" => "Ollama",
        "openai_compat" => "OpenAI-compatible",
        "anthropic_compat" => "Anthropic-compatible",
        "openrouter" => "OpenRouter",
        "openai" => "OpenAI",
        "minimax" => "MiniMax",
        _ => "Provider",
    }
}

fn metadata_fallback_session_title(first_user: &str) -> String {
    let normalized = normalize_inline_text(first_user).to_lowercase();
    for greeting in [
        "hola",
        "hello",
        "hi",
        "buenas",
        "buenos dias",
        "buenas tardes",
        "buenas noches",
    ] {
        if normalized == greeting || normalized.starts_with(&format!("{} ", greeting)) {
            return "Saludo amistoso".to_string();
        }
    }
    if normalized.starts_with("que es ")
        || normalized.starts_with("qué es ")
        || normalized.starts_with("what is ")
    {
        return "Consulta conceptual".to_string();
    }
    truncate_inline(first_user, 48)
}

fn metadata_needs_refresh(
    session_name: &str,
    session_preview: Option<&str>,
    first_user: &str,
) -> bool {
    let normalized_name = normalize_inline_text(session_name).to_lowercase();
    let raw_title = normalize_inline_text(&truncate_inline(first_user, 60)).to_lowercase();
    normalized_name.is_empty()
        || normalized_name == "new conversation"
        || normalized_name == "nueva conversación"
        || normalized_name == "nuevo chat"
        || normalized_name == "blazer session"
        || normalized_name.starts_with("blazer session ")
        || normalized_name == raw_title
        || session_preview.unwrap_or("").trim().is_empty()
}

fn extract_meta_tag(raw: &str, tag: &str) -> Option<String> {
    let open = format!("<{}>", tag);
    let close = format!("</{}>", tag);
    let start = raw.find(&open)?;
    let content_start = start + open.len();
    let end_rel = raw[content_start..].find(&close)?;
    let end = content_start + end_rel;
    let content = normalize_inline_text(&raw[content_start..end]);
    if content.is_empty() {
        None
    } else {
        Some(content)
    }
}

/// Application state
pub struct App {
    // UI state
    input: String,
    input_cursor: usize,
    messages: Vec<ChatMessage>,
    scroll_offset: usize,
    show_thinking: bool,

    // Session
    session: Option<Session>,
    mode: String,

    // Connection state
    status: AppStatus,

    // Theme
    theme: Theme,

    // Pending tool approvals
    pending_approvals: Vec<PendingApproval>,

    // Current streaming response
    streaming_response: Option<StreamingResponse>,

    // Animation state
    frame_count: u64,
    startup_complete: bool,
    startup_frame: usize,

    // Collapsed state for thinking blocks (by message id)
    collapsed_thinking: HashSet<String>,
    collapsed_tools: HashSet<String>,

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

    // Permissions
    permissions: Option<ToolPermissions>,

    // Command menu (open with /, selected index)
    command_menu_selected: Option<usize>,

    // Tools aprobados para toda la sesión (opción "2")
    session_approved: HashSet<String>,

    // @ mentions popup
    mention_popup_selected: Option<usize>,
    file_index: Vec<String>,

    // Agent event channel (Some while agent is running, None otherwise)
    agent_rx: Option<tokio::sync::mpsc::Receiver<AgentMessage>>,

    // Tool IDs that the user explicitly denied (ignore their ToolCompleted)
    denied_tool_ids: HashSet<String>,

    // Tool metadata kept for the active turn so progress/completion events can
    // recover even if the placeholder card arrives out of order.
    active_tool_catalog: BTreeMap<String, ToolStub>,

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

    // Mouse text selection / copy
    selection_anchor: Option<(u16, u16)>,
    selection_focus: Option<(u16, u16)>,
    selection_text: String,
    pending_selection_copy: bool,
    mouse_dragged: bool,
    input_selection_anchor: Option<usize>,
    mode_menu_selected: Option<usize>,
}

/// Modal for displaying tool details with diff view
#[derive(Clone)]
enum AppModal {
    Tool(ToolModal),
    ModelPicker(ModelPickerModal),
    ProviderPicker(ProviderPickerModal),
    SessionPicker(SessionPickerModal),
    McpActionPicker(McpActionPickerModal),
    McpRegistryPicker(McpRegistryPickerModal),
}

#[derive(Clone)]
struct ModelPickerModal {
    title: String,
    subtitle: String,
    all_models: Vec<String>,
    filtered_indices: Vec<usize>,
    filter: String,
    regex_error: Option<String>,
    selected: usize,
    scroll: usize,
}

#[derive(Clone)]
struct SessionPickerModal {
    title: String,
    subtitle: String,
    entries: Vec<SessionIndexEntry>,
    filtered_indices: Vec<usize>,
    filter: String,
    regex_error: Option<String>,
    selected: usize,
    scroll: usize,
}

#[derive(Clone)]
struct McpActionPickerModal {
    title: String,
    subtitle: String,
    items: Vec<McpActionPickerItem>,
    filtered_indices: Vec<usize>,
    filter: String,
    regex_error: Option<String>,
    selected: usize,
    scroll: usize,
}

#[derive(Clone)]
struct McpActionPickerItem {
    label: String,
    detail: String,
    action: McpActionPickerKind,
}

#[derive(Clone)]
enum McpActionPickerKind {
    ShowStatus,
    OpenRegistry,
    Reload,
    ShowConfigFile,
    PrefillCommand(String),
}

#[derive(Clone)]
struct McpRegistryPickerModal {
    title: String,
    subtitle: String,
    entries: Vec<ServerMcpRegistryEntryView>,
    filtered_indices: Vec<usize>,
    filter: String,
    regex_error: Option<String>,
    selected: usize,
    scroll: usize,
}

#[derive(Clone)]
struct ProviderPickerModal {
    title: String,
    subtitle: String,
    entries: Vec<ProviderPickerEntry>,
    filtered_indices: Vec<usize>,
    filter: String,
    regex_error: Option<String>,
    selected: usize,
    scroll: usize,
    /// When Some, the modal is in "enter API key" mode for this provider.
    api_key_step: Option<ApiKeyStep>,
}

#[derive(Clone)]
struct ApiKeyStep {
    provider_id: String,
    source: ProviderPickerSource,
    input: String,
    cursor: usize,
}

#[derive(Clone)]
struct ProviderPickerEntry {
    label: String,
    detail: String,
    provider_id: String,
    current: bool,
    source: ProviderPickerSource,
    /// False when the provider is known to require an API key but none is configured.
    api_key_configured: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ProviderPickerSource {
    Server,
    Direct,
}

/// Info about scrollable area for click handling
#[derive(Clone, Copy)]
#[allow(dead_code)]
struct ScrollArea {
    area: Rect,
    total_lines: usize,
    visible_height: usize,
    max_scroll: usize,
}

#[derive(Clone)]
struct ClickableRegion {
    rect: Rect,
    action: ClickAction,
}

#[derive(Clone)]
enum ClickAction {
    ToggleThinking(String),
    ToggleTool(String),
    OpenToolModal(ToolExecution),
    SelectCommand(usize),
    SelectMode(usize),
    SelectMention(usize),
    SelectApproval(usize),
}

#[derive(Clone, PartialEq)]
#[allow(dead_code)]
pub enum AppStatus {
    Starting,
    Ready,
    Connecting,
    Connected,
    Generating,
    WaitingApproval,
    Error(String),
}

struct PendingApproval {
    id: String,
    tool_name: String,
    args: serde_json::Value,
}

#[derive(serde::Deserialize)]
struct CodexServerToml {
    llm: Option<CodexServerTomlLlm>,
    backend: Option<CodexServerTomlBackend>,
    providers: Option<BTreeMap<String, CodexServerTomlLlm>>,
}

#[derive(serde::Deserialize)]
struct CodexServerTomlLlm {
    provider: Option<String>,
    base_url: Option<String>,
    model_name: Option<String>,
    model: Option<String>,
    models: Option<Vec<String>>,
    context_size: Option<u32>,
    api_key: Option<String>,
    api_key_env: Option<String>,
}

#[derive(serde::Deserialize)]
struct CodexServerTomlBackend {
    active_provider: Option<String>,
    auth_namespace: Option<String>,
}

#[derive(Default, Clone, serde::Serialize, serde::Deserialize)]
struct CodexClientToml {
    connection: Option<CodexClientTomlConnection>,
    workspace: Option<CodexClientTomlWorkspace>,
}

#[derive(Default, Clone, serde::Serialize, serde::Deserialize)]
struct CodexClientTomlConnection {
    mode: Option<String>,
    provider: Option<String>,
    auth_namespace: Option<String>,
    server_url: Option<String>,
    server_provider: Option<String>,
    server_model: Option<String>,
    base_url: Option<String>,
    model: Option<String>,
    model_name: Option<String>,
    api_key: Option<String>,
    api_key_env: Option<String>,
    /// "openai" (default) | "anthropic"
    api_format: Option<String>,
}

#[derive(Default, Clone, serde::Serialize, serde::Deserialize)]
struct CodexClientTomlWorkspace {
    max_context_tokens: Option<usize>,
}

#[derive(Clone)]
struct ResolvedLlmConfig {
    endpoint: String,
    model: String,
    api_key: Option<String>,
}

#[derive(Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ServerBackendProviderView {
    id: String,
    label: String,
    provider: String,
    base_url: String,
    active_model: Option<String>,
    models: Vec<String>,
    context_size: Option<u32>,
    #[serde(default = "default_true")]
    api_key_configured: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ServerBackendStateView {
    active_provider_id: String,
    active_provider_label: String,
    #[serde(default)]
    active_provider_kind: String,
    active_model: Option<String>,
    providers: Vec<ServerBackendProviderView>,
}

#[derive(Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ServerMcpOverviewView {
    enabled: bool,
    config_path: Option<String>,
    servers: Vec<ServerMcpServerView>,
}

#[derive(Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ServerMcpActionView {
    enabled: bool,
    config_path: Option<String>,
    server: ServerMcpServerView,
    message: Option<String>,
}

#[derive(Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ServerMcpConfigPathView {
    config_path: String,
}

#[derive(Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ServerMcpRemoveView {
    ok: bool,
    enabled: bool,
    config_path: String,
    removed: String,
}

#[derive(Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ServerMcpServerView {
    name: String,
    status: String,
    display: String,
    connected: bool,
    tool_count: usize,
    resource_count: usize,
    prompt_count: usize,
    resources: Vec<String>,
    prompts: Vec<String>,
    last_error: Option<String>,
    retry_in_secs: Option<u64>,
}

#[derive(Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ServerMcpResourcesView {
    enabled: bool,
    resources: Vec<ServerMcpResourceView>,
}

#[derive(Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ServerMcpResourceView {
    server: String,
    uri: String,
    name: String,
    description: Option<String>,
    mime_type: Option<String>,
}

#[derive(Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ServerMcpPromptsView {
    enabled: bool,
    prompts: Vec<ServerMcpPromptView>,
}

#[derive(Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ServerMcpRegistryView {
    entries: Vec<ServerMcpRegistryEntryView>,
}

#[derive(Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ServerMcpRegistryEntryView {
    name: String,
    description: String,
    homepage: String,
    install_command: Option<String>,
    categories: Vec<String>,
}

#[derive(Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ServerMcpPromptView {
    server: String,
    name: String,
    description: Option<String>,
    arguments: Vec<ServerMcpPromptArgumentView>,
}

#[derive(Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ServerMcpPromptArgumentView {
    name: String,
    #[allow(dead_code)]
    description: Option<String>,
    required: bool,
}

#[derive(Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct BackendCompletionResponse {
    content: String,
}

struct StreamingResponse {
    thinking: String,
    content: String,
    tool_results: Vec<ToolExecution>,
    #[allow(dead_code)]
    partial_tool: Option<String>,
}

#[derive(Clone)]
struct ToolStub {
    tool_name: String,
    args: serde_json::Value,
}

impl Default for App {
    fn default() -> Self {
        Self {
            input: String::new(),
            input_cursor: 0,
            messages: vec![],
            scroll_offset: 0,
            show_thinking: true,
            session: None,
            mode: "question".into(),
            mode_menu_selected: None,
            status: AppStatus::Starting,
            theme: Theme::default(),
            pending_approvals: vec![],
            streaming_response: None,
            frame_count: 0,
            startup_complete: false,
            startup_frame: 0,
            collapsed_thinking: HashSet::new(),
            collapsed_tools: HashSet::new(),
            clickable_regions: vec![],
            chat_area: None,
            selectable_chat_area: None,
            scroll_area: None,
            modal: None,
            modal_scroll: 0,
            permissions: None,
            command_menu_selected: None,
            session_approved: HashSet::new(),
            mention_popup_selected: None,
            file_index: vec![],
            agent_rx: None,
            denied_tool_ids: HashSet::new(),
            active_tool_catalog: BTreeMap::new(),
            exit_prompt_until: None,
            command_queue: CommandQueue::new(),
            last_response_tokens_used: 0,
            server_backend_state: None,
            approval_selected: 0,
            deny_input: None,
            deny_input_cursor: 0,
            pending_approval_click: None,
            selection_anchor: None,
            selection_focus: None,
            selection_text: String::new(),
            pending_selection_copy: false,
            mouse_dragged: false,
            input_selection_anchor: None,
        }
    }
}

impl App {
    pub fn new() -> Self {
        let mut app = Self::default();
        app.load_permissions();
        app.load_history();
        app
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
        if let Some(session) = self.session.as_mut() {
            session.message_count = self
                .messages
                .iter()
                .filter(|message| {
                    matches!(message.role, MessageRole::User | MessageRole::Assistant)
                })
                .count();
            session.updated_at = chrono::Utc::now();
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

        if let Some(session) = self.session.as_mut() {
            if let Some(title) = title.clone() {
                session.name = title;
            }
            if preview.is_some() {
                session.preview = preview.clone();
            }
            session.updated_at = chrono::Utc::now();
        }

        if let Some(session) = &self.session {
            if let Ok(mut store) = SessionStore::new_for_project(
                &std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from(".")),
                &session.id,
            ) {
                let _ = store.append_metadata(title.as_deref(), preview.as_deref(), None);
            }
        }
    }

    fn maybe_generate_local_session_metadata(&mut self) {
        if Self::resolved_connection_mode() == "server" {
            return;
        }

        let Some(session) = self.session.as_ref() else {
            return;
        };

        let first_user = self
            .messages
            .iter()
            .find(|message| matches!(message.role, MessageRole::User))
            .map(|message| message.content.trim().to_string())
            .filter(|content| !content.is_empty());
        let first_assistant = self
            .messages
            .iter()
            .find(|message| matches!(message.role, MessageRole::Assistant))
            .map(|message| message.content.trim().to_string())
            .filter(|content| !content.is_empty());

        let (Some(first_user), Some(first_assistant)) = (first_user, first_assistant) else {
            return;
        };

        if !metadata_needs_refresh(&session.name, session.preview.as_deref(), &first_user) {
            return;
        }

        let system = "Generate chat session metadata. Return EXACTLY this XML and nothing else: <META><TITLE>2 to 6 words, useful and specific, never just a raw greeting like hola/hello</TITLE><SUMMARY>one-line summary, max 90 characters</SUMMARY></META>".to_string();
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
    fn load_history(&mut self) {
        if let Some(current_path) = Self::project_current_session_path() {
            if let Ok(content) = std::fs::read_to_string(&current_path) {
                if let Ok(session) = serde_json::from_str::<Session>(&content) {
                    self.mode = session.mode.clone();
                    self.session = Some(session.clone());
                    if let Some(history_path) = Self::project_session_history_path(&session.id) {
                        if let Ok(history) = std::fs::read_to_string(history_path) {
                            if let Ok(msgs) = serde_json::from_str::<Vec<ChatMessage>>(&history) {
                                self.messages = msgs;
                                self.inject_away_summary_if_needed();
                                return;
                            }
                        }
                    }
                }
            }
        }

        if let Some(dir) = Self::project_config_dir() {
            if let Ok(content) = std::fs::read_to_string(dir.join("history.json")) {
                if let Ok(msgs) = serde_json::from_str::<Vec<ChatMessage>>(&content) {
                    self.messages = msgs;
                    self.inject_away_summary_if_needed();
                }
            }
        }
    }

    /// Guarda historial actual en el archivo asociado a la sesión activa.
    fn save_history(&mut self) {
        self.sync_session_metadata();

        if let Some(session) = &self.session {
            if let Some(current_path) = Self::project_current_session_path() {
                if let Ok(json) = serde_json::to_string_pretty(session) {
                    let _ = std::fs::write(current_path, json);
                }
            }
            if let Some(history_path) = Self::project_session_history_path(&session.id) {
                let persisted_messages = self
                    .messages
                    .iter()
                    .filter(|message| {
                        !matches!(message.role, MessageRole::System)
                            || !message.content.starts_with(AWAY_SUMMARY_PREFIX)
                    })
                    .cloned()
                    .collect::<Vec<_>>();
                if let Ok(json) = serde_json::to_string_pretty(&persisted_messages) {
                    let _ = std::fs::write(history_path, json);
                }
            }
            return;
        }

        if let Some(dir) = Self::project_config_dir() {
            if let Ok(json) = serde_json::to_string_pretty(&self.messages) {
                let _ = std::fs::write(dir.join("history.json"), json);
            }
        }
    }

    /// Walk CWD → every ancestor looking for `codex-client.toml`.
    /// Falls back to `~/.blazer/client.toml` if not found anywhere above.
    fn find_client_config_path() -> Option<std::path::PathBuf> {
        let cwd = std::env::current_dir().ok()?;
        let mut dir: &std::path::Path = &cwd;
        loop {
            let candidate = dir.join("codex-client.toml");
            if candidate.exists() {
                return Some(candidate);
            }
            match dir.parent() {
                Some(p) => dir = p,
                None => break,
            }
        }
        let global = dirs::home_dir()?.join(".blazer").join("client.toml");
        if global.exists() {
            Some(global)
        } else {
            None
        }
    }

    /// Walk CWD → every ancestor looking for `codex-server.toml`.
    /// Falls back to `~/.blazer/config.toml` if not found anywhere above.
    fn find_server_config_path() -> Option<std::path::PathBuf> {
        let cwd = std::env::current_dir().ok()?;
        let mut dir: &std::path::Path = &cwd;
        loop {
            let candidate = dir.join("codex-server.toml");
            if candidate.exists() {
                return Some(candidate);
            }
            match dir.parent() {
                Some(p) => dir = p,
                None => break,
            }
        }
        // ~/.blazer/config.toml (shared with server)
        let global = dirs::home_dir()?.join(".blazer").join("config.toml");
        if global.exists() {
            Some(global)
        } else {
            None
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
                connection
                    .api_key_env
                    .or_else(|| catalog_entry.and_then(|entry| entry.api_key_env)),
            ),
        })
    }

    /// Try `~/.blazer/tui.toml` (user's TUI-specific config).
    fn llm_from_tui_toml() -> Option<ResolvedLlmConfig> {
        let path = dirs::home_dir()?.join(".blazer").join("tui.toml");
        Self::llm_config_from_toml(&path)
    }

    /// Try `codex-client.toml` found by walking CWD → ancestors → `~/.blazer/client.toml`.
    fn llm_from_client_toml() -> Option<ResolvedLlmConfig> {
        let path = Self::find_client_config_path()?;
        Self::llm_config_from_client_toml(&path)
    }

    /// Try `codex-server.toml` found by walking CWD → ancestors → `~/.blazer/config.toml`.
    fn llm_from_codex_server_toml() -> Option<ResolvedLlmConfig> {
        let path = Self::find_server_config_path()?;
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
                    let model = state.active_model.clone().unwrap_or_else(|| "—".into());
                    format!("{} · {}", Self::server_provider_display_name(state), model)
                } else {
                    "server · sincronizando".into()
                }
            }
            "offline" => "offline".into(),
            _ => Self::llm_from_env()
                .map(|cfg| format!("direct · {}", cfg.model))
                .unwrap_or_else(|_| "direct · sin modelo".into()),
        }
    }

    fn context_usage_text(&self) -> String {
        let system_prompt = self.current_system_prompt_for_metrics();
        let metrics = compute_context_window_metrics(
            &self.session_entries_for_current_context(),
            self.resolved_max_context_tokens(),
            None,
            system_prompt.as_deref(),
            DEFAULT_AUTO_COMPACT_THRESHOLD_PCT,
            Some(self.last_response_tokens_used),
        );
        if let Some(last_response_tokens_used) = metrics.last_response_tokens_used {
            format!(
                "~{}/{} ctx · +{} tok · auto {}%",
                metrics.estimated_context_tokens,
                metrics.max_context_tokens,
                last_response_tokens_used,
                metrics.auto_compact_percent_of_threshold.min(999)
            )
        } else {
            format!(
                "~{}/{} ctx · auto {}%",
                metrics.estimated_context_tokens,
                metrics.max_context_tokens,
                metrics.auto_compact_percent_of_threshold.min(999)
            )
        }
    }

    fn context_meter_text(&self) -> String {
        format!(
            "{} · {}",
            self.active_model_provider_label(),
            self.context_usage_text()
        )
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

        if let Some(path) = Self::find_server_config_path() {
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
        self.messages.push(ChatMessage {
            id: uuid::Uuid::new_v4().to_string(),
            role: MessageRole::System,
            content: content.into(),
            thinking: None,
            tools: vec![],
            timestamp: chrono::Local::now().into(),
        });
    }

    fn inject_away_summary_if_needed(&mut self) {
        let Some(session) = self.session.as_ref() else {
            return;
        };

        self.messages.retain(|message| {
            !matches!(message.role, MessageRole::System)
                || !message.content.starts_with(AWAY_SUMMARY_PREFIX)
        });

        let Some(summary) = build_away_summary(session, &self.messages, chrono::Utc::now()) else {
            return;
        };

        self.push_system_message(summary);
    }
}

/// Returns a human-readable relative time string for an RFC3339 timestamp.
/// E.g. "hace 2h", "hace 3d", "hace 1s", "ahora mismo".
fn humanize_age(rfc3339: &str) -> String {
    use chrono::{DateTime, Utc};
    let Ok(dt) = DateTime::parse_from_rfc3339(rfc3339) else {
        return "?".to_string();
    };
    let secs = Utc::now()
        .signed_duration_since(dt.with_timezone(&Utc))
        .num_seconds();
    if secs < 0 {
        return "ahora mismo".to_string();
    }
    if secs < 60 {
        return format!("hace {}s", secs);
    }
    let mins = secs / 60;
    if mins < 60 {
        return format!("hace {}min", mins);
    }
    let hours = mins / 60;
    if hours < 24 {
        return format!("hace {}h", hours);
    }
    let days = hours / 24;
    if days < 30 {
        return format!("hace {}d", days);
    }
    let months = days / 30;
    if months < 12 {
        return format!("hace {}mes", months);
    }
    format!("hace {}a", months / 12)
}

impl App {
    fn ensure_session(&mut self) -> &Session {
        if self.session.is_none() {
            self.session = Some(Session::new(
                "Blazer Session".into(),
                self.mode.clone(),
                ".".to_string(),
            ));
        }
        self.session.as_ref().expect("session must exist")
    }

    fn reset_runtime_state(&mut self) {
        self.messages.clear();
        self.scroll_offset = 0;
        self.streaming_response = None;
        self.agent_rx = None;
        self.pending_approvals.clear();
        self.command_queue.clear();
        self.last_response_tokens_used = 0;
        self.modal = None;
        self.modal_scroll = 0;
        self.command_menu_selected = None;
        self.mention_popup_selected = None;
        self.denied_tool_ids.clear();
        self.active_tool_catalog.clear();
        self.collapsed_thinking.clear();
        self.collapsed_tools.clear();
        self.session_approved.clear();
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
        if anchor == self.input_cursor {
            return None;
        }
        Some((anchor.min(self.input_cursor), anchor.max(self.input_cursor)))
    }

    fn input_selection_text(&self) -> Option<String> {
        let (start, end) = self.input_selection_range()?;
        self.input.get(start..end).map(str::to_string)
    }

    fn set_input_cursor(&mut self, new_cursor: usize, extend_selection: bool) {
        let new_cursor = new_cursor.min(self.input.len());
        if extend_selection {
            if self.input_selection_anchor.is_none() {
                self.input_selection_anchor = Some(self.input_cursor);
            }
            self.input_cursor = new_cursor;
            if self.input_selection_anchor == Some(self.input_cursor) {
                self.clear_input_selection();
            }
        } else {
            self.input_cursor = new_cursor;
            self.clear_input_selection();
        }
    }

    fn delete_input_selection(&mut self) -> bool {
        let Some((start, end)) = self.input_selection_range() else {
            return false;
        };

        delete_range(&mut self.input, start, end);
        self.input_cursor = start;
        self.clear_input_selection();
        self.refresh_command_menu();

        if self.mention_popup_selected.is_some() {
            let before = &self.input[..self.input_cursor];
            if !before.contains('@') || self.filtered_mentions().is_empty() {
                self.mention_popup_selected = None;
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

    fn start_new_session(&mut self, reason: Option<&str>) {
        let name = format!("Blazer Session {}", chrono::Local::now().format("%H:%M"));
        self.session = Some(Session::new(
            name.clone(),
            self.mode.clone(),
            ".".to_string(),
        ));
        self.reset_runtime_state();
        self.add_welcome_message();
        if let Some(reason) = reason {
            self.push_system_message(reason);
        }
        self.save_history();
    }

    fn refresh_command_menu(&mut self) {
        if slash_menu_query(&self.input).is_none() {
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
        if matches!(
            self.status,
            AppStatus::Generating | AppStatus::WaitingApproval
        ) || matches!(command, "/compact" | "/cmp" | "/mcp")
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
                self.input = message;
                self.input_cursor = self.input.len();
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
            ("question", "💬 Chat"),
        ];
        if let Some(&(new_mode, _)) = modes.get(idx) {
            self.mode = new_mode.to_string();
            let label = if new_mode == "question" {
                "chat"
            } else {
                new_mode
            };
            self.push_system_message(&format!("Modo cambiado a: {}", label));
        }
        self.mode_menu_selected = None;
    }

    fn open_mode_picker(&mut self) {
        let modes = ["ask", "edit", "auto", "plan", "question"];
        let selected = modes.iter().position(|mode| *mode == self.mode).unwrap_or(4);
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

    fn open_provider_picker(&mut self) -> String {
        match Self::resolved_connection_mode().as_str() {
            "server" => {
                let server_url = Self::resolved_server_url();
                match self.refresh_server_backend_state() {
                    Ok(state) => {
                        let active = state.active_provider_id.clone();
                        let entries = state
                            .providers
                            .iter()
                            .map(|provider| ProviderPickerEntry {
                                label: provider_kind_label(&provider.provider).to_string(),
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
                            })
                            .collect::<Vec<_>>();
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
                    .session
                    .as_ref()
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
                    mode: "question".to_string(),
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
        self.mode = session.mode.clone();
        self.session = Some(session);
        self.messages = messages;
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
        self.input = value;
        self.input_cursor = self.input.len();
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
        if let Some(session) = &self.session {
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

        self.messages
            .iter()
            .filter_map(|message| match message.role {
                MessageRole::User => Some(SessionEntry::User {
                    content: message.content.clone(),
                    ts: now_ts(),
                }),
                MessageRole::Assistant => Some(SessionEntry::Assistant {
                    content: message.content.clone(),
                    ts: now_ts(),
                }),
                MessageRole::System => None,
            })
            .collect()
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
        Some(build_system_prompt_with_workspace(
            &Self::current_prompt_profile(connection_mode.as_str()),
            cwd.as_deref(),
        ))
    }

    fn should_auto_compact(&self, next_user_input: &str) -> Option<(usize, usize)> {
        let current_tokens = self.estimated_context_tokens(Some(next_user_input));
        let max_context_tokens = self.resolved_max_context_tokens();
        let threshold = compute_context_window_metrics(
            &self.session_entries_for_current_context(),
            max_context_tokens,
            Some(next_user_input),
            self.current_system_prompt_for_metrics().as_deref(),
            DEFAULT_AUTO_COMPACT_THRESHOLD_PCT,
            None,
        )
        .auto_compact_threshold_tokens;
        let enough_history = self
            .messages
            .iter()
            .filter(|message| matches!(message.role, MessageRole::User | MessageRole::Assistant))
            .count()
            >= 4;

        if enough_history && current_tokens >= threshold {
            Some((current_tokens, threshold))
        } else {
            None
        }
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
                SessionEntry::Assistant { content, ts } => {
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
                    | SessionEntry::SessionMeta { .. } => None,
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
    ) -> std::result::Result<String, String> {
        if matches!(
            self.status,
            AppStatus::Generating | AppStatus::WaitingApproval
        ) {
            return Err("No se puede compactar mientras hay una respuesta en curso.".into());
        }

        let entries = self.session_entries_for_current_context();
        if entries.is_empty() {
            return Err("No hay historial suficiente para compactar.".into());
        }

        let old_session = self.session.clone();
        let old_store = old_session.as_ref().and_then(|session| {
            SessionStore::new_for_project(
                &std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from(".")),
                &session.id,
            )
            .ok()
        });
        let original_jsonl = old_store
            .as_ref()
            .map(|store| store.path().display().to_string())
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
            .map(|session| session.name.clone())
            .unwrap_or_else(|| "sesión anterior".into());
        let new_session_name = format!("Blazer Session {}", chrono::Local::now().format("%H:%M"));
        let new_session = Session::new(new_session_name, self.mode.clone(), ".".to_string());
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

        self.session = Some(new_session.clone());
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

    async fn handle_command_async(&mut self, cmd: &str) {
        match cmd.split_whitespace().next().unwrap_or_default() {
            "/compact" | "/cmp" => match self.compact_current_session(false, None, None).await {
                Ok(_) => {}
                Err(error) => self.push_system_message(error),
            },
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
        tx: tokio::sync::mpsc::Sender<AgentMessage>,
    ) -> std::result::Result<(), String> {
        let ws_url = Self::server_chat_ws_url(&server_url);
        let (mut socket, _) = connect_async(&ws_url)
            .await
            .map_err(|e| format!("No se pudo conectar al server {}: {}", ws_url, e))?;

        let request = ClientMessage::Message {
            content,
            session_id,
            attachments: vec![],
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
        while let Some(frame) = socket.next().await {
            let message = frame.map_err(|e| format!("WS error: {}", e))?;
            let text = match message {
                WsMessage::Text(text) => text,
                WsMessage::Close(_) => break,
                _ => continue,
            };

            let server_msg =
                serde_json::from_str::<ServerMessage>(&text).map_err(|e| e.to_string())?;

            let mapped = match server_msg {
                ServerMessage::Connected { .. }
                | ServerMessage::Pong
                | ServerMessage::SessionCreated { .. }
                | ServerMessage::SessionLoaded { .. }
                | ServerMessage::SessionList { .. }
                | ServerMessage::SessionUpdated { .. }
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
                ServerMessage::Chunk { content } => Some(AgentMessage::ResponseChunk(content)),
                ServerMessage::Thinking { content } => Some(AgentMessage::ThinkingChunk(content)),
                ServerMessage::ToolRequest {
                    id,
                    name,
                    args,
                    requires_approval,
                } => Some(AgentMessage::ToolRequest {
                    tool_id: id,
                    tool_name: name,
                    args,
                    requires_approval,
                }),
                ServerMessage::ToolProgress {
                    id,
                    percent,
                    message,
                } => Some(AgentMessage::ToolProgress {
                    tool_id: id,
                    percent,
                    message,
                }),
                ServerMessage::ToolResult { id, output } => Some(AgentMessage::ToolCompleted {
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
                ServerMessage::Error { message } => {
                    saw_terminal = true;
                    Some(AgentMessage::Error { message })
                }
            };

            if let Some(agent_msg) = mapped {
                let terminal = matches!(
                    agent_msg,
                    AgentMessage::ResponseComplete { .. } | AgentMessage::Error { .. }
                );
                tx.send(agent_msg)
                    .await
                    .map_err(|e| format!("No se pudo actualizar la TUI: {}", e))?;
                if terminal {
                    break;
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
        if let Some(path) = Self::find_client_config_path() {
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
        self.messages.push(ChatMessage {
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
            timestamp: chrono::Local::now().into(),
        });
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
                    // Creation is just right side, full green
                    right_lines = result
                        .output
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
    }

    /// Indices into COMMANDS that match the current input prefix (after `/`)
    fn filtered_commands(&self) -> Vec<usize> {
        let Some(prefix) = slash_menu_query(&self.input) else {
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
        let before = &self.input[..self.input_cursor];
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
            let before = &self.input[..self.input_cursor];
            if let Some(at_pos) = before.rfind('@') {
                let new_input = format!(
                    "{}{}{}",
                    &self.input[..at_pos + 1],
                    file_path,
                    &self.input[self.input_cursor..]
                );
                self.input_cursor = at_pos + 1 + file_path.len();
                self.input = new_input;
            }
        }
        self.mention_popup_selected = None;
    }

    /// Approve the first pending tool.
    /// Phase 1: agent already auto-executed; we just dismiss the panel.
    /// ToolCompleted event from the agent channel will update the tool card.
    async fn approve_pending_tool(&mut self) {
        if self.pending_approvals.is_empty() {
            return;
        }
        self.pending_approvals.remove(0);
        if self.pending_approvals.is_empty() {
            self.status = AppStatus::Generating;
        }
        self.save_history();
    }

    /// Deny the first pending tool: mark as Rejected and suppress its ToolCompleted.
    fn deny_pending_tool(&mut self) {
        if self.pending_approvals.is_empty() {
            return;
        }
        let approval = self.pending_approvals.remove(0);
        self.denied_tool_ids.insert(approval.id.clone());
        if let Some(ref mut stream) = self.streaming_response {
            if let Some(tool) = stream.tool_results.iter_mut().find(|t| t.id == approval.id) {
                tool.status = ToolStatus::Rejected;
            }
        }
        if self.pending_approvals.is_empty() {
            self.status = AppStatus::Generating;
        }
        self.save_history();
    }

    fn handle_click(&mut self, x: u16, y: u16) {
        // If modal is open, any click closes it
        if self.modal.is_some() {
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
                        self.input.clear();
                        self.input_cursor = 0;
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
                    self.scroll_offset = self.scroll_offset.saturating_sub(3);
                    return;
                }
                // Bottom button (▼)
                if relative_y == area.height - 1 {
                    self.scroll_offset = (self.scroll_offset + 3).min(scroll_area.max_scroll);
                    return;
                }
                // Click on track - jump to position
                let track_height = area.height.saturating_sub(2) as usize; // minus buttons
                if track_height > 0 {
                    let click_pos = (relative_y - 1) as usize; // -1 for top button
                    let new_scroll = (click_pos * scroll_area.max_scroll) / track_height;
                    self.scroll_offset = new_scroll.min(scroll_area.max_scroll);
                }
                return;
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
                        if self.collapsed_thinking.contains(id) {
                            self.collapsed_thinking.remove(id);
                        } else {
                            self.collapsed_thinking.insert(id.clone());
                        }
                    }
                    ClickAction::ToggleTool(id) => {
                        if self.collapsed_tools.contains(id) {
                            self.collapsed_tools.remove(id);
                        } else {
                            self.collapsed_tools.insert(id.clone());
                        }
                    }
                    ClickAction::OpenToolModal(tool) => {
                        self.open_tool_modal(tool);
                    }
                    ClickAction::SelectApproval(opt) => {
                        self.pending_approval_click = Some(*opt);
                    }
                    ClickAction::SelectCommand(_)
                    | ClickAction::SelectMention(_)
                    | ClickAction::SelectMode(_) => {
                        // Handled in their respective popup blocks above
                    }
                }
                break;
            }
        }
    }

    async fn handle_submit(&mut self) {
        if self.input.trim().is_empty() {
            return;
        }

        let user_input = self.input.trim().to_string();
        self.input.clear();
        self.input_cursor = 0;

        let first_token = user_input.split_whitespace().next().unwrap_or_default();
        if resolve_command_token(first_token).is_some() {
            self.execute_or_queue_command(user_input);
            return;
        }

        // If the model is busy, queue the message and return
        if matches!(
            self.status,
            AppStatus::Generating | AppStatus::WaitingApproval
        ) {
            self.command_queue.push(
                QueuedCommand::UserMessage(user_input),
                CommandPriority::Normal,
            );
            return;
        }
        let connection_mode = Self::resolved_connection_mode();

        if connection_mode == "offline" {
            self.status = AppStatus::Error("Modo offline activo".to_string());
            return;
        }

        if let Some((current_tokens, threshold)) = self.should_auto_compact(&user_input) {
            match self
                .compact_current_session(true, Some(current_tokens), Some(threshold))
                .await
            {
                Ok(_) => {}
                Err(error) => self.push_system_message(format!(
                    "No se pudo compactar automáticamente: {}",
                    error
                )),
            }
        }

        self.messages
            .push(ChatMessage::new_user(user_input.clone()));

        let session_id = self.ensure_session().id.clone();

        self.status = AppStatus::Generating;
        self.streaming_response = Some(StreamingResponse {
            thinking: String::new(),
            content: String::new(),
            tool_results: vec![],
            partial_tool: None,
        });

        // Create event channel shared by real agent or mock forwarder
        let (tx, rx) = tokio::sync::mpsc::channel::<AgentMessage>(256);
        match connection_mode.as_str() {
            "server" => {
                let input = user_input.clone();
                let session_id = session_id.clone();
                let server_url = Self::resolved_server_url();
                tokio::spawn(async move {
                    if let Err(message) =
                        Self::stream_via_server(server_url, input, Some(session_id), tx.clone())
                            .await
                    {
                        let _ = tx.send(AgentMessage::Error { message }).await;
                    }
                });
            }
            _ => {
                let llm = match Self::llm_from_env() {
                    Ok(cfg) => cfg,
                    Err(err) => {
                        self.status = AppStatus::Error(format!("LLM no configurado: {}", err));
                        self.streaming_response = None;
                        return;
                    }
                };

                let config = ProviderConfig {
                    provider: Self::resolved_provider_kind(),
                    base_url: llm.endpoint,
                    api_key: llm.api_key,
                    model_name: Some(llm.model),
                    ..ProviderConfig::default()
                };
                let provider = create_provider(config);
                let cwd = std::env::current_dir().ok();
                let system_prompt = build_system_prompt_with_workspace(
                    &Self::current_prompt_profile(connection_mode.as_str()),
                    cwd.as_deref(),
                );
                let permission_mode = match self.mode.as_str() {
                    "auto" => PermissionMode::BypassPermissions,
                    "plan" => PermissionMode::Plan,
                    "edit" => PermissionMode::AcceptEdits,
                    "ask" => PermissionMode::Default,
                    _ => PermissionMode::Default,
                };
                let workspace_dir = cwd
                    .as_deref()
                    .and_then(|path| {
                        codex_core::find_project_root(Some(path))
                            .or_else(|| Some(path.to_path_buf()))
                    })
                    .unwrap_or_else(|| std::path::PathBuf::from("."));
                let session_store_dir = codex_core::blazer_sessions_dir_for_project(&workspace_dir);
                let mut builder = AgentBuilder::new()
                    .main_provider(provider)
                    .system_prompt(system_prompt)
                    .session_id(session_id.clone())
                    .session_store_dir(session_store_dir.clone())
                    .workspace_dir(workspace_dir)
                    .with_auto_approve_read_only(self.mode != "ask")
                    .permission_mode(permission_mode)
                    .with_hook(Arc::new(WorkspaceChangeHook::new(
                        session_store_dir,
                        session_id.clone(),
                    )));
                builder = match self.mode.as_str() {
                    "auto" => builder.use_builtin_agent("build"),
                    "plan" => builder.use_builtin_agent("plan"),
                    "edit" => builder.permission_mode(PermissionMode::AcceptEdits),
                    "ask" => builder.permission_mode(PermissionMode::Default),
                    _ => builder,
                };
                match builder.build(tx) {
                    Ok(mut agent) => {
                        let input = user_input.clone();
                        tokio::spawn(async move {
                            let _ = agent.run_autonomous_loop(input).await;
                        });
                    }
                    Err(e) => {
                        self.status = AppStatus::Error(e.to_string());
                        self.streaming_response = None;
                        return;
                    }
                }
            }
        }

        self.agent_rx = Some(rx);
        self.scroll_to_bottom();
    }

    /// Process a single AgentMessage and update TUI state accordingly.
    fn handle_agent_message(&mut self, msg: AgentMessage) {
        match msg {
            AgentMessage::ThinkingChunk(content) => {
                if self.should_roll_stream_after_tool_phase() {
                    self.finalize_streaming_message();
                    self.begin_streaming_segment();
                }
                if let Some(ref mut stream) = self.streaming_response {
                    stream.thinking.push_str(&content);
                }
            }
            AgentMessage::ResponseChunk(content) => {
                if self.should_roll_stream_after_tool_phase() {
                    self.finalize_streaming_message();
                    self.begin_streaming_segment();
                }
                if let Some(ref mut stream) = self.streaming_response {
                    stream.content.push_str(&content);
                }
            }
            AgentMessage::ToolRequest {
                tool_id,
                tool_name,
                args,
                requires_approval,
            } => {
                let needs_approval = if self.session_approved.contains(&tool_name) {
                    false
                } else if self.mode == "ask" {
                    true
                } else if self.mode == "question" {
                    if let Some(perms) = &self.permissions {
                        let tt = ToolType::from_name(&tool_name).unwrap_or(ToolType::Bash);
                        perms.should_approve(&tt, &args)
                    } else {
                        requires_approval
                    }
                } else {
                    requires_approval
                };

                if self.should_roll_stream_before_tool() {
                    self.finalize_streaming_message();
                    self.begin_streaming_segment();
                }

                self.active_tool_catalog.insert(
                    tool_id.clone(),
                    ToolStub {
                        tool_name: tool_name.clone(),
                        args: args.clone(),
                    },
                );

                if let Some(ref mut stream) = self.streaming_response {
                    let tool = Self::ensure_tool_entry(stream, &tool_id, &tool_name, args.clone());
                    tool.status = if needs_approval {
                        ToolStatus::AwaitingApproval
                    } else {
                        ToolStatus::Running {
                            percent: 0,
                            elapsed_ms: 0,
                        }
                    };
                }

                if needs_approval {
                    self.pending_approvals.push(PendingApproval {
                        id: tool_id,
                        tool_name,
                        args,
                    });
                    self.status = AppStatus::WaitingApproval;
                    self.approval_selected = 0;
                    self.deny_input = None;
                    self.deny_input_cursor = 0;
                }
            }
            AgentMessage::ToolProgress {
                tool_id, percent, ..
            } => {
                if let Some(ref mut stream) = self.streaming_response {
                    let fallback = self.active_tool_catalog.get(&tool_id).cloned();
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
            AgentMessage::ToolCompleted { tool_id, result } => {
                if self.denied_tool_ids.contains(&tool_id) {
                    return;
                }
                let status = if result.success {
                    ToolStatus::Success { duration_ms: 0 }
                } else {
                    ToolStatus::Error {
                        message: result.error.clone().unwrap_or_default(),
                    }
                };
                if let Some(ref mut stream) = self.streaming_response {
                    let fallback = self.active_tool_catalog.get(&tool_id).cloned();
                    let tool = Self::ensure_tool_entry_from_stub(stream, &tool_id, fallback);
                    tool.status = status;
                    tool.result = Some(ToolExecutionResult {
                        success: result.success,
                        output: result.output,
                        error: result.error,
                        metadata: ToolMetadata {
                            duration_ms: 0,
                            bytes_read: None,
                            bytes_written: None,
                            files_affected: vec![],
                        },
                    });
                }
                self.active_tool_catalog.remove(&tool_id);
            }
            AgentMessage::ResponseComplete { tokens_used, .. } => {
                self.last_response_tokens_used = tokens_used;
                self.agent_rx = None;
                self.finalize_streaming_message();
                self.status = AppStatus::Ready;
            }
            AgentMessage::Error { message } => {
                self.agent_rx = None;
                self.finalize_streaming_message();
                self.status = AppStatus::Error(message);
            }
            _ => {}
        }
    }

    /// Move the current streaming_response into messages list.
    fn finalize_streaming_message(&mut self) {
        if let Some(mut stream) = self.streaming_response.take() {
            if stream.content.trim().is_empty() && !stream.tool_results.is_empty() {
                stream.content = Self::summarize_tool_activity(&stream.tool_results);
            }
            let has_visible_payload = !stream.content.trim().is_empty()
                || stream.thinking.chars().any(|ch| !ch.is_whitespace())
                || !stream.tool_results.is_empty();

            if !has_visible_payload {
                self.push_system_message(
                    "El modelo no devolvió texto ni herramientas visibles para este mensaje.",
                );
                self.scroll_to_bottom();
                self.save_history();
                return;
            }

            let id = uuid::Uuid::new_v4().to_string();
            self.collapsed_thinking.insert(id.clone());
            for tool in &stream.tool_results {
                if !matches!(tool.status, ToolStatus::AwaitingApproval) {
                    self.collapsed_tools.insert(tool.id.clone());
                }
            }
            self.messages.push(ChatMessage {
                id,
                role: MessageRole::Assistant,
                content: stream.content,
                thinking: if stream.thinking.is_empty() {
                    None
                } else {
                    Some(stream.thinking)
                },
                tools: stream.tool_results,
                timestamp: chrono::Local::now().into(),
            });
        }
        self.active_tool_catalog.clear();
        self.scroll_to_bottom();
        self.save_history();
        self.maybe_generate_local_session_metadata();
        self.save_history();
    }

    fn begin_streaming_segment(&mut self) {
        if self.streaming_response.is_none() {
            self.streaming_response = Some(StreamingResponse {
                thinking: String::new(),
                content: String::new(),
                tool_results: vec![],
                partial_tool: None,
            });
        }
    }

    fn should_roll_stream_before_tool(&self) -> bool {
        self.streaming_response.as_ref().is_some_and(|stream| {
            !stream.thinking.trim().is_empty() || !stream.content.trim().is_empty()
        })
    }

    fn should_roll_stream_after_tool_phase(&self) -> bool {
        self.streaming_response.as_ref().is_some_and(|stream| {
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
                self.start_new_session(Some("Chat limpiado."));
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
                    Some(&"ask")
                    | Some(&"plan")
                    | Some(&"auto")
                    | Some(&"edit")
                    | Some(&"question")
                    | Some(&"chat") => {
                        let icons = [
                            ("question", "💬 chat con autoaprobación según tool_permissions"),
                            ("ask", "✋ pide confirmación UI para cada tool"),
                            ("edit", "✍ lecturas automáticas, escrituras con revisión UI"),
                            ("auto", "⚡ bypass permissions"),
                            ("plan", "📋 solo lectura y planificación"),
                        ];
                        let new_mode = if parts[1] == "chat" {
                            "question"
                        } else {
                            parts[1]
                        };
                        self.mode = new_mode.to_string();
                        let desc = icons
                            .iter()
                            .find(|(n, _)| *n == new_mode)
                            .map(|(_, d)| *d)
                            .unwrap_or("");
                        format!(
                            "Modo activado: {}  —  {}",
                            if new_mode == "question" { "chat" } else { new_mode },
                            desc
                        )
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
                    self.messages.push(ChatMessage {
                        id: uuid::Uuid::new_v4().to_string(),
                        role: MessageRole::System,
                        content: msg,
                        thinking: None,
                        tools: vec![],
                        timestamp: chrono::Local::now().into(),
                    });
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
                self.messages.push(ChatMessage {
                    id: uuid::Uuid::new_v4().to_string(),
                    role: MessageRole::System,
                    content: msg,
                    thinking: None,
                    tools: vec![],
                    timestamp: chrono::Local::now().into(),
                });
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
                self.messages.push(ChatMessage {
                    id: uuid::Uuid::new_v4().to_string(),
                    role: MessageRole::System,
                    content: msg,
                    thinking: None,
                    tools: vec![],
                    timestamp: chrono::Local::now().into(),
                });
            }
            "/thinking" | "/t" => {
                self.show_thinking = !self.show_thinking;
            }
            "/sessions" | "/ls" => {
                let message = self.open_session_picker();
                if !message.trim().is_empty() {
                    self.push_system_message(message);
                }
            }
            "/help" | "/h" | "/?" => {
                self.messages.push(ChatMessage {
                    id: uuid::Uuid::new_v4().to_string(),
                    role: MessageRole::System,
                    content: format!(
                         "Comandos:\n\
                         /clear /c      — Limpiar chat (reinicia la sesión)\n\
                         /new /n        — Crear una sesión nueva\n\
                         /sessions /ls  — Abrir selector de sesiones guardadas\n\
                         /compact /cmp  — Compactar historial y saltar de sesión\n\
                         /mcp ...       — Hub MCP con picker, registry y acciones del server\n\
                         /mode [modo]   — Cambiar modo o abrir el picker (actual: {})\n\
                         /model <id>    — Cambiar modelo LLM en caliente\n\
                         /provider      — Abrir selector de providers\n\
                         /provider ...  — Configurar provider / credenciales\n\
                         /provider models — Listar modelos del provider activo\n\
                         /server <url>  — Guardar URL del codex-server\n\
                         /thinking /t   — Toggle pensamiento\n\
                         /help /h /?    — Este mensaje\n\n\
                         Modos:\n\
                         chat           — Según tool_permissions.json\n\
                         ask            — Pide confirmación UI para cada herramienta\n\
                         edit           — Lecturas automáticas, escrituras con revisión UI\n\
                         auto           — Bypass permissions\n\
                         plan           — Solo lectura y planificación\n\n\
                         Atajos:\n\
                         Ctrl+C         — Salir\n\
                         Esc            — Cerrar modal / menu / cancelar approval\n\
                         ↑↓             — Navegar menu\n\
                         1/2/3          — Aprobar / Aprobar sesión / Denegar tool",
                        if self.mode == "question" {
                            "chat"
                        } else {
                            self.mode.as_str()
                        }
                    ),
                    thinking: None,
                    tools: vec![],
                    timestamp: chrono::Local::now().into(),
                });
            }
            _ => {}
        }
        self.save_history();
    }

    fn scroll_to_bottom(&mut self) {
        self.scroll_offset = usize::MAX;
    }

    fn line_scroll_step(&self) -> usize {
        self.scroll_area
            .map(|area| (area.visible_height / 4).clamp(3, 12))
            .unwrap_or(4)
    }

    fn page_scroll_step(&self) -> usize {
        self.scroll_area
            .map(|area| area.visible_height.saturating_sub(2).clamp(6, 24))
            .unwrap_or(12)
    }

    fn modal_scroll_step(&self) -> usize {
        self.chat_area
            .map(|area| (area.height as usize / 3).clamp(4, 16))
            .unwrap_or(8)
    }

    fn scroll_up_by(&mut self, lines: usize) {
        if matches!(self.modal, Some(AppModal::ModelPicker(_))) {
            self.move_model_picker_selection(-1);
        } else if matches!(self.modal, Some(AppModal::ProviderPicker(_))) {
            self.move_provider_picker_selection(-1);
        } else if matches!(self.modal, Some(AppModal::SessionPicker(_))) {
            self.move_session_picker_selection(-1);
        } else if matches!(
            self.modal,
            Some(AppModal::McpActionPicker(_)) | Some(AppModal::McpRegistryPicker(_))
        ) {
            self.move_mcp_picker_selection(-1);
        } else if self.modal.is_some() {
            self.modal_scroll = self.modal_scroll.saturating_sub(lines.max(1));
        } else {
            self.scroll_offset = self.scroll_offset.saturating_sub(lines.max(1));
        }
    }

    fn scroll_down_by(&mut self, lines: usize) {
        if matches!(self.modal, Some(AppModal::ModelPicker(_))) {
            self.move_model_picker_selection(1);
        } else if matches!(self.modal, Some(AppModal::ProviderPicker(_))) {
            self.move_provider_picker_selection(1);
        } else if matches!(self.modal, Some(AppModal::SessionPicker(_))) {
            self.move_session_picker_selection(1);
        } else if matches!(
            self.modal,
            Some(AppModal::McpActionPicker(_)) | Some(AppModal::McpRegistryPicker(_))
        ) {
            self.move_mcp_picker_selection(1);
        } else if self.modal.is_some() {
            self.modal_scroll = self.modal_scroll.saturating_add(lines.max(1));
        } else {
            self.scroll_offset = self.scroll_offset.saturating_add(lines.max(1));
        }
    }

    fn scroll_up(&mut self) {
        let step = if self.modal.is_some() {
            self.modal_scroll_step()
        } else {
            self.line_scroll_step()
        };
        self.scroll_up_by(step);
    }

    fn scroll_down(&mut self) {
        let step = if self.modal.is_some() {
            self.modal_scroll_step()
        } else {
            self.line_scroll_step()
        };
        self.scroll_down_by(step);
    }
}

/// Previous UTF-8 char boundary (for Left arrow / Backspace on multi-byte input).
fn prev_char_boundary(s: &str, cursor: usize) -> usize {
    if cursor == 0 {
        return 0;
    }
    let mut idx = cursor.saturating_sub(1);
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

/// Next UTF-8 char boundary (for Right arrow on multi-byte input).
fn next_char_boundary(s: &str, cursor: usize) -> usize {
    if cursor >= s.len() {
        return s.len();
    }
    let mut idx = cursor + 1;
    while idx < s.len() && !s.is_char_boundary(idx) {
        idx += 1;
    }
    idx
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn previous_word_boundary(s: &str, cursor: usize) -> usize {
    if cursor == 0 {
        return 0;
    }

    let chars: Vec<(usize, char)> = s.char_indices().collect();
    let mut idx = chars.partition_point(|(byte, _)| *byte < cursor);

    while idx > 0 && chars[idx - 1].1.is_whitespace() {
        idx -= 1;
    }

    if idx > 0 && is_word_char(chars[idx - 1].1) {
        while idx > 0 && is_word_char(chars[idx - 1].1) {
            idx -= 1;
        }
    } else {
        while idx > 0 && !chars[idx - 1].1.is_whitespace() && !is_word_char(chars[idx - 1].1) {
            idx -= 1;
        }
    }

    chars.get(idx).map(|(byte, _)| *byte).unwrap_or(0)
}

fn next_word_boundary(s: &str, cursor: usize) -> usize {
    if cursor >= s.len() {
        return s.len();
    }

    let chars: Vec<(usize, char)> = s.char_indices().collect();
    let mut idx = chars.partition_point(|(byte, _)| *byte < cursor);

    while idx < chars.len() && chars[idx].1.is_whitespace() {
        idx += 1;
    }

    if idx < chars.len() && is_word_char(chars[idx].1) {
        while idx < chars.len() && is_word_char(chars[idx].1) {
            idx += 1;
        }
    } else {
        while idx < chars.len() && !chars[idx].1.is_whitespace() && !is_word_char(chars[idx].1) {
            idx += 1;
        }
    }

    chars.get(idx).map(|(byte, _)| *byte).unwrap_or(s.len())
}

fn delete_range(text: &mut String, start: usize, end: usize) {
    if start >= end || start >= text.len() {
        return;
    }
    text.replace_range(start..end.min(text.len()), "");
}

fn try_copy_to_clipboard(text: &str) -> bool {
    #[cfg(target_os = "windows")]
    {
        use std::io::Write;
// Removed from this history: it came from another project and was rewritten later.
            if let Some((program, args)) = parts.split_first() {
                if let Ok(mut child) = std::process::Command::new(program)
                    .args(args)
                    .stdin(std::process::Stdio::piped())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .spawn()
                {
                    if let Some(stdin) = child.stdin.as_mut() {
                        let _ = stdin.write_all(text.as_bytes());
                    }
                    if child.wait().map(|status| status.success()).unwrap_or(false) {
                        return true;
                    }
                }
            }
        }
    }

    false
}

/// Compact unified diff for inline display in tool cards.
/// Returns (marker, content) where marker is ' ', '+', or '-'.
fn compact_inline_diff() -> Vec<(char, String)> {
    vec![
        (' ', "use std::env;".into()),
        ('+', "use anyhow::Result;".into()),
        (' ', "".into()),
        ('-', "fn main() {".into()),
        ('+', "fn main() -> Result<()> {".into()),
        (' ', "    println!(\"Hello\");".into()),
        ('+', "    Ok(())".into()),
        (' ', "}".into()),
    ]
}

/// Generate mock side-by-side diff
fn generate_mock_side_by_side(_file_path: &str) -> (Vec<DiffLine>, Vec<DiffLine>) {
    let mut left = vec![];
    let mut right = vec![];

    // More realistic mock
    left.push(DiffLine {
        line_number: Some(1),
        content: "use std::env;".into(),
        diff_type: DiffType::Context,
    });
    right.push(DiffLine {
        line_number: Some(1),
        content: "use std::env;".into(),
        diff_type: DiffType::Context,
    });

    left.push(DiffLine {
        line_number: Some(2),
        content: "".into(),
        diff_type: DiffType::Context,
    });
    right.push(DiffLine {
        line_number: Some(2),
        content: "use anyhow::Result;".into(),
        diff_type: DiffType::Added,
    });

    left.push(DiffLine {
        line_number: Some(3),
        content: "fn main() {".into(),
        diff_type: DiffType::Context,
    });
    right.push(DiffLine {
        line_number: Some(3),
        content: "fn main() -> Result<()> {".into(),
        diff_type: DiffType::Added,
    });

    left.push(DiffLine {
        line_number: Some(4),
        content: "    println!(\"Hello\");".into(),
        diff_type: DiffType::Removed,
    });
    right.push(DiffLine {
        line_number: None,
        content: "".into(),
        diff_type: DiffType::Context,
    });

    left.push(DiffLine {
        line_number: None,
        content: "".into(),
        diff_type: DiffType::Context,
    });
    right.push(DiffLine {
        line_number: Some(4),
        content: "    println!(\"Hello World\");".into(),
        diff_type: DiffType::Added,
    });

    left.push(DiffLine {
        line_number: Some(5),
        content: "}".into(),
        diff_type: DiffType::Context,
    });
    right.push(DiffLine {
        line_number: Some(5),
        content: "    Ok(())".into(),
        diff_type: DiffType::Added,
    });

    left.push(DiffLine {
        line_number: None,
        content: "".into(),
        diff_type: DiffType::Context,
    });
    right.push(DiffLine {
        line_number: Some(6),
        content: "}".into(),
        diff_type: DiffType::Added,
    });

    (left, right)
}

pub async fn run_app<B: Backend>(terminal: &mut Terminal<B>) -> Result<()> {
    let mut app = App::new();
    let start_time = Instant::now();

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
                if app.messages.is_empty() {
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

        // Drain non-blocking agent events (keeps TUI responsive during streaming)
        {
            let msgs: Vec<AgentMessage> = {
                let mut collected = Vec::new();
                if let Some(ref mut rx) = app.agent_rx {
                    while let Ok(msg) = rx.try_recv() {
                        collected.push(msg);
                    }
                }
                collected
            };
            for msg in msgs {
                app.handle_agent_message(msg);
            }
        }

        // Process approval option clicked via mouse
        if let Some(opt) = app.pending_approval_click.take() {
            app.approval_selected = opt;
            match opt {
                0 => {
                    app.approve_pending_tool().await;
                }
                1 => {
                    if let Some(a) = app.pending_approvals.first() {
                        app.session_approved.insert(a.tool_name.clone());
                    }
                    app.approve_pending_tool().await;
                }
                _ => {
                    app.deny_input = Some(String::new());
                    app.deny_input_cursor = 0;
                }
            }
        }

        app.process_next_queued_command().await;

        terminal.draw(|f| ui(f, &mut app))?;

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
                                return Ok(()); // second Ctrl+C within window → exit
                            }
                            // First Ctrl+C → open 2-second confirmation window
                            app.exit_prompt_until = Some(Instant::now() + Duration::from_secs(2));
                        }
                        (KeyCode::Char('m'), modifiers)
                            if modifiers.contains(KeyModifiers::CONTROL) && app.modal.is_none() =>
                        {
                            app.open_mode_picker();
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
                            if app.agent_rx.is_some()
                                || app.status == AppStatus::Generating
                                || app.status == AppStatus::WaitingApproval
                            {
                                app.agent_rx = None;
                                app.pending_approvals.clear();
                                app.status = AppStatus::Ready;
                                app.streaming_response = None;
                                app.deny_input = None;
                                app.push_system_message("Generación cancelada por el usuario.");
                            } else if let Some(AppModal::ProviderPicker(modal)) = app.modal.as_mut()
                            {
                                if modal.api_key_step.take().is_some() {
                                    continue;
                                }
                            } else if app.modal.is_some() {
                                app.close_modal();
                            } else if app.mention_popup_selected.is_some() {
                                app.mention_popup_selected = None;
                            } else if app.command_menu_selected.is_some() {
                                app.command_menu_selected = None;
                                app.input.clear();
                                app.input_cursor = 0;
                            } else if app.mode_menu_selected.is_some() {
                                app.mode_menu_selected = None;
                            } else {
                                app.input.clear();
                                app.input_cursor = 0;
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
                                    app.input.clear();
                                    app.input_cursor = 0;
                                    app.command_menu_selected = None;
                                } else if let Some(selected) = app.mode_menu_selected {
                                    app.apply_mode_selection(selected);
                                } else if !app.pending_approvals.is_empty() {
                                    if app.deny_input.is_some() {
                                        // Submit deny with optional reason
                                        let reason = app.deny_input.take().unwrap_or_default();
                                        app.deny_input_cursor = 0;
                                        app.deny_pending_tool();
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
                                        app.agent_rx = None;
                                        app.streaming_response = None;
                                        app.pending_approvals.clear();
                                        app.status = AppStatus::Ready;
                                        app.push_system_message("Generación detenida por rechazo de herramienta. Redirigiendo orden...");
                                    } else {
                                        match app.approval_selected {
                                            0 => {
                                                app.approve_pending_tool().await;
                                            }
                                            1 => {
                                                if let Some(a) = app.pending_approvals.first() {
                                                    app.session_approved
                                                        .insert(a.tool_name.clone());
                                                }
                                                app.approve_pending_tool().await;
                                            }
                                            _ => {
                                                // Open deny-with-reason input box
                                                app.deny_input = Some(String::new());
                                                app.deny_input_cursor = 0;
                                            }
                                        }
                                    }
                                } else {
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
                                // Approval keys: 1/2/3 when pending and input empty
                                if !app.pending_approvals.is_empty() && app.input.is_empty() {
                                    match c {
                                        '1' => {
                                            app.approval_selected = 0;
                                            app.approve_pending_tool().await;
                                            continue;
                                        }
                                        '2' => {
                                            app.approval_selected = 1;
                                            if let Some(a) = app.pending_approvals.first() {
                                                app.session_approved.insert(a.tool_name.clone());
                                            }
                                            app.approve_pending_tool().await;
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
                                app.input.insert(app.input_cursor, c);
                                app.input_cursor += c.len_utf8();
                                app.refresh_command_menu();
                                // Open / update @ mention popup
                                if c == '@' && app.command_menu_selected.is_none() {
                                    app.build_file_index();
                                    let mentions = app.filtered_mentions();
                                    app.mention_popup_selected =
                                        if mentions.is_empty() { None } else { Some(0) };
                                } else if app.mention_popup_selected.is_some() {
                                    let before = &app.input[..app.input_cursor];
                                    if !before.contains('@') {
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
                        (KeyCode::Backspace, modifiers)
                            if modifiers.contains(KeyModifiers::CONTROL) && app.modal.is_none() =>
                        {
                            if app.deny_input.is_some() {
                                if let Some(ref mut di) = app.deny_input {
                                    let start = previous_word_boundary(di, app.deny_input_cursor);
                                    delete_range(di, start, app.deny_input_cursor);
                                    app.deny_input_cursor = start;
                                }
                                continue;
                            }
                            if app.delete_input_selection() {
                                continue;
                            }
                            if app.input_cursor > 0 {
                                let start = previous_word_boundary(&app.input, app.input_cursor);
                                delete_range(&mut app.input, start, app.input_cursor);
                                app.input_cursor = start;
                                app.refresh_command_menu();
                            }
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
                            if app.modal.is_none() && app.delete_input_selection() {
                                continue;
                            }
                            if app.modal.is_none() && app.input_cursor > 0 {
                                let new_cur = prev_char_boundary(&app.input, app.input_cursor);
                                app.input.remove(new_cur);
                                app.input_cursor = new_cur;
                                app.refresh_command_menu();
                                // Update mention popup on backspace
                                if app.mention_popup_selected.is_some() {
                                    let before = &app.input[..app.input_cursor];
                                    if !before.contains('@') || app.filtered_mentions().is_empty() {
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
                            if app.input_cursor < app.input.len() {
                                let end = next_word_boundary(&app.input, app.input_cursor);
                                delete_range(&mut app.input, app.input_cursor, end);
                                app.refresh_command_menu();
                            }
                        }
                        (KeyCode::Char('w'), modifiers)
                            if modifiers.contains(KeyModifiers::CONTROL) && app.modal.is_none() =>
                        {
                            if app.delete_input_selection() {
                                continue;
                            }
                            if app.input_cursor > 0 {
                                let start = previous_word_boundary(&app.input, app.input_cursor);
                                delete_range(&mut app.input, start, app.input_cursor);
                                app.input_cursor = start;
                                app.refresh_command_menu();
                            }
                        }
                        (KeyCode::Left, modifiers)
                            if app.modal.is_none()
                                && app.deny_input.is_none()
                                && modifiers.contains(KeyModifiers::CONTROL) =>
                        {
                            let new_cursor = previous_word_boundary(&app.input, app.input_cursor);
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
                            let new_cursor = prev_char_boundary(&app.input, app.input_cursor);
                            app.set_input_cursor(new_cursor, true);
                        }
                        (KeyCode::Left, KeyModifiers::NONE) => {
                            if app.modal.is_none() {
                                let new_cursor = prev_char_boundary(&app.input, app.input_cursor);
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
                                    app.input = format!("/{} ", cmd_name);
                                    app.input_cursor = app.input.len();
                                    app.command_menu_selected = None;
                                }
                            }
                        }
                        (KeyCode::Right, modifiers)
                            if app.modal.is_none()
                                && app.deny_input.is_none()
                                && modifiers.contains(KeyModifiers::CONTROL) =>
                        {
                            let new_cursor = next_word_boundary(&app.input, app.input_cursor);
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
                            let new_cursor = next_char_boundary(&app.input, app.input_cursor);
                            app.set_input_cursor(new_cursor, true);
                        }
                        (KeyCode::Right, KeyModifiers::NONE) => {
                            if app.modal.is_none() {
                                // If command menu open and cursor is already at end → autocomplete (like Tab)
                                if app.command_menu_selected.is_some()
                                    && app.input_cursor == app.input.len()
                                {
                                    let filtered = app.filtered_commands();
                                    let sel = app.command_menu_selected.unwrap_or(0);
                                    if let Some(&cmd_idx) = filtered.get(sel) {
                                        let cmd_name = COMMANDS[cmd_idx].0;
                                        app.input = format!("/{} ", cmd_name);
                                        app.input_cursor = app.input.len();
                                        app.command_menu_selected = None;
                                    }
                                } else {
                                    let new_cursor =
                                        next_char_boundary(&app.input, app.input_cursor);
                                    app.set_input_cursor(new_cursor, false);
                                }
                            }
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
                            } else if !app.pending_approvals.is_empty() && app.deny_input.is_none()
                            {
                                // Navigate approval options
                                app.approval_selected = if app.approval_selected == 0 {
                                    2
                                } else {
                                    app.approval_selected - 1
                                };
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
                            } else if !app.pending_approvals.is_empty() && app.deny_input.is_none()
                            {
                                // Navigate approval options
                                app.approval_selected = (app.approval_selected + 1) % 3;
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
                        _ => {}
                    }
                }
                Event::Mouse(mouse) => match mouse.kind {
                    MouseEventKind::ScrollUp => app.scroll_up(),
                    MouseEventKind::ScrollDown => app.scroll_down(),
                    MouseEventKind::Down(crossterm::event::MouseButton::Left) => {
                        if app.modal.is_some() {
                            app.close_modal();
                        } else {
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
                        } else if app.modal.is_none() {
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

fn ui(f: &mut ratatui::Frame, app: &mut App) {
    let theme = app.theme.clone();

    if !app.startup_complete {
        render_startup(f, app, &theme);
        return;
    }

    let input_height = if app.command_queue.is_empty() { 4 } else { 5 };

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(2),
            Constraint::Min(0),
            Constraint::Length(input_height),
            Constraint::Length(1),
        ])
        .split(f.size());

    render_top_bar(f, chunks[0], app, &theme);
    render_chat_area(f, chunks[1], app, &theme);
    render_input_area(f, chunks[2], app, &theme);
    render_status_bar(f, chunks[3], app, &theme);

    if app.modal.is_none() {
        apply_selection_highlight(f, app, &theme);
    }

    // Popups (above input, below modal)
    render_command_menu(f, chunks[2], app, &theme);
    render_mention_popup(f, chunks[2], app, &theme);
    render_mode_popup(f, chunks[2], app, &theme);

    // Render modal on top if open
    if let Some(AppModal::Tool(tool_modal)) = app.modal.as_ref() {
        render_tool_modal(f, app, tool_modal, &theme);
    } else if matches!(app.modal.as_ref(), Some(AppModal::ModelPicker(_))) {
        render_model_picker_modal(f, app, &theme);
    } else if matches!(app.modal.as_ref(), Some(AppModal::ProviderPicker(_))) {
        render_provider_picker_modal(f, app, &theme);
    } else if matches!(app.modal.as_ref(), Some(AppModal::SessionPicker(_))) {
        render_session_picker_modal(f, app, &theme);
    } else if matches!(app.modal.as_ref(), Some(AppModal::McpActionPicker(_))) {
        render_mcp_action_picker_modal(f, app, &theme);
    } else if matches!(app.modal.as_ref(), Some(AppModal::McpRegistryPicker(_))) {
        render_mcp_registry_picker_modal(f, app, &theme);
    }
}

// ── Splash / matrix rain helpers ────────────────────────────────────────────

/// Splitmix64 finaliser — maps (x, y, frame) → a well-distributed u64.
fn splash_hash(x: u16, y: u16, frame: u64) -> u64 {
    let mut v = (x as u64).wrapping_mul(6364136223846793005)
        ^ (y as u64).wrapping_mul(1442695040888963407)
        ^ frame.wrapping_mul(2654435761);
    v ^= v >> 30;
    v = v.wrapping_mul(0xbf58476d1ce4e5b9);
    v ^= v >> 27;
    v = v.wrapping_mul(0x94d049bb133111eb);
    v ^= v >> 31;
    v
}

fn splash_rain_char(x: u16, y: u16, frame: u64) -> char {
    RAIN_CHARS[(splash_hash(x, y, frame) as usize) % RAIN_CHARS.len()]
}

/// Returns brightness 0-255 for a matrix-rain stream.
/// 255 = stream head (white), fades down the trail, 0 = dark cell.
fn splash_rain_brightness(x: u16, y: u16, frame: u64, height: u16) -> u8 {
    let col_seed = splash_hash(x, 0xffff, 0);
    let speed = ((col_seed % 3) + 2) as u64; // 2-4
    let phase = (col_seed >> 8) % (height as u64 + 20);
    let cycle = height as u64 + 14;
    let head = (frame * speed / 4 + phase) % cycle;
    let y64 = y as u64;

    if head >= height as u64 {
        return 0;
    }
    if y64 == head {
        255
    } else if y64 < head {
        let dist = head - y64;
        if dist <= 8 {
            ((8 - dist) * 28 + 20).min(255) as u8
        } else {
            0
        }
    } else {
        0
    }
}

fn splash_rain_color(b: u8, bg: Color) -> Color {
    if b >= 220 {
        Color::White
    } else if b >= 140 {
        Color::Rgb(b / 5, b, b / 4)
    } else if b > 0 {
        Color::Rgb(0, b.max(35), 20)
    } else {
        bg
    }
}

fn render_startup(f: &mut ratatui::Frame, app: &App, theme: &Theme) {
    let area = f.size();
    let frame = app.frame_count;
    let bg = theme.bg_darker;

    // Build logo char grid
    let logo_chars: Vec<Vec<char>> = BLAZER_LOGO.iter().map(|l| l.chars().collect()).collect();
    let logo_width = logo_chars.iter().map(|l| l.len()).max().unwrap_or(0);
    let logo_height = logo_chars.len();

    // Center the logo (slightly above center to leave room for subtitle)
    let logo_x0 = (area.width as usize).saturating_sub(logo_width) / 2;
    let logo_y0 = (area.height as usize).saturating_sub(logo_height + 5) / 2;

    // Crystallisation sweep: left-to-right column unlock
    //   frame 0-13  → pure rain (~650 ms at 50 ms/frame)
    //   frame 14-38 → sweep, each column locks in sequentially
    //   frame 38+   → fully formed
    const SWEEP_START: u64 = 14;
    const SWEEP_END: u64 = 38;

    // Build every row as a Line of styled Spans, then render one Paragraph
    let mut all_lines: Vec<Line> = Vec::with_capacity(area.height as usize);

    for row in 0..area.height as usize {
        let in_logo_y = row >= logo_y0 && row < logo_y0 + logo_height;
        let logo_row = row.wrapping_sub(logo_y0);

        let mut spans: Vec<Span> = Vec::with_capacity(area.width as usize);

        for col in 0..area.width as usize {
            let in_logo = in_logo_y && col >= logo_x0 && col < logo_x0 + logo_width;

            let (ch, fg) = if in_logo {
                let lc = col - logo_x0;
                let logo_char = logo_chars[logo_row].get(lc).copied().unwrap_or(' ');
                let lock_frame = SWEEP_START
                    + (lc as u64 * (SWEEP_END - SWEEP_START)) / logo_width.max(1) as u64;

                if frame >= lock_frame {
                    // Locked in — brief white flash, then primary colour
                    let age = frame - lock_frame;
                    let color = if age < 3 {
                        Color::White
                    } else if logo_char == ' ' {
                        bg
                    } else {
                        theme.primary
                    };
                    (logo_char, color)
                } else {
                    // Still raining inside the logo area
                    let rc = splash_rain_char(col as u16, row as u16, frame);
                    let b = splash_rain_brightness(col as u16, row as u16, frame, area.height);
                    (rc, splash_rain_color(b, bg))
                }
            } else {
                // Background rain
                let b = splash_rain_brightness(col as u16, row as u16, frame, area.height);
                if b > 0 {
                    (
                        splash_rain_char(col as u16, row as u16, frame),
                        splash_rain_color(b, bg),
                    )
                } else {
                    (' ', bg)
                }
            };

            spans.push(Span::styled(ch.to_string(), Style::default().fg(fg).bg(bg)));
        }

        all_lines.push(Line::from(spans));
    }

    f.render_widget(Paragraph::new(all_lines), area);

    // After sweep: show tagline + spinner below the logo
    if frame >= SWEEP_END {
        let tagline_y = (logo_y0 + logo_height + 1) as u16;
        let spinner_y = tagline_y + 1;

        if tagline_y < area.height {
            f.render_widget(
                Paragraph::new("local AI coding agent")
                    .style(Style::default().fg(theme.accent))
                    .alignment(Alignment::Center),
                Rect::new(0, tagline_y, area.width, 1),
            );
        }

        if spinner_y < area.height {
            let spin =
                ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"][(frame / 3) as usize % 10];
            f.render_widget(
                Paragraph::new(format!("{} Iniciando...", spin))
                    .style(Style::default().fg(theme.fg_dim))
                    .alignment(Alignment::Center),
                Rect::new(0, spinner_y, area.width, 1),
            );
        }
    }
}

fn push_wrapped_prefixed_lines(
    lines: &mut Vec<Line>,
    current_y: &mut u16,
    prefix: &str,
    prefix_style: Style,
    text: &str,
    text_style: Style,
    width: usize,
) {
    let prefix_width = display_width(prefix);
    let available = width.saturating_sub(prefix_width).max(1);
    let wrapped = wrap_plain_text(text, available);

    for chunk in wrapped {
        lines.push(Line::from(vec![
            Span::styled(prefix.to_string(), prefix_style),
            Span::styled(chunk, text_style),
        ]));
        *current_y += 1;
    }
}

fn apply_selection_highlight(frame: &mut ratatui::Frame, app: &mut App, theme: &Theme) {
    let (anchor, focus) = match (app.selection_anchor, app.selection_focus) {
        (Some(anchor), Some(focus)) => (anchor, focus),
        _ => {
            app.selection_text.clear();
            return;
        }
    };

    if anchor == focus {
        app.selection_text.clear();
        return;
    }

    let selectable = match app.selectable_chat_area {
        Some(area) if area.width > 0 && area.height > 0 => area,
        _ => {
            app.selection_text.clear();
            return;
        }
    };

    let max_row = selectable
        .y
        .saturating_add(selectable.height)
        .saturating_sub(1);
    let max_col = selectable
        .x
        .saturating_add(selectable.width)
        .saturating_sub(1);

    let anchor = (
        anchor.0.clamp(selectable.x, max_col),
        anchor.1.clamp(selectable.y, max_row),
    );
    let focus = (
        focus.0.clamp(selectable.x, max_col),
        focus.1.clamp(selectable.y, max_row),
    );

    let (start, end) = if (anchor.1, anchor.0) <= (focus.1, focus.0) {
        (anchor, focus)
    } else {
        (focus, anchor)
    };

    let mut text = String::new();
    let buffer = frame.buffer_mut();
    for row in start.1..=end.1 {
        let col_from = if row == start.1 {
            start.0
        } else {
            selectable.x
        };
        let col_to = if row == end.1 { end.0 } else { max_col };

        for col in col_from..=col_to {
            let cell = buffer.get_mut(col, row);
            let sym = cell.symbol().to_string();
            text.push_str(if sym.is_empty() || sym == "\0" {
                " "
            } else {
                &sym
            });
            cell.set_style(
                Style::default()
                    .fg(theme.bg)
                    .bg(theme.primary)
                    .add_modifier(Modifier::BOLD),
            );
        }

        if row < end.1 {
            while text.ends_with(' ') {
                text.pop();
            }
            text.push('\n');
        }
    }

    while text.chars().last().is_some_and(char::is_whitespace) {
        text.pop();
    }
    app.selection_text = text;
}

fn format_tool_args_summary(args: &serde_json::Value) -> String {
    if let Some(cmd) = args.get("command").and_then(|v| v.as_str()) {
        cmd.to_string()
    } else if let Some(query) = args.get("query").and_then(|v| v.as_str()) {
        let path = args.get("path").and_then(|v| v.as_str()).unwrap_or("");
        if path.is_empty() {
            query.to_string()
        } else {
            format!("\"{}\" in {}", query, path)
        }
    } else if let Some(path) = args.get("path").and_then(|v| v.as_str()) {
        path.to_string()
    } else if let Some(url) = args.get("url").and_then(|v| v.as_str()) {
        url.to_string()
    } else {
        String::new()
    }
}

fn render_chat_area(f: &mut ratatui::Frame, area: Rect, app: &mut App, theme: &Theme) {
    app.chat_area = Some(area);
    app.selectable_chat_area = None;
    app.clickable_regions.clear();

    let inner = Block::default()
        .borders(Borders::LEFT | Borders::RIGHT)
        .border_style(Style::default().fg(theme.bg_alt))
        .inner(area);

    f.render_widget(
        Block::default()
            .borders(Borders::LEFT | Borders::RIGHT)
            .border_style(Style::default().fg(theme.bg_alt)),
        area,
    );

    let mut lines: Vec<Line> = Vec::new();
    let mut current_y: u16 = 0;
    app.selectable_chat_area = Some(inner);

    for msg in &app.messages {
        // Separator between messages
        if !lines.is_empty() {
            lines.push(Line::from(Span::styled(
                "─".repeat(inner.width as usize),
                Style::default().fg(theme.bg_alt),
            )));
            current_y += 1;
        }

        let is_user = matches!(msg.role, MessageRole::User);
        let is_assistant = matches!(msg.role, MessageRole::Assistant);

        let timestamp = chrono::DateTime::<chrono::Local>::from(msg.timestamp)
            .format("%H:%M")
            .to_string();

        // Header line — different layout per role
        let header = match msg.role {
            MessageRole::User => Line::from(vec![
                Span::styled("▶ ", Style::default().fg(theme.primary)),
                Span::styled(
                    "You",
                    Style::default()
                        .fg(theme.primary)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!("  {}", timestamp),
                    Style::default().fg(theme.fg_dim),
                ),
            ]),
            MessageRole::Assistant => Line::from(vec![
                Span::styled("◆ ", Style::default().fg(theme.accent)),
                Span::styled(
                    "Blazer",
                    Style::default()
                        .fg(theme.accent)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!("  {}", timestamp),
                    Style::default().fg(theme.fg_dim),
                ),
            ]),
            MessageRole::System => Line::from(vec![Span::styled(
                format!("· System  {}", timestamp),
                Style::default().fg(theme.fg_dim),
            )]),
        };
        lines.push(header);
        current_y += 1;

        // Thinking (collapsible) - only add clickable region if visible on screen
        if app.show_thinking {
            if let Some(thinking) = &msg.thinking {
                let is_collapsed = app.collapsed_thinking.contains(&msg.id);
                let header_text = if is_collapsed {
                    "▶ Thinking..."
                } else {
                    "▼ Thinking..."
                };

                let screen_y = current_y as i32 - app.scroll_offset as i32;
                if screen_y >= 0 && (screen_y as u16) < inner.height {
                    app.clickable_regions.push(ClickableRegion {
                        rect: Rect::new(inner.x, inner.y + screen_y as u16, inner.width, 1),
                        action: ClickAction::ToggleThinking(msg.id.clone()),
                    });
                }

                let thinking_header = Line::from(vec![
                    Span::styled("▌ ", Style::default().fg(theme.accent)),
                    Span::styled(
                        header_text,
                        Style::default()
                            .fg(theme.thinking_text)
                            .add_modifier(Modifier::ITALIC),
                    ),
                ]);
                current_y += visual_height_of(&thinking_header, inner.width as usize);
                lines.push(thinking_header);

                if !is_collapsed {
                    for raw in thinking.lines() {
                        if raw.is_empty() {
                            let blank =
                                Line::from(Span::styled("▌ ", Style::default().fg(theme.accent)));
                            current_y += visual_height_of(&blank, inner.width as usize);
                            lines.push(blank);
                        } else {
                            push_wrapped_prefixed_lines(
                                &mut lines,
                                &mut current_y,
                                "▌ ",
                                Style::default().fg(theme.accent),
                                raw,
                                Style::default()
                                    .fg(theme.thinking_text)
                                    .add_modifier(Modifier::ITALIC),
                                inner.width as usize,
                            );
                        }
                    }
                }
            }
        }

        // Tools
        for tool in &msg.tools {
            let is_collapsed = app.collapsed_tools.contains(&tool.id);
            let actual_path = tool.args.get("path").and_then(|v| v.as_str()).unwrap_or("");
            let path_or_summary = format_tool_args_summary(&tool.args);
            let is_read_only = tool.tool_name == "read_file";
            let tool_icon_str = ToolType::from_name(&tool.tool_name)
                .map(|tt| tt.icon().to_string())
                .unwrap_or_else(|| "⚙".to_string());

            let (status_icon, status_color) = match &tool.status {
                ToolStatus::Success { .. } => ("✓", theme.success),
                ToolStatus::Error { .. } => ("✗", theme.error),
                ToolStatus::Running { .. } => ("◐", theme.warning),
                ToolStatus::AwaitingApproval => ("?", theme.warning),
                ToolStatus::Rejected => ("✕", theme.error),
                ToolStatus::Pending => ("○", theme.fg_dim),
            };

            // Build tool header based on type
            let mut header_spans: Vec<Span> = vec![
                Span::styled(
                    format!("{} ", tool_icon_str),
                    Style::default().fg(status_color),
                ),
                Span::styled(
                    tool.tool_name.clone(),
                    Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
                ),
                Span::raw(" "),
                Span::styled(path_or_summary, Style::default().fg(theme.fg_dim)),
                Span::raw("  "),
                Span::styled(status_icon, Style::default().fg(status_color)),
            ];

            if is_read_only {
                // ReadFile: no toggle, no diff - just shows inline content always
            } else {
                // Other tools: toggle arrow + [diff] button
                let arrow = if is_collapsed { "▶" } else { "▼" };
                header_spans.insert(
                    0,
                    Span::styled(format!("{} ", arrow), Style::default().fg(status_color)),
                );
                header_spans.push(Span::styled("  [diff]", Style::default().fg(theme.accent)));
            }

            // Calculate exact char offset where "[diff]" starts (all spans except the last "  [diff]")
            let diff_x_offset: u16 = if !is_read_only {
                header_spans[..header_spans.len() - 1]
                    .iter()
                    .map(|s| display_width(s.content.as_ref()) as u16)
                    .sum::<u16>()
                    + 2 // the "  " before "[diff]"
            } else {
                0
            };

            let tool_line = Line::from(header_spans);

            // Clickable regions at actual character positions (not hardcoded to right edge)
            let screen_y = current_y as i32 - app.scroll_offset as i32;
            if screen_y >= 0 && (screen_y as u16) < inner.height {
                if is_read_only {
                    app.clickable_regions.push(ClickableRegion {
                        rect: Rect::new(inner.x, inner.y + screen_y as u16, inner.width, 1),
                        action: ClickAction::OpenToolModal(tool.clone()),
                    });
                } else {
                    // Toggle region: everything before "  [diff]"
                    let toggle_width = diff_x_offset.saturating_sub(2);
                    app.clickable_regions.push(ClickableRegion {
                        rect: Rect::new(
                            inner.x,
                            inner.y + screen_y as u16,
                            toggle_width.max(10),
                            1,
                        ),
                        action: ClickAction::ToggleTool(tool.id.clone()),
                    });
                    // Diff modal region: "[diff]" text at its actual column
                    app.clickable_regions.push(ClickableRegion {
                        rect: Rect::new(inner.x + diff_x_offset, inner.y + screen_y as u16, 6, 1),
                        action: ClickAction::OpenToolModal(tool.clone()),
                    });
                }
            }

            current_y += visual_height_of(&tool_line, inner.width as usize);
            lines.push(tool_line);

            // Inline content
            if is_read_only {
                if let Some(result) = &tool.result {
                    let preview = preview_text_block(&result.output, READ_ONLY_TOOL_PREVIEW_LINES);
                    if looks_like_markdown_path(actual_path) {
                        for rendered_line in render_markdown_prefixed(
                            &preview.visible_text,
                            inner.width as usize,
                            "  │ ",
                            Style::default().fg(theme.bg_alt),
                            Style::default().fg(theme.fg_dim),
                            theme,
                        ) {
                            current_y += visual_height_of(&rendered_line, inner.width as usize);
                            lines.push(rendered_line);
                        }
                    } else {
                        for line in preview.visible_text.lines() {
                            push_wrapped_prefixed_lines(
                                &mut lines,
                                &mut current_y,
                                "  │ ",
                                Style::default().fg(theme.bg_alt),
                                line,
                                Style::default().fg(theme.fg_dim),
                                inner.width as usize,
                            );
                        }
                    }

                    if preview.hidden_lines() > 0 {
                        let hint_line = Line::from(vec![
                            Span::styled("  │ ", Style::default().fg(theme.bg_alt)),
                            Span::styled(
                                format!(
                                    "vista previa: {} de {} líneas · click en la herramienta para abrir completo",
                                    preview.shown_lines, preview.total_lines
                                ),
                                Style::default()
                                    .fg(theme.fg_dim)
                                    .add_modifier(Modifier::ITALIC),
                            ),
                        ]);
                        current_y += visual_height_of(&hint_line, inner.width as usize);
                        lines.push(hint_line);
                    }
                }
            } else if !is_collapsed {
                if tool.tool_name == "edit_file" {
                    // EditFile: compact inline diff
                    if tool.result.is_some() {
                        // Show compact unified diff (affected lines + context)
                        let diff_data = compact_inline_diff();
                        for (marker, content) in diff_data.iter().take(8) {
                            let (color, prefix) = match *marker {
                                '+' => (theme.diff_added, "+ "),
                                '-' => (theme.diff_removed, "- "),
                                _ => (theme.fg_dim, "  "),
                            };
                            let dl = Line::from(vec![
                                Span::styled("  │", Style::default().fg(theme.bg_alt)),
                                Span::styled(prefix, Style::default().fg(color)),
                                Span::styled(content.clone(), Style::default().fg(color)),
                            ]);
                            current_y += visual_height_of(&dl, inner.width as usize);
                            lines.push(dl);
                        }
                        let hint_line = Line::from(vec![
                            Span::styled("  │ ", Style::default().fg(theme.bg_alt)),
                            Span::styled(
                                "click [diff] para ver completo →",
                                Style::default()
                                    .fg(theme.fg_dim)
                                    .add_modifier(Modifier::ITALIC),
                            ),
                        ]);
                        current_y += visual_height_of(&hint_line, inner.width as usize);
                        lines.push(hint_line);
                    } else if matches!(tool.status, ToolStatus::AwaitingApproval) {
                        // Show summary of proposed edits from args
                        if let Some(edits) = tool.args.get("edits").and_then(|v| v.as_array()) {
                            let summary_line = Line::from(vec![
                                Span::styled("  │ ", Style::default().fg(theme.bg_alt)),
                                Span::styled(
                                    format!("{} cambio(s) propuestos ↓", edits.len()),
                                    Style::default().fg(theme.warning),
                                ),
                            ]);
                            current_y += visual_height_of(&summary_line, inner.width as usize);
                            lines.push(summary_line);
                            for edit in edits.iter().take(3) {
                                let start =
                                    edit.get("start_line").and_then(|v| v.as_i64()).unwrap_or(0);
                                if let Some(new_content) =
                                    edit.get("new_content").and_then(|v| v.as_str())
                                {
                                    for new_line in new_content.lines().take(2) {
                                        let el = Line::from(vec![
                                            Span::styled("  │ ", Style::default().fg(theme.bg_alt)),
                                            Span::styled(
                                                format!("L{} + ", start),
                                                Style::default().fg(theme.diff_added),
                                            ),
                                            Span::styled(
                                                new_line,
                                                Style::default().fg(theme.diff_added),
                                            ),
                                        ]);
                                        current_y += visual_height_of(&el, inner.width as usize);
                                        lines.push(el);
                                    }
                                }
                            }
                        }
                    }
                } else if let Some(result) = &tool.result {
                    // Other tools: generic output preview (Bash, Search, etc.)
                    let preview = preview_text_block(&result.output, GENERIC_TOOL_PREVIEW_LINES);
                    for line in preview.visible_text.lines() {
                        push_wrapped_prefixed_lines(
                            &mut lines,
                            &mut current_y,
                            "  │ ",
                            Style::default().fg(theme.bg_alt),
                            line,
                            Style::default().fg(theme.fg_dim),
                            inner.width as usize,
                        );
                    }
                    if preview.hidden_lines() > 0 {
                        let l = Line::from(vec![
                            Span::styled("  │ ", Style::default().fg(theme.bg_alt)),
                            Span::styled(
                                format!(
                                    "... {} línea(s) más · click [diff] para ver completo",
                                    preview.hidden_lines()
                                ),
                                Style::default()
                                    .fg(theme.fg_dim)
                                    .add_modifier(Modifier::ITALIC),
                            ),
                        ]);
                        current_y += visual_height_of(&l, inner.width as usize);
                        lines.push(l);
                    }
                }
            }
        }

        let rendered_body = if is_assistant {
            render_markdown_prefixed(
                &msg.content,
                inner.width as usize,
                "▌ ",
                Style::default().fg(theme.accent),
                Style::default().fg(theme.fg),
                theme,
            )
        } else if is_user {
            render_markdown_prefixed(
                &msg.content,
                inner.width as usize,
                "  ",
                Style::default(),
                Style::default().fg(theme.fg),
                theme,
            )
        } else {
            render_markdown_prefixed(
                &msg.content,
                inner.width as usize,
                "",
                Style::default(),
                Style::default().fg(theme.fg_dim),
                theme,
            )
        };
        for rendered_line in rendered_body {
            current_y += visual_height_of(&rendered_line, inner.width as usize);
            lines.push(rendered_line);
        }
    }

    // Streaming — only show block when there is actually something to display
    if let Some(stream) = &app.streaming_response {
        let has_content = !stream.thinking.is_empty()
            || !stream.tool_results.is_empty()
            || !stream.content.is_empty();
        if !has_content {
            // Nothing to show yet — skip rendering (avoids blank separator flash)
        } else {
            if !lines.is_empty() {
                lines.push(Line::from(Span::styled(
                    "─".repeat(inner.width as usize),
                    Style::default().fg(theme.bg_alt),
                )));
                current_y += 1;
            }
            lines.push(Line::from(vec![
                Span::styled("◆ ", Style::default().fg(theme.accent)),
                Span::styled(
                    "Blazer",
                    Style::default()
                        .fg(theme.accent)
                        .add_modifier(Modifier::BOLD),
                ),
            ]));
            current_y += 1;

            if app.show_thinking && !stream.thinking.is_empty() {
                // First line: "▼ Thinking..." header
                lines.push(Line::from(vec![
                    Span::styled("▌ ", Style::default().fg(theme.accent)),
                    Span::styled(
                        "▼ Thinking...",
                        Style::default()
                            .fg(theme.thinking_text)
                            .add_modifier(Modifier::ITALIC),
                    ),
                ]));
                current_y += 1;
                // Remaining thinking lines (multi-line, word-wrapped)
                for raw in stream.thinking.lines() {
                    if raw.is_empty() {
                        lines.push(Line::from(Span::styled(
                            "▌ ",
                            Style::default().fg(theme.accent),
                        )));
                        current_y += 1;
                    } else {
                        push_wrapped_prefixed_lines(
                            &mut lines,
                            &mut current_y,
                            "▌ ",
                            Style::default().fg(theme.accent),
                            raw,
                            Style::default()
                                .fg(theme.thinking_text)
                                .add_modifier(Modifier::ITALIC),
                            inner.width as usize,
                        );
                    }
                }
            }

            for tool in &stream.tool_results {
                let tool_icon_str = ToolType::from_name(&tool.tool_name)
                    .map(|tt| tt.icon().to_string())
                    .unwrap_or_else(|| "⚙".to_string());
                let (status_icon, status_color) = match &tool.status {
                    ToolStatus::Success { .. } => ("✓", theme.success),
                    ToolStatus::Error { .. } => ("✗", theme.error),
                    ToolStatus::Running { .. } => ("◐", theme.warning),
                    ToolStatus::AwaitingApproval => ("?", theme.warning),
                    ToolStatus::Rejected => ("✕", theme.error),
                    ToolStatus::Pending => ("○", theme.fg_dim),
                };
                let tl = Line::from(vec![
                    Span::styled("▌ ", Style::default().fg(theme.bg_alt)),
                    Span::styled(
                        format!("{} ", tool_icon_str),
                        Style::default().fg(status_color),
                    ),
                    Span::styled(
                        tool.tool_name.clone(),
                        Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
                    ),
                    Span::raw(" "),
                    Span::styled(
                        format_tool_args_summary(&tool.args),
                        Style::default().fg(theme.fg_dim),
                    ),
                    Span::raw("  "),
                    Span::styled(status_icon, Style::default().fg(status_color)),
                ]);
                current_y += visual_height_of(&tl, inner.width as usize);
                lines.push(tl);
            }

            let content = &stream.content;
            let push_stream_lines = |lines: &mut Vec<Line>, current_y: &mut u16, text: &str| {
                for rendered_line in render_markdown_prefixed(
                    text,
                    inner.width as usize,
                    "▌ ",
                    Style::default().fg(theme.accent),
                    Style::default().fg(theme.fg),
                    theme,
                ) {
                    *current_y += visual_height_of(&rendered_line, inner.width as usize);
                    lines.push(rendered_line);
                }
            };

            if let Some(tool_start) = content.find("<tool") {
                push_stream_lines(&mut lines, &mut current_y, &content[..tool_start]);
                lines.push(Line::from(vec![
                    Span::styled("▌ ⚙ ", Style::default().fg(theme.warning)),
                    Span::styled(
                        "Detectando herramienta...",
                        Style::default()
                            .fg(theme.warning)
                            .add_modifier(Modifier::ITALIC),
                    ),
                ]));
                current_y += 1;
            } else {
                push_stream_lines(&mut lines, &mut current_y, content);
            }

            let cursor = if app.frame_count % 20 < 10 {
                "▌"
            } else {
                " "
            };
            lines.push(Line::from(Span::styled(
                cursor,
                Style::default().fg(theme.accent),
            )));
            current_y += 1;
        } // end has_content
    }

    // ── Pending approval prompt (estilo Gemini CLI) ──────────────────
    if !app.pending_approvals.is_empty() {
        let (tool_name, tool_icon, path) = {
            let a = &app.pending_approvals[0];
            let icon = ToolType::from_name(&a.tool_name)
                .map(|t| t.icon().to_string())
                .unwrap_or_else(|| "⚙".to_string());
            (a.tool_name.clone(), icon, format_tool_args_summary(&a.args))
        };

        lines.push(Line::from(""));
        current_y += 1;
        lines.push(Line::from(Span::styled(
            "─".repeat(inner.width as usize),
            Style::default().fg(theme.warning),
        )));
        current_y += 1;
        lines.push(Line::from(vec![Span::styled(
            "  ⚠ Action Required",
            Style::default()
                .fg(theme.warning)
                .add_modifier(Modifier::BOLD),
        )]));
        current_y += 1;
        lines.push(Line::from(vec![
            Span::styled(
                format!("  ? {} ", tool_icon),
                Style::default().fg(theme.warning),
            ),
            Span::styled(
                tool_name,
                Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
            ),
            Span::raw(" "),
            Span::styled(path, Style::default().fg(theme.fg_dim)),
        ]));
        current_y += 1;

        // The 3 options — highlighted by approval_selected
        let option_labels: &[(&str, &str)] = &[
            ("1", "Allow once"),
            ("2", "Allow this session"),
            ("3", "No, explain why not"),
        ];
        for (i, (num, label)) in option_labels.iter().enumerate() {
            let is_sel = app.approval_selected == i;
            let line = if is_sel {
                Line::from(vec![Span::styled(
                    format!("  ● {}  {:<22}", num, label),
                    Style::default().fg(theme.bg).bg(theme.success),
                )])
            } else {
                Line::from(vec![Span::styled(
                    format!("    {}  {:<22}", num, label),
                    Style::default().fg(theme.fg),
                )])
            };
            // Register click region for this option
            let screen_y = current_y as i32 - app.scroll_offset as i32;
            if screen_y >= 0 && (screen_y as u16) < inner.height {
                app.clickable_regions.push(ClickableRegion {
                    rect: Rect::new(inner.x, inner.y + screen_y as u16, inner.width, 1),
                    action: ClickAction::SelectApproval(i),
                });
            }
            lines.push(line);
            current_y += 1;
        }

        // Deny-with-reason input box (shown when option 3 is active)
        if let Some(ref di) = app.deny_input {
            let cursor_char = if app.frame_count % 20 < 10 {
                "█"
            } else {
                " "
            };
            let before = &di[..app.deny_input_cursor];
            let after = &di[app.deny_input_cursor..];
            let input_display = format!("{}{}{}", before, cursor_char, after);
            lines.push(Line::from(vec![
                Span::styled("  ↳ ¿Por qué no? ", Style::default().fg(theme.warning)),
                Span::styled(input_display, Style::default().fg(theme.fg)),
            ]));
            lines.push(Line::from(vec![Span::styled(
                "    Enter enviar  Esc cancelar",
                Style::default()
                    .fg(theme.fg_dim)
                    .add_modifier(Modifier::ITALIC),
            )]));
        }

        lines.push(Line::from(vec![Span::styled(
            "   Esc Cancel             ",
            Style::default().fg(theme.fg_dim),
        )]));
    }

    // Calculate actual visual lines (accounting for wrap)
    let line_width = inner.width as usize;
    let total_visual_lines: usize = lines
        .iter()
        .map(|line| visual_height_of(line, line_width) as usize)
        .sum();

    let visible_height = inner.height as usize;
    let max_scroll = total_visual_lines.saturating_sub(visible_height);

    // If we were at the bottom before (e.g. after resize), stay at the bottom
    let prev_max = app.scroll_area.as_ref().map(|s| s.max_scroll);
    if let Some(pm) = prev_max {
        if app.scroll_offset >= pm {
            app.scroll_offset = max_scroll;
        }
    }

    if app.scroll_offset == usize::MAX {
        app.scroll_offset = max_scroll;
    } else {
        app.scroll_offset = app.scroll_offset.min(max_scroll);
    }

    f.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .scroll((app.scroll_offset.min(u16::MAX as usize) as u16, 0)),
        inner,
    );

    // Store scroll info for click handling
    app.scroll_area = Some(ScrollArea {
        area,
        total_lines: total_visual_lines,
        visible_height,
        max_scroll,
    });

    // ── Scrollbar proporcional (custom) ───────────────────────────────
    if total_visual_lines > visible_height {
        let scrollbar_x = area.x + area.width - 1;
        let track_height = area.height.saturating_sub(2) as usize; // sin ▲▼
        if track_height > 0 {
            let thumb_height = ((track_height * visible_height) / total_visual_lines).max(1);
            let thumb_pos = if max_scroll == 0 {
                0
            } else {
                (track_height.saturating_sub(thumb_height)) * app.scroll_offset / max_scroll
            };

            // ▲ top button
            f.render_widget(
                Paragraph::new("▲").style(Style::default().fg(theme.fg_dim)),
                Rect::new(scrollbar_x, area.y, 1, 1),
            );
            // ▼ bottom button
            f.render_widget(
                Paragraph::new("▼").style(Style::default().fg(theme.fg_dim)),
                Rect::new(scrollbar_x, area.y + area.height - 1, 1, 1),
            );
            // Track + thumb
            for i in 0..track_height {
                let is_thumb = i >= thumb_pos && i < thumb_pos + thumb_height;
                let (sym, col) = if is_thumb {
                    ("┃", theme.primary)
                } else {
                    ("│", theme.bg_alt)
                };
                f.render_widget(
                    Paragraph::new(sym).style(Style::default().fg(col)),
                    Rect::new(scrollbar_x, area.y + 1 + i as u16, 1, 1),
                );
            }
        }
    }
}

fn render_input_area(f: &mut ratatui::Frame, area: Rect, app: &App, theme: &Theme) {
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(theme.primary))
        .title(" Mensaje ");

    let inner = block.inner(area);
    f.render_widget(block, area);

    let (queue_area, input_area) = if app.command_queue.is_empty() || inner.height <= 1 {
        (None, inner)
    } else {
        let split = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Length(1), Constraint::Min(1)])
            .split(inner);
        (Some(split[0]), split[1])
    };

    if let Some(queue_area) = queue_area {
        let preview = app
            .queued_command_preview()
            .unwrap_or_else(|| "cola vacía".into());
        let queue_line = Line::from(vec![
            Span::styled("⏳ ", Style::default().fg(theme.warning)),
            Span::styled("En cola: ", Style::default().fg(theme.warning)),
            Span::styled(preview, Style::default().fg(theme.fg)),
            Span::styled(
                "  ·  Ctrl+Q editar  ·  Ctrl+Shift+Q vaciar",
                Style::default().fg(theme.fg_dim),
            ),
        ]);
        f.render_widget(Paragraph::new(queue_line), queue_area);
    }

    let cursor_visible = app.frame_count % 20 < 15;
    let cursor_style = if cursor_visible {
        Style::default().fg(theme.bg).bg(theme.primary)
    } else {
        Style::default().fg(theme.fg)
    };
    let text_style = Style::default().fg(theme.fg);
    let selection_style = Style::default().fg(theme.bg).bg(theme.accent);
    let prefix_first = "> ";
    let prefix_next = "  ";
    let available = input_area.width.saturating_sub(2).max(1) as usize;
    let selection_range = app.input_selection_range();

    let before = &app.input[..app.input_cursor];
    let cursor_char = app.input[app.input_cursor..].chars().next().unwrap_or(' ');
    let after = if app.input_cursor < app.input.len() {
        &app.input[app.input_cursor + cursor_char.len_utf8()..]
    } else {
        ""
    };

    let mut styled_chars: Vec<(char, Style)> = Vec::new();
    let mut byte_index = 0usize;
    for ch in before.chars() {
        let style = if selection_range
            .is_some_and(|(start, end)| byte_index >= start && byte_index < end)
        {
            selection_style
        } else {
            text_style
        };
        styled_chars.push((ch, style));
        byte_index += ch.len_utf8();
    }
    let cursor_in_selection = selection_range
        .is_some_and(|(start, end)| app.input_cursor >= start && app.input_cursor < end);
    styled_chars.push((
        cursor_char,
        if cursor_in_selection {
            cursor_style
        } else {
            cursor_style
        },
    ));
    byte_index = app.input_cursor + cursor_char.len_utf8();
    for ch in after.chars() {
        let style = if selection_range
            .is_some_and(|(start, end)| byte_index >= start && byte_index < end)
        {
            selection_style
        } else {
            text_style
        };
        styled_chars.push((ch, style));
        byte_index += ch.len_utf8();
    }

    let mut wrapped: Vec<Line> = Vec::new();
    let display_chars: Vec<char> = styled_chars.iter().map(|(ch, _)| *ch).collect();
    let mut first = true;
    for (start, end) in wrap_char_ranges(&display_chars, available) {
        let mut spans = vec![Span::styled(
            if first { prefix_first } else { prefix_next },
            Style::default().fg(theme.primary),
        )];
        let mut current_style: Option<Style> = None;
        let mut current_text = String::new();

        for (ch, style) in &styled_chars[start..end] {
            match current_style {
                Some(active) if active == *style => current_text.push(*ch),
                Some(active) => {
                    spans.push(Span::styled(std::mem::take(&mut current_text), active));
                    current_text.push(*ch);
                    current_style = Some(*style);
                }
                None => {
                    current_text.push(*ch);
                    current_style = Some(*style);
                }
            }
        }

        if let Some(active) = current_style {
            spans.push(Span::styled(current_text, active));
        }

        wrapped.push(Line::from(spans));
        first = false;
    }

    if wrapped.is_empty() {
        wrapped.push(Line::from(vec![
            Span::styled(prefix_first, Style::default().fg(theme.primary)),
            Span::styled(cursor_char.to_string(), cursor_style),
        ]));
    }

    let visible_count = input_area.height as usize;
    let start = wrapped.len().saturating_sub(visible_count);
    let visible = wrapped.into_iter().skip(start).collect::<Vec<_>>();
    f.render_widget(Paragraph::new(visible), input_area);
}

/// Render the slash-command popup menu above the input area
fn render_command_menu(f: &mut ratatui::Frame, input_area: Rect, app: &mut App, theme: &Theme) {
    if app.command_menu_selected.is_none() {
        return;
    }
    let filtered = app.filtered_commands();

    let menu_height = if filtered.is_empty() {
        3u16
    } else {
        (filtered.len() + 2) as u16
    };
    let menu_width = 46u16.min(input_area.width);
    let menu_y = input_area.y.saturating_sub(menu_height);
    let menu_area = Rect::new(input_area.x, menu_y, menu_width, menu_height);

    f.render_widget(Clear, menu_area);

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(theme.primary))
        .title(Span::styled(
            " Comandos ",
            Style::default()
                .fg(theme.primary)
                .add_modifier(Modifier::BOLD),
        ));
    let inner = block.inner(menu_area);
    f.render_widget(block, menu_area);

    if filtered.is_empty() {
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(
                " Sin coincidencias ",
                Style::default().fg(theme.fg_dim),
            ))),
            inner,
        );
        return;
    }

    let selected = app.command_menu_selected.unwrap_or(0);
    let mut lines: Vec<Line> = Vec::new();

    for (visual_idx, &cmd_idx) in filtered.iter().enumerate() {
        let (name, short, desc) = COMMANDS[cmd_idx];
        let is_sel = visual_idx == selected;

        let (bullet, style_main, style_dim) = if is_sel {
            (
                "●",
                Style::default().fg(theme.bg).bg(theme.primary),
                Style::default().fg(theme.bg).bg(theme.primary),
            )
        } else {
            (
                "○",
                Style::default().fg(theme.fg),
                Style::default().fg(theme.fg_dim),
            )
        };

        lines.push(Line::from(vec![
            Span::styled(format!(" {} ", bullet), style_main.clone()),
            Span::styled(
                format!("/{}", name),
                style_main.clone().add_modifier(Modifier::BOLD),
            ),
            Span::styled(format!(" /{} ", short), style_dim),
            Span::styled(desc, style_main),
        ]));

        // Register clickable region for mouse
        let y = inner.y + visual_idx as u16;
        app.clickable_regions.push(ClickableRegion {
            rect: Rect::new(inner.x, y, inner.width, 1),
            action: ClickAction::SelectCommand(cmd_idx),
        });
    }

    f.render_widget(Paragraph::new(lines), inner);
}

/// Render the @ mention popup menu above the input area
fn render_mention_popup(f: &mut ratatui::Frame, input_area: Rect, app: &mut App, theme: &Theme) {
    if app.mention_popup_selected.is_none() {
        return;
    }
    let mentions = app.filtered_mentions();
    if mentions.is_empty() {
        app.mention_popup_selected = None;
        return;
    }

    let menu_height = (mentions.len() + 2) as u16;
    let menu_width = 52u16.min(input_area.width);
    let menu_y = input_area.y.saturating_sub(menu_height);
    let menu_area = Rect::new(input_area.x, menu_y, menu_width, menu_height);

    f.render_widget(Clear, menu_area);

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(theme.accent))
        .title(Span::styled(
            " @ Archivo ",
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        ));
    let inner = block.inner(menu_area);
    f.render_widget(block, menu_area);

    let selected = app.mention_popup_selected.unwrap_or(0);
    let mut lines: Vec<Line> = Vec::new();

    for (visual_idx, &file_idx) in mentions.iter().enumerate() {
        let path = &app.file_index[file_idx];
        let is_sel = visual_idx == selected;

        let (bullet, style_main) = if is_sel {
            ("●", Style::default().fg(theme.bg).bg(theme.accent))
        } else {
            ("○", Style::default().fg(theme.fg))
        };

        lines.push(Line::from(vec![
            Span::styled(format!(" {} ", bullet), style_main.clone()),
            Span::styled(format!("@{}", path), style_main),
        ]));

        // Register clickable region
        let y = inner.y + visual_idx as u16;
        app.clickable_regions.push(ClickableRegion {
            rect: Rect::new(inner.x, y, inner.width, 1),
            action: ClickAction::SelectMention(visual_idx),
        });
    }

    f.render_widget(Paragraph::new(lines), inner);
}

/// Render the mode selection drop-up above the status bar
fn render_mode_popup(f: &mut ratatui::Frame, input_area: Rect, app: &mut App, theme: &Theme) {
    if app.mode_menu_selected.is_none() {
        return;
    }

    let modes = [
        ("ask", "✋ Ask     - Confirmación UI para cada tool"),
        ("edit", "✍ Edit    - Lecturas auto, escrituras con revisión"),
        ("auto", "⚡ Auto    - Ejecución autónoma (sin preguntar)"),
        ("plan", "📋 Plan    - Solo lectura y exploración"),
        (
            "question",
            "💬 Chat    - Conversación pura sin herramientas",
        ),
    ];

    let menu_height = (modes.len() + 2) as u16;
    let menu_width = 52u16.min(f.size().width);

    // Position it at the bottom left, above the mode indicator in status bar
    // Since input_area is chunks[2], and status bar is chunks[3]
    let menu_y = f.size().height.saturating_sub(menu_height + 1);
    let menu_area = Rect::new(0, menu_y, menu_width, menu_height);

    f.render_widget(Clear, menu_area);

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(theme.accent))
        .title(Span::styled(
            " 🤖 Cambiar Modo ",
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        ));
    let inner = block.inner(menu_area);
    f.render_widget(block, menu_area);

    let selected = app.mode_menu_selected.unwrap_or(0);
    let mut lines: Vec<Line> = Vec::new();

    for (idx, &(_mode_id, label)) in modes.iter().enumerate() {
        let is_sel = idx == selected;

        let (bullet, style_main) = if is_sel {
            ("●", Style::default().fg(theme.bg).bg(theme.accent))
        } else {
            ("○", Style::default().fg(theme.fg))
        };

        lines.push(Line::from(vec![
            Span::styled(format!(" {} ", bullet), style_main.clone()),
            Span::styled(format!("{}", label), style_main),
        ]));

        // Add clickable region
        let y = inner.y + idx as u16;
        app.clickable_regions.push(ClickableRegion {
            rect: Rect::new(inner.x, y, inner.width, 1),
            action: ClickAction::SelectMode(idx),
        });
    }

    f.render_widget(Paragraph::new(lines), inner);
}

fn render_model_picker_modal(f: &mut ratatui::Frame, app: &mut App, theme: &Theme) {
    let Some(AppModal::ModelPicker(modal)) = app.modal.as_mut() else {
        return;
    };

    let area = f.size();
    let modal_width = (area.width as f32 * 0.62) as u16;
    let modal_height = (area.height as f32 * 0.55) as u16;
    let modal_x = (area.width - modal_width) / 2;
    let modal_y = (area.height - modal_height) / 2;
    let modal_area = Rect::new(modal_x, modal_y, modal_width, modal_height);

    f.render_widget(Clear, modal_area);

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(theme.primary))
        .title(Span::styled(
            format!(" {} ", modal.title),
            Style::default()
                .fg(theme.primary)
                .add_modifier(Modifier::BOLD),
        ))
        .style(Style::default().bg(theme.bg));

    let inner = block.inner(modal_area);
    f.render_widget(block, modal_area);

    let header = Rect::new(inner.x, inner.y, inner.width, 4);
    let header_lines = vec![
        Line::from(vec![
            Span::styled("Fuente: ", Style::default().fg(theme.fg_dim)),
            Span::styled(&modal.subtitle, Style::default().fg(theme.fg)),
        ]),
        Line::from(Span::styled(
            "↑↓ navegar │ Enter aplicar │ Esc cerrar │ Escribe para filtrar",
            Style::default().fg(theme.fg_dim),
        )),
        Line::from(vec![
            Span::styled("Filtro regex: ", Style::default().fg(theme.fg_dim)),
            Span::styled(
                if modal.filter.is_empty() {
                    ".*"
                } else {
                    modal.filter.as_str()
                },
                Style::default().fg(theme.accent),
            ),
        ]),
        Line::from(Span::styled(
            modal
                .regex_error
                .as_deref()
                .unwrap_or("Puedes usar varias regex separadas por espacios (AND)."),
            Style::default().fg(if modal.regex_error.is_some() {
                theme.error
            } else {
                theme.fg_dim
            }),
        )),
    ];
    f.render_widget(Paragraph::new(header_lines), header);

    let body = Rect::new(
        inner.x,
        inner.y + 4,
        inner.width,
        inner.height.saturating_sub(5),
    );

    let mut lines = Vec::new();
    let visible_rows = body.height.max(1) as usize;
    if !modal.filtered_indices.is_empty() {
        if modal.selected < modal.scroll {
            modal.scroll = modal.selected;
        } else if modal.selected >= modal.scroll + visible_rows {
            modal.scroll = modal.selected + 1 - visible_rows;
        }
    } else {
        modal.scroll = 0;
    }

    if modal.filtered_indices.is_empty() {
        lines.push(Line::from(Span::styled(
            " Sin coincidencias para el filtro actual ",
            Style::default().fg(theme.fg_dim),
        )));
    } else {
        for (visible_idx, &model_idx) in modal
            .filtered_indices
            .iter()
            .enumerate()
            .skip(modal.scroll)
            .take(visible_rows)
        {
            let model = &modal.all_models[model_idx];
            let is_selected = visible_idx == modal.selected;
            let bullet = if is_selected { "●" } else { "○" };
            let style = if is_selected {
                Style::default().fg(theme.bg).bg(theme.primary)
            } else {
                Style::default().fg(theme.fg)
            };
            lines.push(Line::from(vec![
                Span::styled(format!(" {} ", bullet), style),
                Span::styled(model, style),
            ]));
        }
    }

    f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), body);

    let footer = Rect::new(inner.x, inner.y + inner.height - 1, inner.width, 1);
    let total = modal.all_models.len();
    let shown = modal.filtered_indices.len();
    let footer_text = if shown == total {
        format!(" {} modelos disponibles ", total)
    } else {
        format!(" {} / {} modelos visibles ", shown, total)
    };
    f.render_widget(
        Paragraph::new(Line::from(Span::styled(
            footer_text,
            Style::default().fg(theme.fg_dim),
        )))
        .alignment(Alignment::Center),
        footer,
    );
}

fn render_provider_picker_modal(f: &mut ratatui::Frame, app: &mut App, theme: &Theme) {
    let Some(AppModal::ProviderPicker(modal)) = app.modal.as_mut() else {
        return;
    };

    let area = f.size();
    let modal_width = (area.width as f32 * 0.7) as u16;
    let modal_height = (area.height as f32 * 0.58) as u16;
    let modal_x = (area.width - modal_width) / 2;
    let modal_y = (area.height - modal_height) / 2;
    let modal_area = Rect::new(modal_x, modal_y, modal_width, modal_height);

    f.render_widget(Clear, modal_area);

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(theme.primary))
        .title(Span::styled(
            format!(" {} ", modal.title),
            Style::default()
                .fg(theme.primary)
                .add_modifier(Modifier::BOLD),
        ))
        .style(Style::default().bg(theme.bg));

    let inner = block.inner(modal_area);
    f.render_widget(block, modal_area);

    // --- API key step: show key entry UI instead of the provider list ---
    if let Some(ref step) = modal.api_key_step {
        let header = Rect::new(inner.x, inner.y, inner.width, 3);
        let header_lines = vec![
            Line::from(vec![
                Span::styled("Provider: ", Style::default().fg(theme.fg_dim)),
                Span::styled(
                    &step.provider_id,
                    Style::default()
                        .fg(theme.primary)
                        .add_modifier(Modifier::BOLD),
                ),
            ]),
            Line::from(Span::styled(
                "Enter confirmar │ Esc volver a la lista",
                Style::default().fg(theme.fg_dim),
            )),
            Line::from(Span::styled(
                "La API key se enviara al server y se guardara de forma segura.",
                Style::default().fg(theme.fg_dim),
            )),
        ];
        f.render_widget(Paragraph::new(header_lines), header);

        let input_area = Rect::new(inner.x, inner.y + 4, inner.width, 3);
        let masked: String = "*".repeat(step.input.chars().count());
        let input_block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(theme.accent))
            .title(Span::styled(
                " API Key ",
                Style::default()
                    .fg(theme.accent)
                    .add_modifier(Modifier::BOLD),
            ))
            .style(Style::default().bg(theme.bg));
        let input_inner = input_block.inner(input_area);
        f.render_widget(input_block, input_area);
        f.render_widget(
            Paragraph::new(if step.input.is_empty() {
                Line::from(Span::styled(
                    "Escribe tu API key...",
                    Style::default().fg(theme.fg_dim),
                ))
            } else {
                Line::from(Span::styled(masked, Style::default().fg(theme.fg)))
            }),
            input_inner,
        );
        return;
    }

    // --- Normal provider list ---
    let header = Rect::new(inner.x, inner.y, inner.width, 4);
    let header_lines = vec![
        Line::from(vec![
            Span::styled("Contexto: ", Style::default().fg(theme.fg_dim)),
            Span::styled(&modal.subtitle, Style::default().fg(theme.fg)),
        ]),
        Line::from(Span::styled(
            "↑↓ o Tab navegar │ Enter aplicar │ Esc cerrar",
            Style::default().fg(theme.fg_dim),
        )),
        Line::from(vec![
            Span::styled("Filtro regex: ", Style::default().fg(theme.fg_dim)),
            Span::styled(
                if modal.filter.is_empty() {
                    ".*"
                } else {
                    modal.filter.as_str()
                },
                Style::default().fg(theme.accent),
            ),
        ]),
        Line::from(Span::styled(
            modal
                .regex_error
                .as_deref()
                .unwrap_or("Selecciona un provider; el cambio se aplica por el flujo normal del server/config."),
            Style::default().fg(if modal.regex_error.is_some() {
                theme.error
            } else {
                theme.fg_dim
            }),
        )),
    ];
    f.render_widget(Paragraph::new(header_lines), header);

    let body = Rect::new(
        inner.x,
        inner.y + 4,
        inner.width,
        inner.height.saturating_sub(5),
    );

    let mut lines = Vec::new();
    let visible_rows = body.height.max(1) as usize;
    if !modal.filtered_indices.is_empty() {
        if modal.selected < modal.scroll {
            modal.scroll = modal.selected;
        } else if modal.selected >= modal.scroll + visible_rows {
            modal.scroll = modal.selected + 1 - visible_rows;
        }
    } else {
        modal.scroll = 0;
    }

    if modal.filtered_indices.is_empty() {
        lines.push(Line::from(Span::styled(
            " Sin coincidencias para el filtro actual ",
            Style::default().fg(theme.fg_dim),
        )));
    } else {
        for (visible_idx, &entry_idx) in modal
            .filtered_indices
            .iter()
            .enumerate()
            .skip(modal.scroll)
            .take(visible_rows)
        {
            let entry = &modal.entries[entry_idx];
            let is_selected = visible_idx == modal.selected;
            let bullet = if entry.current {
                "◆"
            } else if is_selected {
                "●"
            } else {
                "○"
            };
            let style = if is_selected {
                Style::default().fg(theme.bg).bg(theme.primary)
            } else if entry.current {
                Style::default().fg(theme.success)
            } else {
                Style::default().fg(theme.fg)
            };
            let detail_style = if is_selected {
                Style::default().fg(theme.bg).bg(theme.primary)
            } else {
                Style::default().fg(theme.fg_dim)
            };
            let source_badge = match entry.source {
                ProviderPickerSource::Server => "server",
                ProviderPickerSource::Direct => "direct",
            };
            let key_badge = if !entry.api_key_configured {
                Span::styled("  [sin API key]", Style::default().fg(theme.warning))
            } else {
                Span::raw("")
            };
            lines.push(Line::from(vec![
                Span::styled(format!(" {} ", bullet), style),
                Span::styled(&entry.label, style.add_modifier(Modifier::BOLD)),
                Span::styled(
                    format!("  [{}]  {}", source_badge, entry.detail),
                    detail_style,
                ),
                key_badge,
            ]));
        }
    }

    f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), body);

    let footer = Rect::new(inner.x, inner.y + inner.height - 1, inner.width, 1);
    let total = modal.entries.len();
    let shown = modal.filtered_indices.len();
    let footer_text = if shown == total {
        format!(" {} providers visibles ", total)
    } else {
        format!(" {} / {} providers visibles ", shown, total)
    };
    f.render_widget(
        Paragraph::new(Line::from(Span::styled(
            footer_text,
            Style::default().fg(theme.fg_dim),
        )))
        .alignment(Alignment::Center),
        footer,
    );
}

fn render_session_picker_modal(f: &mut ratatui::Frame, app: &mut App, theme: &Theme) {
    let Some(AppModal::SessionPicker(modal)) = app.modal.as_mut() else {
        return;
    };

    let area = f.size();
    let modal_width = (area.width as f32 * 0.7) as u16;
    let modal_height = (area.height as f32 * 0.58) as u16;
    let modal_x = (area.width - modal_width) / 2;
    let modal_y = (area.height - modal_height) / 2;
    let modal_area = Rect::new(modal_x, modal_y, modal_width, modal_height);

    f.render_widget(Clear, modal_area);

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(theme.primary))
        .title(Span::styled(
            format!(" {} ", modal.title),
            Style::default()
                .fg(theme.primary)
                .add_modifier(Modifier::BOLD),
        ))
        .style(Style::default().bg(theme.bg));

    let inner = block.inner(modal_area);
    f.render_widget(block, modal_area);

    let header = Rect::new(inner.x, inner.y, inner.width, 4);
    let header_lines = vec![
        Line::from(vec![
            Span::styled("Contexto: ", Style::default().fg(theme.fg_dim)),
            Span::styled(&modal.subtitle, Style::default().fg(theme.fg)),
        ]),
        Line::from(Span::styled(
            "↑↓ o Tab navegar │ Enter abrir │ Esc cerrar",
            Style::default().fg(theme.fg_dim),
        )),
        Line::from(vec![
            Span::styled("Filtro regex: ", Style::default().fg(theme.fg_dim)),
            Span::styled(
                if modal.filter.is_empty() {
                    ".*"
                } else {
                    modal.filter.as_str()
                },
                Style::default().fg(theme.accent),
            ),
        ]),
        Line::from(Span::styled(
            modal
                .regex_error
                .as_deref()
                .unwrap_or("Busca por título, preview, id o ruta del proyecto."),
            Style::default().fg(if modal.regex_error.is_some() {
                theme.error
            } else {
                theme.fg_dim
            }),
        )),
    ];
    f.render_widget(Paragraph::new(header_lines), header);

    let body = Rect::new(
        inner.x,
        inner.y + 4,
        inner.width,
        inner.height.saturating_sub(7),
    );

    let visible_rows = body.height.max(1) as usize;
    if !modal.filtered_indices.is_empty() {
        if modal.selected < modal.scroll {
            modal.scroll = modal.selected;
        } else if modal.selected >= modal.scroll + visible_rows {
            modal.scroll = modal.selected + 1 - visible_rows;
        }
    } else {
        modal.scroll = 0;
    }

    let mut lines = Vec::new();
    if modal.filtered_indices.is_empty() {
        lines.push(Line::from(Span::styled(
            " Sin coincidencias para el filtro actual ",
            Style::default().fg(theme.fg_dim),
        )));
    } else {
        for (visible_idx, &entry_idx) in modal
            .filtered_indices
            .iter()
            .enumerate()
            .skip(modal.scroll)
            .take(visible_rows)
        {
            let entry = &modal.entries[entry_idx];
            let title = entry
                .title
                .as_deref()
                .or(entry.preview.as_deref())
                .unwrap_or("Sin título");
            let age = humanize_age(&entry.last_updated);
            let short_id = &entry.id[..entry.id.len().min(8)];
            let label = format!("{}  {}  ({})", age, title, short_id);
            let is_selected = visible_idx == modal.selected;
            let style = if is_selected {
                Style::default().fg(theme.bg).bg(theme.primary)
            } else {
                Style::default().fg(theme.fg)
            };
            lines.push(Line::from(vec![
                Span::styled(if is_selected { " ● " } else { " ○ " }, style),
                Span::styled(truncate_inline(&label, body.width as usize), style),
            ]));
        }
    }

    f.render_widget(Paragraph::new(lines), body);

    let detail_area = Rect::new(inner.x, inner.y + inner.height - 3, inner.width, 2);
    let detail_lines = if let Some(entry) = modal
        .filtered_indices
        .get(modal.selected)
        .and_then(|idx| modal.entries.get(*idx))
    {
        vec![
            Line::from(Span::styled(
                truncate_inline(
                    entry
                        .preview
                        .as_deref()
                        .filter(|value| !value.trim().is_empty())
                        .unwrap_or("Sin preview todavía."),
                    inner.width as usize,
                ),
                Style::default().fg(theme.fg),
            )),
            Line::from(Span::styled(
                truncate_inline(
                    entry.project_dir.as_deref().unwrap_or("Proyecto actual"),
                    inner.width as usize,
                ),
                Style::default().fg(theme.fg_dim),
            )),
        ]
    } else {
        vec![Line::from(Span::styled(
            "No hay sesiones visibles.",
            Style::default().fg(theme.fg_dim),
        ))]
    };
    f.render_widget(Paragraph::new(detail_lines), detail_area);
}

fn render_mcp_action_picker_modal(f: &mut ratatui::Frame, app: &mut App, theme: &Theme) {
    let Some(AppModal::McpActionPicker(modal)) = app.modal.as_mut() else {
        return;
    };

    let area = f.size();
    let modal_width = (area.width as f32 * 0.58) as u16;
    let modal_height = (area.height as f32 * 0.48) as u16;
    let modal_x = (area.width - modal_width) / 2;
    let modal_y = (area.height - modal_height) / 2;
    let modal_area = Rect::new(modal_x, modal_y, modal_width, modal_height);

    f.render_widget(Clear, modal_area);

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(theme.primary))
        .title(Span::styled(
            format!(" {} ", modal.title),
            Style::default()
                .fg(theme.primary)
                .add_modifier(Modifier::BOLD),
        ))
        .style(Style::default().bg(theme.bg));

    let inner = block.inner(modal_area);
    f.render_widget(block, modal_area);

    let header = Rect::new(inner.x, inner.y, inner.width, 4);
    let header_lines = vec![
        Line::from(vec![
            Span::styled("Contexto: ", Style::default().fg(theme.fg_dim)),
            Span::styled(&modal.subtitle, Style::default().fg(theme.fg)),
        ]),
        Line::from(Span::styled(
            "↑↓ o Tab navegar │ Enter aplicar │ Esc cerrar",
            Style::default().fg(theme.fg_dim),
        )),
        Line::from(vec![
            Span::styled("Filtro regex: ", Style::default().fg(theme.fg_dim)),
            Span::styled(
                if modal.filter.is_empty() {
                    ".*"
                } else {
                    modal.filter.as_str()
                },
                Style::default().fg(theme.accent),
            ),
        ]),
        Line::from(Span::styled(
            modal.regex_error.as_deref().unwrap_or(
                "Puedes reducir el listado escribiendo varias regex separadas por espacios.",
            ),
            Style::default().fg(if modal.regex_error.is_some() {
                theme.error
            } else {
                theme.fg_dim
            }),
        )),
    ];
    f.render_widget(Paragraph::new(header_lines), header);

    let body = Rect::new(
        inner.x,
        inner.y + 4,
        inner.width,
        inner.height.saturating_sub(7),
    );

    let visible_rows = body.height.max(1) as usize;
    if !modal.filtered_indices.is_empty() {
        if modal.selected < modal.scroll {
            modal.scroll = modal.selected;
        } else if modal.selected >= modal.scroll + visible_rows {
            modal.scroll = modal.selected + 1 - visible_rows;
        }
    } else {
        modal.scroll = 0;
    }

    let mut lines = Vec::new();
    if modal.filtered_indices.is_empty() {
        lines.push(Line::from(Span::styled(
            " Sin coincidencias para el filtro actual ",
            Style::default().fg(theme.fg_dim),
        )));
    } else {
        for (visible_idx, &item_idx) in modal
            .filtered_indices
            .iter()
            .enumerate()
            .skip(modal.scroll)
            .take(visible_rows)
        {
            let item = &modal.items[item_idx];
            let is_selected = visible_idx == modal.selected;
            let style = if is_selected {
                Style::default().fg(theme.bg).bg(theme.primary)
            } else {
                Style::default().fg(theme.fg)
            };
            lines.push(Line::from(vec![
                Span::styled(if is_selected { " ● " } else { " ○ " }, style),
                Span::styled(
                    truncate_inline(
                        &format!("{} — {}", item.label, item.detail),
                        body.width as usize,
                    ),
                    style,
                ),
            ]));
        }
    }

    f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), body);

    let detail_area = Rect::new(inner.x, inner.y + inner.height - 3, inner.width, 2);
    let detail_lines = if let Some(item) = modal
        .filtered_indices
        .get(modal.selected)
        .and_then(|idx| modal.items.get(*idx))
    {
        vec![
            Line::from(Span::styled(
                truncate_inline(&item.detail, inner.width as usize),
                Style::default().fg(theme.fg),
            )),
            Line::from(Span::styled(
                format!("{} opciones visibles", modal.filtered_indices.len()),
                Style::default().fg(theme.fg_dim),
            )),
        ]
    } else {
        vec![Line::from(Span::styled(
            "No hay acciones visibles.",
            Style::default().fg(theme.fg_dim),
        ))]
    };
    f.render_widget(Paragraph::new(detail_lines), detail_area);
}

fn render_mcp_registry_picker_modal(f: &mut ratatui::Frame, app: &mut App, theme: &Theme) {
    let Some(AppModal::McpRegistryPicker(modal)) = app.modal.as_mut() else {
        return;
    };

    let area = f.size();
    let modal_width = (area.width as f32 * 0.72) as u16;
    let modal_height = (area.height as f32 * 0.62) as u16;
    let modal_x = (area.width - modal_width) / 2;
    let modal_y = (area.height - modal_height) / 2;
    let modal_area = Rect::new(modal_x, modal_y, modal_width, modal_height);

    f.render_widget(Clear, modal_area);

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(theme.primary))
        .title(Span::styled(
            format!(" {} ", modal.title),
            Style::default()
                .fg(theme.primary)
                .add_modifier(Modifier::BOLD),
        ))
        .style(Style::default().bg(theme.bg));

    let inner = block.inner(modal_area);
    f.render_widget(block, modal_area);

    let header = Rect::new(inner.x, inner.y, inner.width, 4);
    let header_lines = vec![
        Line::from(vec![
            Span::styled("Fuente: ", Style::default().fg(theme.fg_dim)),
            Span::styled(&modal.subtitle, Style::default().fg(theme.fg)),
        ]),
        Line::from(Span::styled(
            "↑↓ o Tab navegar │ Enter preparar comando │ Esc cerrar",
            Style::default().fg(theme.fg_dim),
        )),
        Line::from(vec![
            Span::styled("Filtro regex: ", Style::default().fg(theme.fg_dim)),
            Span::styled(
                if modal.filter.is_empty() {
                    ".*"
                } else {
                    modal.filter.as_str()
                },
                Style::default().fg(theme.accent),
            ),
        ]),
        Line::from(Span::styled(
            modal
                .regex_error
                .as_deref()
                .unwrap_or("Busca por nombre, categoría o descripción."),
            Style::default().fg(if modal.regex_error.is_some() {
                theme.error
            } else {
                theme.fg_dim
            }),
        )),
    ];
    f.render_widget(Paragraph::new(header_lines), header);

    let body = Rect::new(
        inner.x,
        inner.y + 4,
        inner.width,
        inner.height.saturating_sub(7),
    );

    let visible_rows = body.height.max(1) as usize;
    if !modal.filtered_indices.is_empty() {
        if modal.selected < modal.scroll {
            modal.scroll = modal.selected;
        } else if modal.selected >= modal.scroll + visible_rows {
            modal.scroll = modal.selected + 1 - visible_rows;
        }
    } else {
        modal.scroll = 0;
    }

    let mut lines = Vec::new();
    if modal.filtered_indices.is_empty() {
        lines.push(Line::from(Span::styled(
            " Sin coincidencias para el filtro actual ",
            Style::default().fg(theme.fg_dim),
        )));
    } else {
        for (visible_idx, &entry_idx) in modal
            .filtered_indices
            .iter()
            .enumerate()
            .skip(modal.scroll)
            .take(visible_rows)
        {
            let entry = &modal.entries[entry_idx];
            let is_selected = visible_idx == modal.selected;
            let style = if is_selected {
                Style::default().fg(theme.bg).bg(theme.primary)
            } else {
                Style::default().fg(theme.fg)
            };
            let categories = if entry.categories.is_empty() {
                String::new()
            } else {
                format!(" [{}]", entry.categories.join(", "))
            };
            lines.push(Line::from(vec![
                Span::styled(if is_selected { " ● " } else { " ○ " }, style),
                Span::styled(
                    truncate_inline(
                        &format!("{}{} — {}", entry.name, categories, entry.description),
                        body.width as usize,
                    ),
                    style,
                ),
            ]));
        }
    }

    f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), body);

    let detail_area = Rect::new(inner.x, inner.y + inner.height - 3, inner.width, 2);
    let detail_lines = if let Some(entry) = modal
        .filtered_indices
        .get(modal.selected)
        .and_then(|idx| modal.entries.get(*idx))
    {
        vec![
            Line::from(Span::styled(
                truncate_inline(&entry.homepage, inner.width as usize),
                Style::default().fg(theme.fg),
            )),
            Line::from(Span::styled(
                truncate_inline(
                    entry
                        .install_command
                        .as_deref()
                        .unwrap_or("Sin comando instalable sugerido."),
                    inner.width as usize,
                ),
                Style::default().fg(theme.fg_dim),
            )),
        ]
    } else {
        vec![Line::from(Span::styled(
            "No hay MCPs visibles.",
            Style::default().fg(theme.fg_dim),
        ))]
    };
    f.render_widget(Paragraph::new(detail_lines), detail_area);
}
