// TUI components - widgets, themes, layouts

pub mod theme;

use anyhow::Result;
use crossterm::event::{self, Event, KeyCode, KeyModifiers, KeyEventKind, MouseEventKind};
use ratatui::{
    backend::Backend,
    layout::{Alignment, Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, BorderType, Clear, Paragraph, Wrap},
    Terminal,
};
use std::time::{Duration, Instant};
use std::collections::HashSet;
use codex_common::{Session, ChatMessage, MessageRole, ToolType, ToolExecution, ToolStatus, ToolPermissions, ToolExecutionResult, ToolMetadata};
use codex_common::llm::{ProviderConfig, ProviderKind, create_provider};
use codex_core::{AgentBuilder, AgentMessage};
use crate::tui::theme::Theme;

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
    '0','1','2','3','4','5','6','7','8','9',
    'a','b','c','d','e','f','A','B','C','D','E','F',
    '|','/','\\','-','+','*','#','@','!','?','%','$',
    '░','▒','▓','│','═','╠','╣',
];

/// Available slash commands: (name, short, description)
const COMMANDS: &[(&str, &str, &str)] = &[
    ("clear",    "c", "Limpiar el chat"),
    ("mode",     "m", "Cambiar modo (plan / auto / question)"),
    ("thinking", "t", "Toggle bloque de pensamiento"),
    ("help",     "h", "Mostrar comandos disponibles"),
];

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

    // Scroll area info for click handling
    scroll_area: Option<ScrollArea>,

    // Modal state
    modal: Option<ToolModal>,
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

    // Exit confirmation: set on first Ctrl+C, exit on second within 2 s
    exit_prompt_until: Option<Instant>,

    // Messages queued while the model is generating; drained one-by-one on completion
    queued_messages: std::collections::VecDeque<String>,

    // Set to true when a queued message should be auto-submitted next loop iteration
    pending_submit: bool,

    // Approval panel navigation (0=Allow once, 1=Allow session, 2=Deny)
    approval_selected: usize,

    // "Explain why not" input box when option 3 is chosen
    deny_input: Option<String>,
    deny_input_cursor: usize,

    // Approval option clicked via mouse; processed async in main loop
    pending_approval_click: Option<usize>,
}

/// Modal for displaying tool details with diff view
#[derive(Clone)]
struct ToolModal {
    tool_name: String,
    tool_icon: String,
    file_path: String,
    status: String,
    duration: String,
    diff_lines: Vec<DiffLine>,
    left_lines: Vec<DiffLine>,   // For side-by-side diff
    right_lines: Vec<DiffLine>,  // For side-by-side diff
    output_lines: Vec<String>,
    is_diff: bool,               // true for edit/write, false for read/bash/search
    is_creation: bool,           // true if it's a new file
}

#[derive(Clone)]
struct DiffLine {
    line_number: Option<usize>,
    content: String,
    diff_type: DiffType,
}

#[derive(Clone, PartialEq)]
enum DiffType {
    Context,    // Unchanged line
    Added,      // Green +
    Removed,    // Red -
    #[allow(dead_code)]
    Header,     // File header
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
}

#[derive(serde::Deserialize)]
struct CodexServerTomlLlm {
    provider: Option<String>,
    base_url: Option<String>,
    model_name: Option<String>,
    model: Option<String>,
}

struct StreamingResponse {
    thinking: String,
    content: String,
    tool_results: Vec<ToolExecution>,
    #[allow(dead_code)]
    partial_tool: Option<String>,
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
            exit_prompt_until: None,
            queued_messages: std::collections::VecDeque::new(),
            pending_submit: false,
            approval_selected: 0,
            deny_input: None,
            deny_input_cursor: 0,
            pending_approval_click: None,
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
        let folder_name = std::env::current_dir().ok()?.file_name()?.to_string_lossy().to_string();
        let project_dir = base.join(folder_name);
        std::fs::create_dir_all(&project_dir).ok()?;
        Some(project_dir)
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

    /// Carga historial desde project_config_dir/history.json
    fn load_history(&mut self) {
        if let Some(dir) = Self::project_config_dir() {
            if let Ok(content) = std::fs::read_to_string(dir.join("history.json")) {
                if let Ok(msgs) = serde_json::from_str::<Vec<ChatMessage>>(&content) {
                    self.messages = msgs;
                }
            }
        }
    }

    /// Guarda historial actual en project_config_dir/history.json
    fn save_history(&self) {
        if let Some(dir) = Self::project_config_dir() {
            if let Ok(json) = serde_json::to_string_pretty(&self.messages) {
                let _ = std::fs::write(dir.join("history.json"), &json);
            }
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
                None    => break,
            }
        }
        // ~/.blazer/config.toml (shared with server)
        let global = dirs::home_dir()?.join(".blazer").join("config.toml");
        if global.exists() { Some(global) } else { None }
    }

    /// Parse a TOML config file and extract (endpoint, model_name).
    fn llm_pair_from_toml(path: &std::path::Path) -> Option<(String, String)> {
        let content = std::fs::read_to_string(path).ok()?;
        let config: CodexServerToml = toml::from_str(&content).ok()?;
        let llm = config.llm?;
        let provider = llm
            .provider
            .unwrap_or_else(|| "openai_compat".to_string())
            .to_lowercase();
        // All provider strings are openai-compat — only guard against empty provider field
        let endpoint = llm.base_url?.trim().to_string();
        let model = llm.model_name.or(llm.model)?.trim().to_string();
        if endpoint.is_empty() || model.is_empty() { return None; }
        let _ = provider; // accepted: llamacpp, openai_compat, lmstudio, ollama, etc.
        Some((endpoint, model))
    }

    /// Try `~/.blazer/tui.toml` (user's TUI-specific config).
    fn llm_from_tui_toml() -> Option<(String, String)> {
        let path = dirs::home_dir()?.join(".blazer").join("tui.toml");
        Self::llm_pair_from_toml(&path)
    }

    /// Try `codex-server.toml` found by walking CWD → ancestors → `~/.blazer/config.toml`.
    fn llm_from_codex_server_toml() -> Option<(String, String)> {
        let path = Self::find_server_config_path()?;
        Self::llm_pair_from_toml(&path)
    }

    /// LLM resolution priority:
    ///   1. Env vars CODEX_LLM_ENDPOINT + CODEX_LLM_MODEL  (explicit override)
    ///   2. ~/.blazer/tui.toml                              (permanent user config)
    ///   3. codex-server.toml (CWD → ancestors → ~/.blazer/config.toml)
    fn llm_from_env() -> std::result::Result<(String, String), String> {
        let endpoint = std::env::var("CODEX_LLM_ENDPOINT")
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty());
        let model = std::env::var("CODEX_LLM_MODEL")
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty());

        if let (Some(ep), Some(m)) = (endpoint, model) {
            return Ok((ep, m));
        }
        if let Some(pair) = Self::llm_from_tui_toml() {
            return Ok(pair);
        }
        if let Some(pair) = Self::llm_from_codex_server_toml() {
            return Ok(pair);
        }

        Err(concat!(
            "LLM no configurado. Opciones:\n",
            "  • ~/.blazer/tui.toml  con [llm] base_url + model_name\n",
            "  • codex-server.toml en el directorio del proyecto\n",
            "  • CODEX_LLM_ENDPOINT + CODEX_LLM_MODEL (env vars)"
        ).to_string())
    }

    fn add_welcome_message(&mut self) {
        let (llm_info, status) = match Self::llm_from_env() {
            Ok((endpoint, model)) => (
                format!("[{}  {}]", model, endpoint),
                AppStatus::Ready,
            ),
            Err(err) => (
                format!("[LLM no configurado: {}]", err),
                AppStatus::Error(
                    "Crea ~/.blazer/tui.toml o codex-server.toml con [llm] base_url + model_name".to_string(),
                ),
            ),
        };
        self.messages.push(ChatMessage {
            id: "welcome".into(),
            role: MessageRole::System,
            content: format!("Blazer listo.  {}\n\n\
                Escribe lo que necesitas en lenguaje natural.\n\
                Escribe / para ver los comandos disponibles.", llm_info),
            thinking: None,
            tools: vec![],
            timestamp: chrono::Local::now().into(),
        });
        self.status = status;
    }

    /// Open modal for a tool execution
    fn open_tool_modal(&mut self, tool: &ToolExecution) {
        let file_path = tool.args.get("path")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();

        let (status, duration) = match &tool.status {
            ToolStatus::Success { duration_ms } => ("Success".into(), format!("{}ms", duration_ms)),
            ToolStatus::Error { message } => ("Error".into(), message.clone()),
            ToolStatus::Running { percent, elapsed_ms } => ("Running".into(), format!("{}% ({}ms)", percent, elapsed_ms)),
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
                    right_lines = result.output.lines()
                        .enumerate()
                        .map(|(i, line)| DiffLine {
                            line_number: Some(i + 1),
                            content: line.to_string(),
                            diff_type: DiffType::Added,
                        })
                        .collect();
                }
                "read_file" => {
                    diff_lines = result.output.lines()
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
        self.modal = Some(ToolModal {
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
        });
        self.modal_scroll = 0;
    }

    fn close_modal(&mut self) {
        self.modal = None;
        self.modal_scroll = 0;
    }

    /// Indices into COMMANDS that match the current input prefix (after `/`)
    fn filtered_commands(&self) -> Vec<usize> {
        if !self.input.starts_with('/') {
            return vec![];
        }
        let prefix = &self.input[1..];
        COMMANDS.iter().enumerate()
            .filter(|(_, (name, short, _))| {
                prefix.is_empty() || name.starts_with(prefix) || short.starts_with(prefix)
            })
            .map(|(i, _)| i)
            .collect()
    }

    /// Build file index by walking CWD (cached after first call)
    fn build_file_index(&mut self) {
        if !self.file_index.is_empty() { return; }
        use walkdir::WalkDir;
        let mut files: Vec<String> = Vec::new();
        for entry in WalkDir::new(".")
            .follow_links(false)
            .into_iter()
            .filter_entry(|e| {
                let name = e.file_name().to_string_lossy();
                !name.starts_with('.') && name != "target" && name != "node_modules" && name != "dist"
            })
        {
            if let Ok(entry) = entry {
                if entry.file_type().is_file() {
                    let path = entry.path().display().to_string();
                    let path = path.trim_start_matches(".\\").trim_start_matches("./").to_string();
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
        self.file_index.iter().enumerate()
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
                let new_input = format!("{}{}{}", &self.input[..at_pos + 1], file_path, &self.input[self.input_cursor..]);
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
        if self.pending_approvals.is_empty() { return; }
        self.pending_approvals.remove(0);
        if self.pending_approvals.is_empty() {
            self.status = AppStatus::Generating;
        }
        self.save_history();
    }

    /// Deny the first pending tool: mark as Rejected and suppress its ToolCompleted.
    fn deny_pending_tool(&mut self) {
        if self.pending_approvals.is_empty() { return; }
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
                    if x >= region.rect.x && x < region.rect.x + region.rect.width
                        && y >= region.rect.y && y < region.rect.y + region.rect.height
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
                    if x >= region.rect.x && x < region.rect.x + region.rect.width
                        && y >= region.rect.y && y < region.rect.y + region.rect.height
                    {
                        let cmd_name = COMMANDS[*cmd_idx].0;
                        self.handle_command(&format!("/{}", cmd_name));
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
            x >= area.x && x < area.x + area.width &&
            y >= area.y && y < area.y + area.height
        });

        if !in_chat_area {
            return;
        }

        for region in &self.clickable_regions.clone() {
            if x >= region.rect.x && x < region.rect.x + region.rect.width
                && y >= region.rect.y && y < region.rect.y + region.rect.height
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
                    ClickAction::SelectCommand(_) | ClickAction::SelectMention(_) => {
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

        if user_input.starts_with('/') {
            self.handle_command(&user_input);
            return;
        }

        // If the model is busy, queue the message and return
        if matches!(self.status, AppStatus::Generating | AppStatus::WaitingApproval) {
            self.queued_messages.push_back(user_input);
            return;
        }

        let (endpoint, model) = match Self::llm_from_env() {
            Ok(cfg) => cfg,
            Err(err) => {
                self.status = AppStatus::Error(format!(
                    "LLM no configurado: {}",
                    err
                ));
                return;
            }
        };

        self.messages.push(ChatMessage::new_user(user_input.clone()));

        if self.session.is_none() {
            self.session = Some(Session::new(
                "Blazer Session".into(),
                self.mode.clone(),
                ".".to_string(),
            ));
        }

        self.status = AppStatus::Generating;
        self.streaming_response = Some(StreamingResponse {
            thinking: String::new(),
            content: String::new(),
            tool_results: vec![],
            partial_tool: None,
        });

        // Create event channel shared by real agent or mock forwarder
        let (tx, rx) = tokio::sync::mpsc::channel::<AgentMessage>(256);

        let config = ProviderConfig {
            provider: ProviderKind::OpenAiCompat,
            base_url: endpoint,
            model_name: Some(model),
            ..ProviderConfig::default()
        };
        let provider = create_provider(config);
        match AgentBuilder::new()
            .main_provider(provider)
            .with_auto_approve_read_only(true)
            .build(tx)
        {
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

        self.agent_rx = Some(rx);
        self.scroll_to_bottom();
    }

    /// Process a single AgentMessage and update TUI state accordingly.
    fn handle_agent_message(&mut self, msg: AgentMessage) {
        match msg {
            AgentMessage::ThinkingChunk(content) => {
                if let Some(ref mut stream) = self.streaming_response {
                    stream.thinking.push_str(&content);
                }
            }
            AgentMessage::ResponseChunk(content) => {
                if let Some(ref mut stream) = self.streaming_response {
                    stream.content.push_str(&content);
                }
            }
            AgentMessage::ToolRequest { tool_id, tool_name, args, requires_approval } => {
                let needs_approval = if self.session_approved.contains(&tool_name) {
                    false
                } else {
                    match self.mode.as_str() {
                        "auto" => false,
                        "plan" => matches!(tool_name.as_str(), "edit_file" | "write_file" | "bash"),
                        _ => {
                            if let Some(perms) = &self.permissions {
                                let tt = ToolType::from_name(&tool_name).unwrap_or(ToolType::Bash);
                                perms.should_approve(&tt, &args)
                            } else {
                                requires_approval
                            }
                        }
                    }
                };

                if let Some(ref mut stream) = self.streaming_response {
                    stream.tool_results.push(ToolExecution {
                        id: tool_id.clone(),
                        tool_name: tool_name.clone(),
                        args: args.clone(),
                        status: if needs_approval { ToolStatus::AwaitingApproval } else { ToolStatus::Running { percent: 0, elapsed_ms: 0 } },
                        result: None,
                    });
                }

                if needs_approval {
                    self.pending_approvals.push(PendingApproval { id: tool_id, tool_name, args });
                    self.status = AppStatus::WaitingApproval;
                    self.approval_selected = 0;
                    self.deny_input = None;
                    self.deny_input_cursor = 0;
                }
            }
            AgentMessage::ToolProgress { tool_id, percent, .. } => {
                if let Some(ref mut stream) = self.streaming_response {
                    if let Some(tool) = stream.tool_results.iter_mut().find(|t| t.id == tool_id) {
                        let elapsed = match &tool.status {
                            ToolStatus::Running { elapsed_ms, .. } => *elapsed_ms,
                            _ => 0,
                        };
                        tool.status = ToolStatus::Running { percent, elapsed_ms: elapsed };
                    }
                }
            }
            AgentMessage::ToolCompleted { tool_id, result } => {
                if self.denied_tool_ids.contains(&tool_id) {
                    return;
                }
                let status = if result.success {
                    ToolStatus::Success { duration_ms: 0 }
                } else {
                    ToolStatus::Error { message: result.error.clone().unwrap_or_default() }
                };
                if let Some(ref mut stream) = self.streaming_response {
                    if let Some(tool) = stream.tool_results.iter_mut().find(|t| t.id == tool_id) {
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
                }
            }
            AgentMessage::ResponseComplete { .. } => {
                self.agent_rx = None;
                self.finalize_streaming_message();
                self.status = AppStatus::Ready;
                if let Some(queued) = self.queued_messages.pop_front() {
                    self.input = queued;
                    self.input_cursor = self.input.len();
                    self.pending_submit = true;
                }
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
        if let Some(stream) = self.streaming_response.take() {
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
                thinking: if stream.thinking.is_empty() { None } else { Some(stream.thinking) },
                tools: stream.tool_results,
                timestamp: chrono::Local::now().into(),
            });
        }
        self.scroll_to_bottom();
        self.save_history();
    }

    fn handle_command(&mut self, cmd: &str) {
        let parts: Vec<&str> = cmd.split_whitespace().collect();
        let command = parts.first().copied().unwrap_or("");

        match command {
            "/clear" | "/c" => {
                self.messages.clear();
                self.queued_messages.clear();
                // Wipe the history file so the next launch starts fresh too
                if let Some(dir) = Self::project_config_dir() {
                    let _ = std::fs::remove_file(dir.join("history.json"));
                }
                self.scroll_offset = 0;
                self.add_welcome_message();
            }
            "/mode" | "/m" => {
                let msg = match parts.get(1) {
                    Some(&"plan") | Some(&"auto") | Some(&"question") => {
                        let icons = [("plan","📋 lecturas automáticas, edits con confirmación"),
                                     ("auto","⚡ todo automático"),
                                     ("question","❓ según tool_permissions")];
                        let new_mode = parts[1];
                        self.mode = new_mode.to_string();
                        let desc = icons.iter().find(|(n,_)| *n == new_mode).map(|(_,d)| *d).unwrap_or("");
                        format!("Modo activado: {}  —  {}", new_mode, desc)
                    }
                    Some(other) => format!("Modo '{}' inválido. Opciones: plan | auto | question", other),
                    None        => format!("Modo actual: {}. Opciones: /mode plan | /mode auto | /mode question", self.mode),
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
            "/help" | "/h" | "/?" => {
                self.messages.push(ChatMessage {
                    id: uuid::Uuid::new_v4().to_string(),
                    role: MessageRole::System,
                    content: format!(
                        "Comandos:\n\
                         /clear /c      — Limpiar chat\n\
                         /mode <modo>   — Cambiar modo (actual: {})\n\
                         /thinking /t   — Toggle pensamiento\n\
                         /help /h /?    — Este mensaje\n\n\
                         Modos:\n\
                         plan           — Solo lectura automática, edits con confirmación\n\
                         auto           — Todo automático\n\
                         question       — Según tool_permissions.json\n\n\
                         Atajos:\n\
                         Ctrl+C         — Salir\n\
                         Esc            — Cerrar modal / menu / cancelar approval\n\
                         ↑↓             — Navegar menu\n\
                         1/2/3          — Aprobar / Aprobar sesión / Denegar tool", self.mode),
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

    fn scroll_up(&mut self) {
        if self.modal.is_some() {
            self.modal_scroll = self.modal_scroll.saturating_sub(3);
        } else {
            self.scroll_offset = self.scroll_offset.saturating_sub(3);
        }
    }

    fn scroll_down(&mut self) {
        if self.modal.is_some() {
            self.modal_scroll = self.modal_scroll.saturating_add(3);
        } else {
            self.scroll_offset = self.scroll_offset.saturating_add(3);
        }
    }

}

/// Previous UTF-8 char boundary (for Left arrow / Backspace on multi-byte input).
fn prev_char_boundary(s: &str, cursor: usize) -> usize {
    if cursor == 0 { return 0; }
    let mut idx = cursor.saturating_sub(1);
    while idx > 0 && !s.is_char_boundary(idx) { idx -= 1; }
    idx
}

/// Next UTF-8 char boundary (for Right arrow on multi-byte input).
fn next_char_boundary(s: &str, cursor: usize) -> usize {
    if cursor >= s.len() { return s.len(); }
    let mut idx = cursor + 1;
    while idx < s.len() && !s.is_char_boundary(idx) { idx += 1; }
    idx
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
    left.push(DiffLine { line_number: Some(1), content: "use std::env;".into(), diff_type: DiffType::Context });
    right.push(DiffLine { line_number: Some(1), content: "use std::env;".into(), diff_type: DiffType::Context });
    
    left.push(DiffLine { line_number: Some(2), content: "".into(), diff_type: DiffType::Context });
    right.push(DiffLine { line_number: Some(2), content: "use anyhow::Result;".into(), diff_type: DiffType::Added });

    left.push(DiffLine { line_number: Some(3), content: "fn main() {".into(), diff_type: DiffType::Context });
    right.push(DiffLine { line_number: Some(3), content: "fn main() -> Result<()> {".into(), diff_type: DiffType::Added });

    left.push(DiffLine { line_number: Some(4), content: "    println!(\"Hello\");".into(), diff_type: DiffType::Removed });
    right.push(DiffLine { line_number: None, content: "".into(), diff_type: DiffType::Context });

    left.push(DiffLine { line_number: None, content: "".into(), diff_type: DiffType::Context });
    right.push(DiffLine { line_number: Some(4), content: "    println!(\"Hello World\");".into(), diff_type: DiffType::Added });

    left.push(DiffLine { line_number: Some(5), content: "}".into(), diff_type: DiffType::Context });
    right.push(DiffLine { line_number: Some(5), content: "    Ok(())".into(), diff_type: DiffType::Added });
    
    left.push(DiffLine { line_number: None, content: "".into(), diff_type: DiffType::Context });
    right.push(DiffLine { line_number: Some(6), content: "}".into(), diff_type: DiffType::Added });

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
            if elapsed > Duration::from_millis(3000) || (elapsed > Duration::from_millis(1500) && anim_done) {
                app.startup_complete = true;
                if app.messages.is_empty() {
                    app.add_welcome_message();
                } else {
                    app.status = if App::llm_from_env().is_ok() {
                        AppStatus::Ready
                    } else {
                        AppStatus::Error(
                            "Crea ~/.blazer/tui.toml o codex-server.toml con [llm] base_url + model_name".to_string(),
                        )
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
                0 => { app.approve_pending_tool().await; }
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

        // Auto-submit queued message (set by MessageComplete drain)
        if app.pending_submit {
            app.pending_submit = false;
            app.handle_submit().await;
        }

        terminal.draw(|f| ui(f, &mut app))?;

        if event::poll(Duration::from_millis(50))? {
            match event::read()? {
                Event::Key(key) if key.kind == KeyEventKind::Press => {
                    match (key.code, key.modifiers) {
                        (KeyCode::Char('c'), KeyModifiers::CONTROL) => {
                            if app.exit_prompt_until.map_or(false, |t| Instant::now() < t) {
                                return Ok(()); // second Ctrl+C within window → exit
                            }
                            // First Ctrl+C → open 2-second confirmation window
                            app.exit_prompt_until = Some(Instant::now() + Duration::from_secs(2));
                        }
                        (KeyCode::Esc, _) => {
                            if app.modal.is_some() {
                                app.close_modal();
                            } else if app.mention_popup_selected.is_some() {
                                app.mention_popup_selected = None;
                            } else if app.command_menu_selected.is_some() {
                                app.command_menu_selected = None;
                                app.input.clear();
                                app.input_cursor = 0;
                            } else if app.deny_input.is_some() {
                                // Cancel deny input → go back to option selection
                                app.deny_input = None;
                            } else if !app.pending_approvals.is_empty() {
                                app.deny_pending_tool();
                            } else {
                                app.input.clear();
                                app.input_cursor = 0;
                            }
                        }
                        (KeyCode::Enter, KeyModifiers::NONE) => {
                            if app.modal.is_none() && app.startup_complete {
                                if app.mention_popup_selected.is_some() {
                                    app.accept_mention();
                                } else if let Some(selected) = app.command_menu_selected {
                                    let filtered = app.filtered_commands();
                                    if let Some(&cmd_idx) = filtered.get(selected) {
                                        let cmd_name = COMMANDS[cmd_idx].0;
                                        app.handle_command(&format!("/{}", cmd_name));
                                    }
                                    app.input.clear();
                                    app.input_cursor = 0;
                                    app.command_menu_selected = None;
                                } else if !app.pending_approvals.is_empty() {
                                    if app.deny_input.is_some() {
                                        // Submit deny with optional reason
                                        let reason = app.deny_input.take().unwrap_or_default();
                                        app.deny_input_cursor = 0;
                                        app.deny_pending_tool();
                                        if !reason.is_empty() {
                                            app.queued_messages.push_front(
                                                format!("No uses esa herramienta. {}", reason)
                                            );
                                        }
                                    } else {
                                        match app.approval_selected {
                                            0 => { app.approve_pending_tool().await; }
                                            1 => {
                                                if let Some(a) = app.pending_approvals.first() {
                                                    app.session_approved.insert(a.tool_name.clone());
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
                                app.input.insert(app.input_cursor, c);
                                app.input_cursor += c.len_utf8();
                                // Open / update command menu
                                if app.input.starts_with('/') {
                                    let filtered = app.filtered_commands();
                                    if filtered.is_empty() {
                                        app.command_menu_selected = None;
                                    } else if app.command_menu_selected.is_none() {
                                        app.command_menu_selected = Some(0);
                                    } else {
                                        let sel = app.command_menu_selected.unwrap();
                                        if sel >= filtered.len() {
                                            app.command_menu_selected = Some(filtered.len() - 1);
                                        }
                                    }
                                } else {
                                    app.command_menu_selected = None;
                                }
                                // Open / update @ mention popup
                                if c == '@' && app.command_menu_selected.is_none() {
                                    app.build_file_index();
                                    let mentions = app.filtered_mentions();
                                    app.mention_popup_selected = if mentions.is_empty() { None } else { Some(0) };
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
                                                app.mention_popup_selected = Some(mentions.len() - 1);
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        (KeyCode::Backspace, _) => {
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
                            if app.modal.is_none() && app.input_cursor > 0 {
                                let new_cur = prev_char_boundary(&app.input, app.input_cursor);
                                app.input.remove(new_cur);
                                app.input_cursor = new_cur;
                                if !app.input.starts_with('/') {
                                    app.command_menu_selected = None;
                                } else {
                                    let filtered = app.filtered_commands();
                                    if filtered.is_empty() {
                                        app.command_menu_selected = None;
                                    } else {
                                        let sel = app.command_menu_selected.unwrap_or(0);
                                        if sel >= filtered.len() {
                                            app.command_menu_selected = Some(filtered.len() - 1);
                                        }
                                    }
                                }
                                // Update mention popup on backspace
                                if app.mention_popup_selected.is_some() {
                                    let before = &app.input[..app.input_cursor];
                                    if !before.contains('@') || app.filtered_mentions().is_empty() {
                                        app.mention_popup_selected = None;
                                    }
                                }
                            }
                        }
                        (KeyCode::Left, KeyModifiers::NONE) => {
                            if app.modal.is_none() {
                                app.input_cursor = prev_char_boundary(&app.input, app.input_cursor);
                            }
                        }
                        (KeyCode::Tab, _) => {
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
                                    app.input_cursor = next_char_boundary(&app.input, app.input_cursor);
                                }
                            }
                        }
                        (KeyCode::Up, _) | (KeyCode::PageUp, _) => {
                            if app.mention_popup_selected.is_some() {
                                let mentions = app.filtered_mentions();
                                if !mentions.is_empty() {
                                    let cur = app.mention_popup_selected.unwrap_or(0);
                                    app.mention_popup_selected = Some(if cur == 0 { mentions.len() - 1 } else { cur - 1 });
                                }
                            } else if app.command_menu_selected.is_some() {
                                let filtered = app.filtered_commands();
                                if !filtered.is_empty() {
                                    let cur = app.command_menu_selected.unwrap_or(0);
                                    app.command_menu_selected = Some(if cur == 0 { filtered.len() - 1 } else { cur - 1 });
                                }
                            } else if !app.pending_approvals.is_empty() && app.deny_input.is_none() {
                                // Navigate approval options
                                app.approval_selected = if app.approval_selected == 0 { 2 } else { app.approval_selected - 1 };
                            } else {
                                app.scroll_up();
                            }
                        }
                        (KeyCode::Down, _) | (KeyCode::PageDown, _) => {
                            if app.mention_popup_selected.is_some() {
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
                            } else if !app.pending_approvals.is_empty() && app.deny_input.is_none() {
                                // Navigate approval options
                                app.approval_selected = (app.approval_selected + 1) % 3;
                            } else {
                                app.scroll_down();
                            }
                        }
                        _ => {}
                    }
                }
                Event::Mouse(mouse) => {
                    match mouse.kind {
                        MouseEventKind::ScrollUp => app.scroll_up(),
                        MouseEventKind::ScrollDown => app.scroll_down(),
                        MouseEventKind::Down(crossterm::event::MouseButton::Left) => {
                            if app.modal.is_some() {
                                app.close_modal();
                            } else {
                                app.handle_click(mouse.column, mouse.row);
                            }
                        }
                        _ => {}
                    }
                }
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

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(2),
            Constraint::Min(0),
            Constraint::Length(4),
            Constraint::Length(1),
        ])
        .split(f.size());

    render_top_bar(f, chunks[0], app, &theme);
    render_chat_area(f, chunks[1], app, &theme);
    render_input_area(f, chunks[2], app, &theme);
    render_status_bar(f, chunks[3], app, &theme);

    // Popups (above input, below modal)
    render_command_menu(f, chunks[2], app, &theme);
    render_mention_popup(f, chunks[2], app, &theme);

    // Render modal on top if open
    if let Some(modal) = &app.modal {
        render_tool_modal(f, app, modal, &theme);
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
    let speed   = ((col_seed % 3) + 2) as u64;          // 2-4
    let phase   = (col_seed >> 8) % (height as u64 + 20);
    let cycle   = height as u64 + 14;
    let head    = (frame * speed / 4 + phase) % cycle;
    let y64     = y as u64;

    if head >= height as u64 { return 0; }
    if y64 == head {
        255
    } else if y64 < head {
        let dist = head - y64;
        if dist <= 8 { ((8 - dist) * 28 + 20).min(255) as u8 } else { 0 }
    } else {
        0
    }
}

fn splash_rain_color(b: u8, bg: Color) -> Color {
    if b >= 220      { Color::White }
    else if b >= 140 { Color::Rgb(b / 5, b, b / 4) }
    else if b > 0    { Color::Rgb(0, b.max(35), 20) }
    else             { bg }
}

fn render_startup(f: &mut ratatui::Frame, app: &App, theme: &Theme) {
    let area = f.size();
    let frame = app.frame_count;
    let bg    = theme.bg_darker;

    // Build logo char grid
    let logo_chars: Vec<Vec<char>> = BLAZER_LOGO.iter()
        .map(|l| l.chars().collect())
        .collect();
    let logo_width  = logo_chars.iter().map(|l| l.len()).max().unwrap_or(0);
    let logo_height = logo_chars.len();

    // Center the logo (slightly above center to leave room for subtitle)
    let logo_x0 = (area.width  as usize).saturating_sub(logo_width)      / 2;
    let logo_y0 = (area.height as usize).saturating_sub(logo_height + 5) / 2;

    // Crystallisation sweep: left-to-right column unlock
    //   frame 0-13  → pure rain (~650 ms at 50 ms/frame)
    //   frame 14-38 → sweep, each column locks in sequentially
    //   frame 38+   → fully formed
    const SWEEP_START: u64 = 14;
    const SWEEP_END:   u64 = 38;

    // Build every row as a Line of styled Spans, then render one Paragraph
    let mut all_lines: Vec<Line> = Vec::with_capacity(area.height as usize);

    for row in 0..area.height as usize {
        let in_logo_y  = row >= logo_y0 && row < logo_y0 + logo_height;
        let logo_row   = row.wrapping_sub(logo_y0);

        let mut spans: Vec<Span> = Vec::with_capacity(area.width as usize);

        for col in 0..area.width as usize {
            let in_logo = in_logo_y
                && col >= logo_x0
                && col < logo_x0 + logo_width;

            let (ch, fg) = if in_logo {
                let lc         = col - logo_x0;
                let logo_char  = logo_chars[logo_row].get(lc).copied().unwrap_or(' ');
                let lock_frame = SWEEP_START
                    + (lc as u64 * (SWEEP_END - SWEEP_START))
                        / logo_width.max(1) as u64;

                if frame >= lock_frame {
                    // Locked in — brief white flash, then primary colour
                    let age   = frame - lock_frame;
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
                    let b  = splash_rain_brightness(col as u16, row as u16, frame, area.height);
                    (rc, splash_rain_color(b, bg))
                }
            } else {
                // Background rain
                let b = splash_rain_brightness(col as u16, row as u16, frame, area.height);
                if b > 0 {
                    (splash_rain_char(col as u16, row as u16, frame), splash_rain_color(b, bg))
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
            let spin = ["⠋","⠙","⠹","⠸","⠼","⠴","⠦","⠧","⠇","⠏"][(frame / 3) as usize % 10];
            f.render_widget(
                Paragraph::new(format!("{} Iniciando...", spin))
                    .style(Style::default().fg(theme.fg_dim))
                    .alignment(Alignment::Center),
                Rect::new(0, spinner_y, area.width, 1),
            );
        }
    }
}

fn render_top_bar(f: &mut ratatui::Frame, area: Rect, app: &App, theme: &Theme) {
    let session_name = app.session.as_ref().map(|s| s.name.as_str()).unwrap_or("Sin sesion");
    let time_str = chrono::Local::now().format("%H:%M").to_string();

    let title = Line::from(vec![
        Span::styled(" BLAZER ", Style::default().fg(theme.bg).bg(theme.primary).add_modifier(Modifier::BOLD)),
        Span::raw("  "),
        Span::styled(session_name, Style::default().fg(theme.fg)),
        Span::raw("  "),
        Span::styled(match app.mode.as_str() {
            "auto"     => "⚡ auto",
            "plan"     => "📋 plan",
            "question" => "❓ question",
            _          => &app.mode,
        }, Style::default().fg(match app.mode.as_str() {
            "auto"     => theme.success,
            "plan"     => theme.accent,
            _          => theme.warning,
        })),
        Span::raw("  "),
        Span::styled(&time_str, Style::default().fg(theme.fg_dim)),
    ]);

    f.render_widget(
        Paragraph::new(title).block(Block::default().borders(Borders::BOTTOM).border_style(Style::default().fg(theme.bg_alt))),
        area,
    );
}

/// How many terminal rows a ratatui Line actually occupies (accounting for wrapping).
/// Used to keep `current_y` aligned with real screen positions for click regions.
fn visual_height_of(line: &Line, width: usize) -> u16 {
    let len: usize = line.spans.iter().map(|s| s.content.chars().count()).sum();
    if len == 0 || width == 0 { 1 } else { ((len + width - 1) / width).max(1) as u16 }
}

fn render_chat_area(f: &mut ratatui::Frame, area: Rect, app: &mut App, theme: &Theme) {
    app.chat_area = Some(area);
    app.clickable_regions.clear();

    let inner = Block::default()
        .borders(Borders::LEFT | Borders::RIGHT)
        .border_style(Style::default().fg(theme.bg_alt))
        .inner(area);

    f.render_widget(
        Block::default().borders(Borders::LEFT | Borders::RIGHT).border_style(Style::default().fg(theme.bg_alt)),
        area,
    );

    let mut lines: Vec<Line> = Vec::new();
    let mut current_y: u16 = 0;

    for msg in &app.messages {
        // Separator between messages
        if !lines.is_empty() {
            lines.push(Line::from(Span::styled(
                "─".repeat(inner.width as usize),
                Style::default().fg(theme.bg_alt),
            )));
            current_y += 1;
        }

        let is_user      = matches!(msg.role, MessageRole::User);
        let is_assistant = matches!(msg.role, MessageRole::Assistant);

        let timestamp = chrono::DateTime::<chrono::Local>::from(msg.timestamp).format("%H:%M").to_string();

        // Header line — different layout per role
        let header = match msg.role {
            MessageRole::User => Line::from(vec![
                Span::styled("▶ ", Style::default().fg(theme.primary)),
                Span::styled("You", Style::default().fg(theme.primary).add_modifier(Modifier::BOLD)),
                Span::styled(format!("  {}", timestamp), Style::default().fg(theme.fg_dim)),
            ]),
            MessageRole::Assistant => Line::from(vec![
                Span::styled("◆ ", Style::default().fg(theme.accent)),
                Span::styled("Blazer", Style::default().fg(theme.accent).add_modifier(Modifier::BOLD)),
                Span::styled(format!("  {}", timestamp), Style::default().fg(theme.fg_dim)),
            ]),
            MessageRole::System => Line::from(vec![
                Span::styled(format!("· System  {}", timestamp), Style::default().fg(theme.fg_dim)),
            ]),
        };
        lines.push(header);
        current_y += 1;

        // Thinking (collapsible) - only add clickable region if visible on screen
        if app.show_thinking {
            if let Some(thinking) = &msg.thinking {
                let is_collapsed = app.collapsed_thinking.contains(&msg.id);
                let arrow = if is_collapsed { "▶" } else { "▼" };
                let text = if is_collapsed {
                    format!("{} Thinking...", arrow)
                } else {
                    format!("{} {}", arrow, thinking.chars().take(80).collect::<String>())
                };

                let screen_y = current_y as i32 - app.scroll_offset as i32;
                if screen_y >= 0 && (screen_y as u16) < inner.height {
                    app.clickable_regions.push(ClickableRegion {
                        rect: Rect::new(inner.x, inner.y + screen_y as u16, inner.width, 1),
                        action: ClickAction::ToggleThinking(msg.id.clone()),
                    });
                }

                let thinking_line = Line::from(Span::styled(text, Style::default().fg(theme.thinking_text).add_modifier(Modifier::ITALIC)));
                current_y += visual_height_of(&thinking_line, inner.width as usize);
                lines.push(thinking_line);
            }
        }

        // Tools
        for tool in &msg.tools {
            let is_collapsed = app.collapsed_tools.contains(&tool.id);
            let path = tool.args.get("path").and_then(|v| v.as_str()).unwrap_or("");
            let is_read_only = tool.tool_name == "read_file";
            let tool_icon_str = ToolType::from_name(&tool.tool_name)
                .map(|tt| tt.icon().to_string())
                .unwrap_or_else(|| "⚙".to_string());

            let (status_icon, status_color) = match &tool.status {
                ToolStatus::Success { .. }      => ("✓", theme.success),
                ToolStatus::Error { .. }        => ("✗", theme.error),
                ToolStatus::Running { .. }      => ("◐", theme.warning),
                ToolStatus::AwaitingApproval    => ("?", theme.warning),
                ToolStatus::Rejected            => ("✕", theme.error),
                ToolStatus::Pending             => ("○", theme.fg_dim),
            };

            // Build tool header based on type
            let mut header_spans: Vec<Span> = vec![
                Span::styled(format!("{} ", tool_icon_str), Style::default().fg(status_color)),
                Span::styled(tool.tool_name.clone(), Style::default().fg(theme.fg).add_modifier(Modifier::BOLD)),
                Span::raw(" "),
                Span::styled(path, Style::default().fg(theme.fg_dim)),
                Span::raw("  "),
                Span::styled(status_icon, Style::default().fg(status_color)),
            ];

            if is_read_only {
                // ReadFile: no toggle, no diff - just shows inline content always
            } else {
                // Other tools: toggle arrow + [diff] button
                let arrow = if is_collapsed { "▶" } else { "▼" };
                header_spans.insert(0, Span::styled(format!("{} ", arrow), Style::default().fg(status_color)));
                header_spans.push(Span::styled("  [diff]", Style::default().fg(theme.accent)));
            }

            // Calculate exact char offset where "[diff]" starts (all spans except the last "  [diff]")
            let diff_x_offset: u16 = if !is_read_only {
                header_spans[..header_spans.len() - 1]
                    .iter()
                    .map(|s| s.content.chars().count() as u16)
                    .sum::<u16>()
                    + 2  // the "  " before "[diff]"
            } else { 0 };

            let tool_line = Line::from(header_spans);

            // Clickable regions at actual character positions (not hardcoded to right edge)
            let screen_y = current_y as i32 - app.scroll_offset as i32;
            if screen_y >= 0 && (screen_y as u16) < inner.height {
                if !is_read_only {
                    // Toggle region: everything before "  [diff]"
                    let toggle_width = diff_x_offset.saturating_sub(2);
                    app.clickable_regions.push(ClickableRegion {
                        rect: Rect::new(inner.x, inner.y + screen_y as u16, toggle_width.max(10), 1),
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
                // ReadFile: always show content inline (no toggle)
                if let Some(result) = &tool.result {
                    for line in result.output.lines() {
                        let l = Line::from(vec![
                            Span::styled("  │ ", Style::default().fg(theme.bg_alt)),
                            Span::styled(line, Style::default().fg(theme.fg_dim)),
                        ]);
                        current_y += visual_height_of(&l, inner.width as usize);
                        lines.push(l);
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
                                '+' => (theme.diff_added,   "+ "),
                                '-' => (theme.diff_removed, "- "),
                                _   => (theme.fg_dim,       "  "),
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
                            Span::styled("click [diff] para ver completo →", Style::default().fg(theme.fg_dim).add_modifier(Modifier::ITALIC)),
                        ]);
                        current_y += visual_height_of(&hint_line, inner.width as usize);
                        lines.push(hint_line);
                    } else if matches!(tool.status, ToolStatus::AwaitingApproval) {
                        // Show summary of proposed edits from args
                        if let Some(edits) = tool.args.get("edits").and_then(|v| v.as_array()) {
                            let summary_line = Line::from(vec![
                                Span::styled("  │ ", Style::default().fg(theme.bg_alt)),
                                Span::styled(format!("{} cambio(s) propuestos ↓", edits.len()), Style::default().fg(theme.warning)),
                            ]);
                            current_y += visual_height_of(&summary_line, inner.width as usize);
                            lines.push(summary_line);
                            for edit in edits.iter().take(3) {
                                let start = edit.get("start_line").and_then(|v| v.as_i64()).unwrap_or(0);
                                if let Some(new_content) = edit.get("new_content").and_then(|v| v.as_str()) {
                                    for new_line in new_content.lines().take(2) {
                                        let el = Line::from(vec![
                                            Span::styled("  │ ", Style::default().fg(theme.bg_alt)),
                                            Span::styled(format!("L{} + ", start), Style::default().fg(theme.diff_added)),
                                            Span::styled(new_line, Style::default().fg(theme.diff_added)),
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
                    let output_preview: Vec<&str> = result.output.lines().take(5).collect();
                    for line in &output_preview {
                        let l = Line::from(vec![
                            Span::styled("  │ ", Style::default().fg(theme.bg_alt)),
                            Span::styled(*line, Style::default().fg(theme.fg_dim)),
                        ]);
                        current_y += visual_height_of(&l, inner.width as usize);
                        lines.push(l);
                    }
                    if result.output.lines().count() > 5 {
                        let l = Line::from(vec![
                            Span::styled("  │ ", Style::default().fg(theme.bg_alt)),
                            Span::styled("...", Style::default().fg(theme.fg_dim)),
                        ]);
                        current_y += visual_height_of(&l, inner.width as usize);
                        lines.push(l);
                    }
                }
            }
        }

        // Message content — left bar for AI, indent for user.
        // AI lines are pre-split at (width-2) chars so ▌ appears on every terminal row.
        // Basic markdown: ``` fences are rendered as visual separators instead of raw text.
        let mut in_code_block = false;
        for raw_line in msg.content.lines() {
            // Toggle and render markdown code fences
            if raw_line.starts_with("```") {
                in_code_block = !in_code_block;
                if is_assistant {
                    let lang = raw_line.trim_start_matches('`').trim();
                    let fence = if in_code_block {
                        if lang.is_empty() { "── code ──────────────────────".to_string() }
                        else { format!("── {} ──────────────────────", lang) }
                    } else {
                        "──────────────────────────────".to_string()
                    };
                    lines.push(Line::from(vec![
                        Span::styled("▌ ", Style::default().fg(theme.accent)),
                        Span::styled(fence, Style::default().fg(theme.fg_dim)),
                    ]));
                    current_y += 1;
                }
                continue;
            }

            let text_fg = if in_code_block { theme.fg_dim } else { theme.fg };

            if is_assistant {
                // Pre-split so ▌ appears on every visual row
                let available = (inner.width as usize).saturating_sub(2).max(1);
                let chars: Vec<char> = raw_line.chars().collect();
                if chars.is_empty() {
                    lines.push(Line::from(Span::styled("▌ ", Style::default().fg(theme.accent))));
                    current_y += 1;
                } else {
                    let mut start = 0;
                    while start < chars.len() {
                        let end = (start + available).min(chars.len());
                        let chunk: String = chars[start..end].iter().collect();
                        lines.push(Line::from(vec![
                            Span::styled("▌ ", Style::default().fg(theme.accent)),
                            Span::styled(chunk, Style::default().fg(text_fg)),
                        ]));
                        current_y += 1;
                        start = end;
                    }
                }
            } else if is_user {
                let content_line = Line::from(vec![
                    Span::styled("  ", Style::default()),
                    Span::styled(raw_line, Style::default().fg(theme.fg)),
                ]);
                current_y += visual_height_of(&content_line, inner.width as usize);
                lines.push(content_line);
            } else {
                let l = Line::from(Span::styled(raw_line, Style::default().fg(theme.fg_dim)));
                current_y += visual_height_of(&l, inner.width as usize);
                lines.push(l);
            }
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
        }
        lines.push(Line::from(vec![
            Span::styled("◆ ", Style::default().fg(theme.accent)),
            Span::styled("Blazer", Style::default().fg(theme.accent).add_modifier(Modifier::BOLD)),
        ]));

        if app.show_thinking && !stream.thinking.is_empty() {
            // First line: "▼ Thinking..." header
            lines.push(Line::from(vec![
                Span::styled("▌ ", Style::default().fg(theme.accent)),
                Span::styled("▼ Thinking...", Style::default().fg(theme.thinking_text).add_modifier(Modifier::ITALIC)),
            ]));
            // Remaining thinking lines (multi-line, word-wrapped)
            let think_available = (inner.width as usize).saturating_sub(4).max(1);
            for raw in stream.thinking.lines() {
                let chars: Vec<char> = raw.chars().collect();
                if chars.is_empty() {
                    lines.push(Line::from(Span::styled("▌ ", Style::default().fg(theme.accent))));
                } else {
                    let mut start = 0;
                    while start < chars.len() {
                        let end = (start + think_available).min(chars.len());
                        let chunk: String = chars[start..end].iter().collect();
                        lines.push(Line::from(vec![
                            Span::styled("▌ ", Style::default().fg(theme.accent)),
                            Span::styled(chunk, Style::default().fg(theme.thinking_text).add_modifier(Modifier::ITALIC)),
                        ]));
                        start = end;
                    }
                }
            }
        }

        let content = &stream.content;
        let stream_available = (inner.width as usize).saturating_sub(2).max(1);

        let push_stream_lines = |lines: &mut Vec<Line>, text: &str| {
            let available = stream_available;
            let mut in_code = false;
            for raw in text.lines() {
                if raw.starts_with("```") {
                    in_code = !in_code;
                    continue;
                }
                let fg = if in_code { theme.fg_dim } else { theme.fg };
                let chars: Vec<char> = raw.chars().collect();
                if chars.is_empty() {
                    lines.push(Line::from(Span::styled("▌ ", Style::default().fg(theme.accent))));
                } else {
                    let mut start = 0;
                    while start < chars.len() {
                        let end = (start + available).min(chars.len());
                        let chunk: String = chars[start..end].iter().collect();
                        lines.push(Line::from(vec![
                            Span::styled("▌ ", Style::default().fg(theme.accent)),
                            Span::styled(chunk, Style::default().fg(fg)),
                        ]));
                        start = end;
                    }
                }
            }
        };

        if let Some(tool_start) = content.find("<tool") {
            push_stream_lines(&mut lines, &content[..tool_start]);
            lines.push(Line::from(vec![
                Span::styled("▌ ⚙ ", Style::default().fg(theme.warning)),
                Span::styled("Detectando herramienta...", Style::default().fg(theme.warning).add_modifier(Modifier::ITALIC)),
            ]));
        } else {
            push_stream_lines(&mut lines, content);
        }

        let cursor = if app.frame_count % 20 < 10 { "▌" } else { " " };
        lines.push(Line::from(Span::styled(cursor, Style::default().fg(theme.accent))));
        } // end has_content
    }

    // ── Pending approval prompt (estilo Gemini CLI) ──────────────────
    if !app.pending_approvals.is_empty() {
        let (tool_name, tool_icon, path) = {
            let a = &app.pending_approvals[0];
            let icon = ToolType::from_name(&a.tool_name).map(|t| t.icon().to_string()).unwrap_or_else(|| "⚙".to_string());
            (a.tool_name.clone(), icon, a.args.get("path").and_then(|v| v.as_str()).unwrap_or("").to_string())
        };

        lines.push(Line::from(""));
        current_y += 1;
        lines.push(Line::from(Span::styled("─".repeat(inner.width as usize), Style::default().fg(theme.warning))));
        current_y += 1;
        lines.push(Line::from(vec![
            Span::styled("  ⚠ Action Required", Style::default().fg(theme.warning).add_modifier(Modifier::BOLD)),
        ]));
        current_y += 1;
        lines.push(Line::from(vec![
            Span::styled(format!("  ? {} ", tool_icon), Style::default().fg(theme.warning)),
            Span::styled(tool_name, Style::default().fg(theme.fg).add_modifier(Modifier::BOLD)),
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
                Line::from(vec![
                    Span::styled(
                        format!("  ● {}  {:<22}", num, label),
                        Style::default().fg(theme.bg).bg(theme.success),
                    ),
                ])
            } else {
                Line::from(vec![
                    Span::styled(
                        format!("    {}  {:<22}", num, label),
                        Style::default().fg(theme.fg),
                    ),
                ])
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
            let cursor_char = if app.frame_count % 20 < 10 { "█" } else { " " };
            let before = &di[..app.deny_input_cursor];
            let after = &di[app.deny_input_cursor..];
            let input_display = format!("{}{}{}", before, cursor_char, after);
            lines.push(Line::from(vec![
                Span::styled("  ↳ ¿Por qué no? ", Style::default().fg(theme.warning)),
                Span::styled(input_display, Style::default().fg(theme.fg)),
            ]));
            current_y += 1;
            lines.push(Line::from(vec![
                Span::styled(
                    "    Enter enviar  Esc cancelar",
                    Style::default().fg(theme.fg_dim).add_modifier(Modifier::ITALIC),
                ),
            ]));
            current_y += 1;
        }

        lines.push(Line::from(vec![
            Span::styled("   Esc Cancel             ", Style::default().fg(theme.fg_dim)),
        ]));
        current_y += 1;
    }

    // Calculate actual visual lines (accounting for wrap)
    let line_width = inner.width as usize;
    let total_visual_lines: usize = lines.iter().map(|line| {
        let line_len = line.spans.iter().map(|s| s.content.chars().count()).sum::<usize>();
        if line_len == 0 { 1 } else { (line_len + line_width - 1) / line_width }
    }).sum();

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

    // ── Virtualización: solo renderizar líneas cercanas al viewport ──
    const MAX_RENDER_LINES: usize = 70;
    let (para_lines, para_scroll): (Vec<Line>, u16) = if lines.len() > MAX_RENDER_LINES {
        let mut vis_sum   = 0usize;
        let mut start_idx = 0usize;
        let mut vis_at_start = 0usize;
        let target = app.scroll_offset.saturating_sub(30);
        let mut found = false;
        for (i, line) in lines.iter().enumerate() {
            let len: usize = line.spans.iter().map(|s| s.content.chars().count()).sum();
            let vl = if len == 0 { 1 } else { (len + line_width - 1) / line_width };
            if vis_sum >= target {
                start_idx = i;
                vis_at_start = vis_sum;
                found = true;
                break;
            }
            vis_sum += vl;
        }
        if !found {
            (lines, app.scroll_offset as u16)
        } else {
            let end_idx = (start_idx + MAX_RENDER_LINES).min(lines.len());
            let ps = app.scroll_offset.saturating_sub(vis_at_start) as u16;
            (lines.into_iter().skip(start_idx).take(end_idx - start_idx).collect(), ps)
        }
    } else {
        (lines, app.scroll_offset as u16)
    };

    f.render_widget(
        Paragraph::new(para_lines)
            .wrap(Wrap { trim: false })
            .scroll((para_scroll, 0)),
        inner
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
            let thumb_pos   = if max_scroll == 0 { 0 } else {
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

    let before = &app.input[..app.input_cursor];
    let cursor_char = app.input[app.input_cursor..].chars().next().unwrap_or(' ');
    let after = if app.input_cursor < app.input.len() {
        &app.input[app.input_cursor + cursor_char.len_utf8()..]
    } else { "" };

    let cursor_visible = app.frame_count % 20 < 15;
    let cursor_style = if cursor_visible {
        Style::default().fg(theme.bg).bg(theme.primary)
    } else {
        Style::default().fg(theme.fg)
    };

    let input = Line::from(vec![
        Span::styled("> ", Style::default().fg(theme.primary)),
        Span::styled(before, Style::default().fg(theme.fg)),
        Span::styled(cursor_char.to_string(), cursor_style),
        Span::styled(after, Style::default().fg(theme.fg)),
    ]);

    f.render_widget(Paragraph::new(input), inner);
}

fn render_status_bar(f: &mut ratatui::Frame, area: Rect, app: &App, theme: &Theme) {
    // Exit confirmation takes over the whole status bar
    if app.exit_prompt_until.map_or(false, |t| Instant::now() < t) {
        f.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(
                    " ⚠  Presiona Ctrl+C de nuevo para salir  ⚠ ",
                    Style::default().fg(theme.bg).bg(theme.error).add_modifier(Modifier::BOLD),
                ),
                Span::styled("  (Esc para cancelar)", Style::default().fg(theme.fg_dim)),
            ])),
            area,
        );
        return;
    }

    let llm_status = App::llm_from_env()
        .ok()
        .map(|(ep, model)| format!("LLM: {}  {}", model, ep));

    let (icon, text, color) = match &app.status {
        AppStatus::Starting => ("◐", "Starting".to_string(), theme.warning),
        AppStatus::Ready => {
            if let Some(ref status) = llm_status {
                ("◉", status.clone(), theme.success)
            } else {
                (
                    "⚠",
                    "LLM no configurado — crea ~/.blazer/tui.toml con [llm] base_url + model_name".to_string(),
                    theme.warning,
                )
            }
        },
        AppStatus::Generating => {
            // Show context-aware status based on what tool is active (opencode pattern)
            let ctx = if let Some(ref stream) = app.streaming_response {
                if let Some(last_tool) = stream.tool_results.last() {
                    match last_tool.tool_name.as_str() {
                        "read_file"  => "Leyendo archivo...",
                        "write_file" => "Escribiendo archivo...",
                        "edit_file"  => "Editando archivo...",
                        "grep" | "glob" | "search" => "Buscando en el proyecto...",
                        "bash"       => "Ejecutando comando...",
                        "git"        => "Consultando git...",
                        _            => "Procesando...",
                    }
                } else if !stream.thinking.is_empty() {
                    "Razonando..."
                } else {
                    "Generando..."
                }
            } else {
                "Generando..."
            };
            ("◐", ctx.to_string(), theme.accent)
        }
        AppStatus::WaitingApproval => ("⚠", "Pendiente: ↑↓ navegar  Enter confirmar  1/2/3 atajo  Esc cancelar".to_string(), theme.warning),
        AppStatus::Error(m) => ("✗", m.clone(), theme.error),
        _ => ("●", "Ready".to_string(), theme.success),
    };

    // Show queued count if messages are waiting
    let queue_hint = if !app.queued_messages.is_empty() {
        format!(" │ {} en cola", app.queued_messages.len())
    } else {
        String::new()
    };

    let status = Line::from(vec![
        Span::styled(format!(" {} {} ", icon, text), Style::default().fg(color)),
        Span::styled(
            format!("│ Ctrl+C×2 salir │ Tab completa │ Click tools{}", queue_hint),
            Style::default().fg(theme.fg_dim),
        ),
    ]);

    f.render_widget(Paragraph::new(status), area);
}

/// Render the slash-command popup menu above the input area
fn render_command_menu(f: &mut ratatui::Frame, input_area: Rect, app: &mut App, theme: &Theme) {
    if app.command_menu_selected.is_none() {
        return;
    }
    let filtered = app.filtered_commands();
    if filtered.is_empty() {
        app.command_menu_selected = None;
        return;
    }

    let menu_height = (filtered.len() + 2) as u16; // items + top/bottom border
    let menu_width  = 46u16.min(input_area.width);
    let menu_y      = input_area.y.saturating_sub(menu_height);
    let menu_area   = Rect::new(input_area.x, menu_y, menu_width, menu_height);

    f.render_widget(Clear, menu_area);

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(theme.primary))
        .title(Span::styled(" Comandos ", Style::default().fg(theme.primary).add_modifier(Modifier::BOLD)));
    let inner = block.inner(menu_area);
    f.render_widget(block, menu_area);

    let selected = app.command_menu_selected.unwrap_or(0);
    let mut lines: Vec<Line> = Vec::new();

    for (visual_idx, &cmd_idx) in filtered.iter().enumerate() {
        let (name, short, desc) = COMMANDS[cmd_idx];
        let is_sel = visual_idx == selected;

        let (bullet, style_main, style_dim) = if is_sel {
            ("●", Style::default().fg(theme.bg).bg(theme.primary), Style::default().fg(theme.bg).bg(theme.primary))
        } else {
            ("○", Style::default().fg(theme.fg), Style::default().fg(theme.fg_dim))
        };

        lines.push(Line::from(vec![
            Span::styled(format!(" {} ", bullet),   style_main.clone()),
            Span::styled(format!("/{}", name),      style_main.clone().add_modifier(Modifier::BOLD)),
            Span::styled(format!(" /{} ", short),   style_dim),
            Span::styled(desc,                      style_main),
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
    let menu_width  = 52u16.min(input_area.width);
    let menu_y      = input_area.y.saturating_sub(menu_height);
    let menu_area   = Rect::new(input_area.x, menu_y, menu_width, menu_height);

    f.render_widget(Clear, menu_area);

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(theme.accent))
        .title(Span::styled(" @ Archivo ", Style::default().fg(theme.accent).add_modifier(Modifier::BOLD)));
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

/// Render tool modal with diff view
fn render_tool_modal(f: &mut ratatui::Frame, app: &App, modal: &ToolModal, theme: &Theme) {
    let area = f.size();

    // Modal size: 80% of screen, centered
    let modal_width = (area.width as f32 * 0.85) as u16;
    let modal_height = (area.height as f32 * 0.8) as u16;
    let modal_x = (area.width - modal_width) / 2;
    let modal_y = (area.height - modal_height) / 2;
    let modal_area = Rect::new(modal_x, modal_y, modal_width, modal_height);

    // Clear background
    f.render_widget(Clear, modal_area);

    // Modal border
    let title = format!(" {} {} ", modal.tool_icon, modal.tool_name);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(theme.primary))
        .title(Span::styled(title, Style::default().fg(theme.primary).add_modifier(Modifier::BOLD)))
        .title_alignment(Alignment::Left)
        .style(Style::default().bg(theme.bg));

    let inner = block.inner(modal_area);
    f.render_widget(block, modal_area);

    // Header: file path and status
    let header_area = Rect::new(inner.x, inner.y, inner.width, 2);
    let header = vec![
        Line::from(vec![
            Span::styled("File: ", Style::default().fg(theme.fg_dim)),
            Span::styled(&modal.file_path, Style::default().fg(theme.fg)),
            Span::raw("    "),
            Span::styled(&modal.status, Style::default().fg(theme.success)),
            Span::raw("  "),
            Span::styled(&modal.duration, Style::default().fg(theme.fg_dim)),
        ]),
        Line::from(Span::styled("─".repeat(inner.width as usize), Style::default().fg(theme.bg_alt))),
    ];
    f.render_widget(Paragraph::new(header), header_area);

    // Content area
    let content_area = Rect::new(inner.x, inner.y + 2, inner.width, inner.height.saturating_sub(3));

    if modal.is_diff && !modal.is_creation {
        // Side-by-side diff
        let diff_chunks = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([
                Constraint::Percentage(50),
                Constraint::Percentage(50),
            ])
            .split(content_area);

        // Left side (Old)
        render_diff_column(f, diff_chunks[0], &modal.left_lines, app.modal_scroll, theme, "Original");
        // Right side (New)
        render_diff_column(f, diff_chunks[1], &modal.right_lines, app.modal_scroll, theme, "Nuevo");
    } else if modal.is_creation {
        // Single column for creation (all green)
        render_diff_column(f, content_area, &modal.right_lines, app.modal_scroll, theme, "Archivo Nuevo");
    } else if !modal.output_lines.is_empty() {
        // Output view (for bash, search, etc.)
        let mut lines = Vec::new();
        for (i, line) in modal.output_lines.iter().enumerate() {
            lines.push(Line::from(vec![
                Span::styled(format!("{:4} ", i + 1), Style::default().fg(theme.fg_dim)),
                Span::styled(line, Style::default().fg(theme.fg)),
            ]));
        }
        let scroll = app.modal_scroll.min(lines.len().saturating_sub(content_area.height as usize));
        let visible: Vec<Line> = lines.into_iter().skip(scroll).take(content_area.height as usize).collect();
        f.render_widget(Paragraph::new(visible).wrap(Wrap { trim: false }), content_area);
    } else {
        // Standard code view
        let mut lines = Vec::new();
        for diff_line in &modal.diff_lines {
            let line_num = match diff_line.line_number {
                Some(n) => format!("{:4} ", n),
                None => "     ".into(),
            };
            lines.push(Line::from(vec![
                Span::styled(line_num, Style::default().fg(theme.fg_dim)),
                Span::styled(&diff_line.content, Style::default().fg(theme.fg)),
            ]));
        }
        let scroll = app.modal_scroll.min(lines.len().saturating_sub(content_area.height as usize));
        let visible: Vec<Line> = lines.into_iter().skip(scroll).take(content_area.height as usize).collect();
        f.render_widget(Paragraph::new(visible).wrap(Wrap { trim: false }), content_area);
    }

    // Footer
    let footer_area = Rect::new(inner.x, inner.y + inner.height - 1, inner.width, 1);
    f.render_widget(
        Paragraph::new(Line::from(Span::styled(
            " Esc para cerrar │ Scroll: ↑↓ o rueda",
            Style::default().fg(theme.fg_dim),
        ))).alignment(Alignment::Center),
        footer_area,
    );
}

fn render_diff_column(f: &mut ratatui::Frame, area: Rect, lines: &[DiffLine], scroll: usize, theme: &Theme, title: &str) {
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme.bg_alt))
        .title(Span::styled(format!(" {} ", title), Style::default().fg(theme.fg_dim)));
    
    let inner = block.inner(area);
    f.render_widget(block, area);

    let mut ui_lines = Vec::new();
    for diff_line in lines {
        let (prefix, line_style, num_style) = match diff_line.diff_type {
            DiffType::Added => ("+", Style::default().fg(theme.diff_added).bg(Color::Rgb(20, 40, 20)), Style::default().fg(theme.diff_added)),
            DiffType::Removed => ("-", Style::default().fg(theme.diff_removed).bg(Color::Rgb(40, 20, 20)), Style::default().fg(theme.diff_removed)),
            DiffType::Context => (" ", Style::default().fg(theme.fg), Style::default().fg(theme.fg_dim)),
            DiffType::Header => ("", Style::default().fg(theme.accent).add_modifier(Modifier::BOLD), Style::default().fg(theme.accent)),
        };

        let line_num = match diff_line.line_number {
            Some(n) => format!("{:3} ", n),
            None => "    ".into(),
        };

        ui_lines.push(Line::from(vec![
            Span::styled(line_num, num_style),
            Span::styled(format!("{} ", prefix), line_style),
            Span::styled(&diff_line.content, line_style),
        ]));
    }

    let scroll = scroll.min(ui_lines.len().saturating_sub(inner.height as usize));
    let visible: Vec<Line> = ui_lines.into_iter().skip(scroll).take(inner.height as usize).collect();
    
    f.render_widget(Paragraph::new(visible).wrap(Wrap { trim: false }), inner);
}
