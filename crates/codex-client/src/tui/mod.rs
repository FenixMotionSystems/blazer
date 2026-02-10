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
use codex_core::mock::{MockAgent, mock_tool_result};
use crate::tui::theme::Theme;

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

    // Mock agent (for offline mode)
    mock_agent: MockAgent,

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

    // LLM backend (None = pure mockup)
    llm_client: Option<crate::llm::LlmClient>,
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
    MockMode,
}

struct PendingApproval {
    id: String,
    tool: ToolType,
    args: serde_json::Value,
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
            mock_agent: MockAgent::new(),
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
            llm_client: None,
        }
    }
}

impl App {
    pub fn new() -> Self {
        let mut app = Self::default();
        app.load_permissions();
        app.load_history();
        app.llm_client = crate::llm::LlmClient::from_env();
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

    fn add_welcome_message(&mut self) {
        let llm_info = if let Some(ref llm) = self.llm_client {
            format!("[LLM: {}]", llm.model)
        } else {
            "[modo mockup]".into()
        };
        self.messages.push(ChatMessage {
            id: "welcome".into(),
            role: MessageRole::System,
            content: format!("Bienvenido a Codex!  {}\n\n\
                Modo actual: question — solicita confirmación según permissions.\n\
                Modos: /mode plan | /mode auto | /mode question\n\n\
                Prueba:\n\
                  \"hola\"            — Saludo / pregunta al LLM\n\
                  \"lee test/main.rs\" — Leer archivo real\n\
                  \"edita test/main.rs\" — Editar (pide confirmación)\n\
                  \"busca TODO\"      — Buscar (ripgrep)\n\
                  @               — Mencionar archivo\n\n\
                Comandos: /  →  abre menú", llm_info),
            thinking: None,
            tools: vec![],
            timestamp: chrono::Local::now().into(),
        });
        self.status = AppStatus::MockMode;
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
            match tool.tool {
                ToolType::EditFile => {
                    is_diff = true;
                    // Mock side-by-side diff
                    let (left, right) = generate_mock_side_by_side(&file_path);
                    left_lines = left;
                    right_lines = right;
                }
                ToolType::WriteFile => {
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
                ToolType::ReadFile => {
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

        self.modal = Some(ToolModal {
            tool_name: tool.tool.name().to_string(),
            tool_icon: tool.tool.icon().to_string(),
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

    /// Approve the first pending tool: execute and update message
    async fn approve_pending_tool(&mut self) {
        if self.pending_approvals.is_empty() { return; }
        let approval = self.pending_approvals.remove(0);
        let result = execute_tool(&approval.tool, &approval.args).await;
        let duration_ms = result.metadata.duration_ms;
        let mut result_opt = Some(result);

        for msg in self.messages.iter_mut() {
            if let Some(tool) = msg.tools.iter_mut().find(|t| t.id == approval.id) {
                tool.status = ToolStatus::Success { duration_ms };
                tool.result = result_opt.take();
                break;
            }
        }
        if self.pending_approvals.is_empty() {
            self.status = AppStatus::MockMode;
        }
        self.save_history();
    }

    /// Deny the first pending tool: mark as Rejected
    fn deny_pending_tool(&mut self) {
        if self.pending_approvals.is_empty() { return; }
        let approval = self.pending_approvals.remove(0);
        for msg in self.messages.iter_mut() {
            if let Some(tool) = msg.tools.iter_mut().find(|t| t.id == approval.id) {
                tool.status = ToolStatus::Rejected;
                break;
            }
        }
        if self.pending_approvals.is_empty() {
            self.status = AppStatus::MockMode;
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

        let user_input = self.input.clone();
        self.input.clear();
        self.input_cursor = 0;

        if user_input.starts_with('/') {
            self.handle_command(&user_input);
            return;
        }

        self.messages.push(ChatMessage::new_user(user_input.clone()));

        if self.session.is_none() {
            self.session = Some(Session::new(
                "Mock Session".into(),
                self.mode.clone(),
                ".".to_string(),
            ));
        }

        self.status = AppStatus::Generating;

        // Route: tool-trigger inputs → mock agent (generates tool calls + real execution);
        //        natural questions   → LLM if configured, else mock.
        let mut rx = if self.llm_client.is_some() && !is_tool_trigger(&user_input) {
            let history = self.build_llm_history();
            self.llm_client.as_ref().unwrap().chat(&history, 0.3, 4096)
        } else {
            let session = self.session.as_ref().unwrap();
            self.mock_agent.generate_response(&user_input, session)
        };

        self.streaming_response = Some(StreamingResponse {
            thinking: String::new(),
            content: String::new(),
            tool_results: vec![],
            partial_tool: None,
        });

        while let Some(msg) = rx.recv().await {
            match msg {
                codex_common::ServerMessage::ThinkingChunk { content } => {
                    if let Some(ref mut stream) = self.streaming_response {
                        stream.thinking.push_str(&content);
                    }
                }
                codex_common::ServerMessage::TokenChunk { content } => {
                    if let Some(ref mut stream) = self.streaming_response {
                        stream.content.push_str(&content);
                    }
                }
                codex_common::ServerMessage::RequestToolExecution { id, tool, args, .. } => {
                    let needs_approval = if self.session_approved.contains(tool.name()) {
                        false // aprobado para esta sesión
                    } else {
                        match self.mode.as_str() {
                            "auto"  => false,
                            "plan"  => matches!(tool, ToolType::EditFile | ToolType::WriteFile | ToolType::Bash),
                            _       => { // "question"
                                if let Some(perms) = &self.permissions {
                                    perms.should_approve(&tool, &args)
                                } else {
                                    true
                                }
                            }
                        }
                    };

                    if needs_approval {
                        // Add tool card visible with AwaitingApproval status
                        if let Some(ref mut stream) = self.streaming_response {
                            stream.tool_results.push(ToolExecution {
                                id: id.clone(),
                                tool: tool.clone(),
                                args: args.clone(),
                                status: ToolStatus::AwaitingApproval,
                                result: None,
                            });
                        }
                        self.pending_approvals.push(PendingApproval { id, tool, args });
                        self.status = AppStatus::WaitingApproval;
                    } else {
                        let result = execute_tool(&tool, &args).await;
                        if let Some(ref mut stream) = self.streaming_response {
                            stream.tool_results.push(ToolExecution {
                                id,
                                tool,
                                args,
                                status: ToolStatus::Success { duration_ms: result.metadata.duration_ms },
                                result: Some(result),
                            });
                        }
                    }
                }
                codex_common::ServerMessage::MessageComplete { .. } => {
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
                    self.status = AppStatus::MockMode;
                }
                _ => {}
            }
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
                self.messages.push(ChatMessage {
                    id: "cleared".into(),
                    role: MessageRole::System,
                    content: "Chat limpiado.".into(),
                    thinking: None,
                    tools: vec![],
                    timestamp: chrono::Local::now().into(),
                });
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

    /// Build conversation history for the LLM from the stored messages.
    /// Includes a system prompt and the last N exchanges.
    fn build_llm_history(&self) -> Vec<(String, String)> {
        let mut history: Vec<(String, String)> = vec![
            ("system".into(),
             "Eres un asistente de programación conciso y útil. \
              Cuando el usuario pida ver, editar o buscar archivos, sugíerele usar los comandos del TUI \
              (lee, edita, busca). Responde en español si el usuario escribe en español.".into()),
        ];
        // Last 20 messages for context
        let start = if self.messages.len() > 20 { self.messages.len() - 20 } else { 0 };
        for msg in &self.messages[start..] {
            match msg.role {
                MessageRole::User      => history.push(("user".into(), msg.content.clone())),
                MessageRole::Assistant => history.push(("assistant".into(), msg.content.clone())),
                MessageRole::System    => {} // skip
            }
        }
        history
    }
}

/// Whether the input is likely a tool-trigger (use mock agent to generate tool calls)
/// vs. a natural-language question (route to LLM if available).
fn is_tool_trigger(input: &str) -> bool {
    let lower = input.to_lowercase();
    const TRIGGERS: &[&str] = &[
        "lee ", "leer", "read ", "muestra", "show ",
        "edita", "edit ", "modifica", "cambia",
        "crea ", "escribe", "write ", "create ",
        "busca", "search", "encuentra", "find ",
        "ejecuta", "run ", "cargo ", "npm ",
        "git ", "commit", "status",
    ];
    TRIGGERS.iter().any(|t| lower.starts_with(t) || lower.contains(&format!(" {}", t.trim())))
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

/// Execute a tool: real implementation for read-only tools (ReadFile, Search, Git),
/// fallback to mock on error or for mutation tools.
async fn execute_tool(tool: &ToolType, args: &serde_json::Value) -> ToolExecutionResult {
    let start = std::time::Instant::now();
    let real_output = match tool {
        ToolType::ReadFile => codex_core::tools::file::read_file(args).await.ok(),
        ToolType::Search   => codex_core::tools::search::search(args).await.ok(),
        ToolType::Git      => codex_core::tools::bash::execute_git(args, 10).await.ok(),
        _ => None,
    };
    if let Some(output) = real_output {
        let duration_ms = start.elapsed().as_millis() as u64;
        return ToolExecutionResult {
            success: true,
            output,
            error: None,
            metadata: ToolMetadata {
                duration_ms,
                bytes_read: None,
                bytes_written: None,
                files_affected: match tool {
                    ToolType::ReadFile => vec![args.get("path").and_then(|v| v.as_str()).unwrap_or("").to_string()],
                    _ => vec![],
                },
            },
        };
    }
    mock_tool_result(tool, args)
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

        if !app.startup_complete {
            if start_time.elapsed() > Duration::from_millis(2000) {
                app.startup_complete = true;
                if app.messages.is_empty() {
                    app.add_welcome_message();
                } else {
                    app.status = AppStatus::MockMode;
                }
            } else {
                app.startup_frame = (start_time.elapsed().as_millis() / 100) as usize;
            }
        }

        terminal.draw(|f| ui(f, &mut app))?;

        if event::poll(Duration::from_millis(50))? {
            match event::read()? {
                Event::Key(key) if key.kind == KeyEventKind::Press => {
                    match (key.code, key.modifiers) {
                        (KeyCode::Char('c'), KeyModifiers::CONTROL) => {
                            return Ok(());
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
                                } else {
                                    app.handle_submit().await;
                                }
                            }
                        }
                        (KeyCode::Char(c), KeyModifiers::NONE | KeyModifiers::SHIFT) => {
                            if app.modal.is_none() && app.startup_complete {
                                // Approval keys: 1/2/3 when pending and input empty
                                if !app.pending_approvals.is_empty() && app.input.is_empty() {
                                    match c {
                                        '1' => { app.approve_pending_tool().await; continue; }
                                        '2' => {
                                            // Allow for this session
                                            if let Some(a) = app.pending_approvals.first() {
                                                app.session_approved.insert(a.tool.name().to_string());
                                            }
                                            app.approve_pending_tool().await;
                                            continue;
                                        }
                                        '3' => { app.deny_pending_tool(); continue; }
                                        _ => {}
                                    }
                                }
                                app.input.insert(app.input_cursor, c);
                                app.input_cursor += 1;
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
                            if app.modal.is_none() && app.input_cursor > 0 {
                                app.input_cursor -= 1;
                                app.input.remove(app.input_cursor);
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
                                app.input_cursor = app.input_cursor.saturating_sub(1);
                            }
                        }
                        (KeyCode::Right, KeyModifiers::NONE) => {
                            if app.modal.is_none() {
                                app.input_cursor = (app.input_cursor + 1).min(app.input.len());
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

fn render_startup(f: &mut ratatui::Frame, app: &App, theme: &Theme) {
    let area = f.size();

    let block = Block::default().style(Style::default().bg(theme.bg_darker));
    f.render_widget(block, area);

    let logo = vec![
        "  ██████╗ ██████╗ ██████╗ ███████╗██╗  ██╗",
        " ██╔════╝██╔═══██╗██╔══██╗██╔════╝╚██╗██╔╝",
        " ██║     ██║   ██║██║  ██║█████╗   ╚███╔╝ ",
        " ██║     ██║   ██║██║  ██║██╔══╝   ██╔██╗ ",
        " ╚██████╗╚██████╔╝██████╔╝███████╗██╔╝ ██╗",
        "  ╚═════╝ ╚═════╝ ╚═════╝ ╚══════╝╚═╝  ╚═╝",
    ];

    let spinner = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"][app.startup_frame % 10];
    let stages = ["Inicializando...", "Cargando...", "Conectando...", "Preparando..."];
    let stage = stages[(app.startup_frame / 5) % stages.len()];

    let center_y = area.height / 2 - 4;

    for (i, line) in logo.iter().enumerate() {
        let y = center_y + i as u16;
        if y < area.height {
            f.render_widget(
                Paragraph::new(*line)
                    .style(Style::default().fg(theme.primary))
                    .alignment(Alignment::Center),
                Rect::new(0, y, area.width, 1),
            );
        }
    }

    let status_y = center_y + logo.len() as u16 + 2;
    if status_y < area.height {
        f.render_widget(
            Paragraph::new(format!("{} {}", spinner, stage))
                .style(Style::default().fg(theme.info))
                .alignment(Alignment::Center),
            Rect::new(0, status_y, area.width, 1),
        );
    }
}

fn render_top_bar(f: &mut ratatui::Frame, area: Rect, app: &App, theme: &Theme) {
    let session_name = app.session.as_ref().map(|s| s.name.as_str()).unwrap_or("Sin sesion");
    let time_str = chrono::Local::now().format("%H:%M").to_string();

    let title = Line::from(vec![
        Span::styled(" CODEX ", Style::default().fg(theme.bg).bg(theme.primary).add_modifier(Modifier::BOLD)),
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
        if !lines.is_empty() {
            lines.push(Line::from(""));
            current_y += 1;
        }

        let (role_text, role_style) = match msg.role {
            MessageRole::User => ("You", Style::default().fg(theme.primary).add_modifier(Modifier::BOLD)),
            MessageRole::Assistant => ("Codex", Style::default().fg(theme.accent).add_modifier(Modifier::BOLD)),
            MessageRole::System => ("System", Style::default().fg(theme.fg_dim)),
        };

        let timestamp = chrono::DateTime::<chrono::Local>::from(msg.timestamp).format("%H:%M").to_string();

        lines.push(Line::from(vec![
            Span::styled(role_text, role_style),
            Span::styled(format!("  {}", timestamp), Style::default().fg(theme.fg_dim)),
        ]));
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

                lines.push(Line::from(Span::styled(text, Style::default().fg(theme.thinking_text).add_modifier(Modifier::ITALIC))));
                current_y += 1;
            }
        }

        // Tools
        for tool in &msg.tools {
            let is_collapsed = app.collapsed_tools.contains(&tool.id);
            let path = tool.args.get("path").and_then(|v| v.as_str()).unwrap_or("");
            let is_read_only = matches!(tool.tool, ToolType::ReadFile);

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
                Span::styled(format!("{} ", tool.tool.icon()), Style::default().fg(status_color)),
                Span::styled(tool.tool.name(), Style::default().fg(theme.fg).add_modifier(Modifier::BOLD)),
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
                header_spans.push(Span::styled(" [toggle]", Style::default().fg(theme.fg_dim)));
                header_spans.push(Span::raw("  "));
                header_spans.push(Span::styled("[diff]", Style::default().fg(theme.accent)));
            }

            let tool_line = Line::from(header_spans);

            // Clickable regions - adjusted for scroll offset
            let screen_y = current_y as i32 - app.scroll_offset as i32;
            if screen_y >= 0 && (screen_y as u16) < inner.height {
                if !is_read_only {
                    // Toggle region (left)
                    app.clickable_regions.push(ClickableRegion {
                        rect: Rect::new(inner.x, inner.y + screen_y as u16, inner.width.saturating_sub(10), 1),
                        action: ClickAction::ToggleTool(tool.id.clone()),
                    });
                    // Diff modal region (right "[diff]")
                    app.clickable_regions.push(ClickableRegion {
                        rect: Rect::new(inner.x + inner.width.saturating_sub(8), inner.y + screen_y as u16, 8, 1),
                        action: ClickAction::OpenToolModal(tool.clone()),
                    });
                }
            }

            lines.push(tool_line);
            current_y += 1;

            // Inline content
            if is_read_only {
                // ReadFile: always show content inline (no toggle)
                if let Some(result) = &tool.result {
                    for line in result.output.lines() {
                        lines.push(Line::from(vec![
                            Span::styled("  │ ", Style::default().fg(theme.bg_alt)),
                            Span::styled(line, Style::default().fg(theme.fg_dim)),
                        ]));
                        current_y += 1;
                    }
                }
            } else if !is_collapsed {
                if matches!(tool.tool, ToolType::EditFile) {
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
                            lines.push(Line::from(vec![
                                Span::styled("  │", Style::default().fg(theme.bg_alt)),
                                Span::styled(prefix, Style::default().fg(color)),
                                Span::styled(content.clone(), Style::default().fg(color)),
                            ]));
                            current_y += 1;
                        }
                        lines.push(Line::from(vec![
                            Span::styled("  │ ", Style::default().fg(theme.bg_alt)),
                            Span::styled("click [diff] para ver completo →", Style::default().fg(theme.fg_dim).add_modifier(Modifier::ITALIC)),
                        ]));
                        current_y += 1;
                    } else if matches!(tool.status, ToolStatus::AwaitingApproval) {
                        // Show summary of proposed edits from args
                        if let Some(edits) = tool.args.get("edits").and_then(|v| v.as_array()) {
                            lines.push(Line::from(vec![
                                Span::styled("  │ ", Style::default().fg(theme.bg_alt)),
                                Span::styled(format!("{} cambio(s) propuestos ↓", edits.len()), Style::default().fg(theme.warning)),
                            ]));
                            current_y += 1;
                            for edit in edits.iter().take(3) {
                                let start = edit.get("start_line").and_then(|v| v.as_i64()).unwrap_or(0);
                                if let Some(new_content) = edit.get("new_content").and_then(|v| v.as_str()) {
                                    for new_line in new_content.lines().take(2) {
                                        lines.push(Line::from(vec![
                                            Span::styled("  │ ", Style::default().fg(theme.bg_alt)),
                                            Span::styled(format!("L{} + ", start), Style::default().fg(theme.diff_added)),
                                            Span::styled(new_line, Style::default().fg(theme.diff_added)),
                                        ]));
                                        current_y += 1;
                                    }
                                }
                            }
                        }
                    }
                } else if let Some(result) = &tool.result {
                    // Other tools: generic output preview (Bash, Search, etc.)
                    let output_preview: Vec<&str> = result.output.lines().take(5).collect();
                    for line in &output_preview {
                        lines.push(Line::from(vec![
                            Span::styled("  │ ", Style::default().fg(theme.bg_alt)),
                            Span::styled(*line, Style::default().fg(theme.fg_dim)),
                        ]));
                        current_y += 1;
                    }
                    if result.output.lines().count() > 5 {
                        lines.push(Line::from(vec![
                            Span::styled("  │ ", Style::default().fg(theme.bg_alt)),
                            Span::styled("...", Style::default().fg(theme.fg_dim)),
                        ]));
                        current_y += 1;
                    }
                }
            }
        }

        // Message content
        for line in msg.content.lines() {
            lines.push(Line::from(Span::styled(line, Style::default().fg(theme.fg))));
            current_y += 1;
        }
    }

    // Streaming
    if let Some(stream) = &app.streaming_response {
        if !lines.is_empty() { lines.push(Line::from("")); }
        lines.push(Line::from(Span::styled("Codex", Style::default().fg(theme.accent).add_modifier(Modifier::BOLD))));

        if app.show_thinking && !stream.thinking.is_empty() {
            lines.push(Line::from(Span::styled(format!("▼ Thinking: {}", stream.thinking), Style::default().fg(theme.thinking_text))));
        }

        // Parse content for partial tools
        let content = &stream.content;
        
        // Simple search for <tool ...>...</tool>
        
        // For rendering, we'll just show what's before the first <tool if it's there
        if let Some(tool_start) = content.find("<tool") {
            let before = &content[..tool_start];
            for line in before.lines() {
                lines.push(Line::from(Span::styled(line, Style::default().fg(theme.fg))));
            }
            
            // Show a "parsing tool..." placeholder
            lines.push(Line::from(vec![
                Span::styled(" ⚙ ", Style::default().fg(theme.warning)),
                Span::styled("Detectando herramienta...", Style::default().fg(theme.warning).add_modifier(Modifier::ITALIC)),
            ]));
        } else {
            for line in content.lines() {
                lines.push(Line::from(Span::styled(line, Style::default().fg(theme.fg))));
            }
        }

        let cursor = if app.frame_count % 20 < 10 { "█" } else { " " };
        lines.push(Line::from(Span::styled(cursor, Style::default().fg(theme.primary))));
    }

    // ── Pending approval prompt (estilo Gemini CLI) ──────────────────
    if !app.pending_approvals.is_empty() {
        let (tool_name, tool_icon, path) = {
            let a = &app.pending_approvals[0];
            (a.tool.name().to_string(), a.tool.icon().to_string(), a.args.get("path").and_then(|v| v.as_str()).unwrap_or("").to_string())
        };

        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled("─".repeat(inner.width as usize), Style::default().fg(theme.warning))));
        lines.push(Line::from(vec![
            Span::styled("  ⚠ Action Required", Style::default().fg(theme.warning).add_modifier(Modifier::BOLD)),
        ]));
        lines.push(Line::from(vec![
            Span::styled(format!("  ? {} ", tool_icon), Style::default().fg(theme.warning)),
            Span::styled(tool_name, Style::default().fg(theme.fg).add_modifier(Modifier::BOLD)),
            Span::raw(" "),
            Span::styled(path, Style::default().fg(theme.fg_dim)),
        ]));
        lines.push(Line::from(vec![
            Span::styled("  ● 1  Allow once         ", Style::default().fg(theme.bg).bg(theme.success)),
        ]));
        lines.push(Line::from(vec![
            Span::styled("    2  Allow this session ", Style::default().fg(theme.fg)),
        ]));
        lines.push(Line::from(vec![
            Span::styled("    3  No, deny           ", Style::default().fg(theme.fg)),
        ]));
        lines.push(Line::from(vec![
            Span::styled("   Esc Cancel             ", Style::default().fg(theme.fg_dim)),
        ]));
    }

    // Calculate actual visual lines (accounting for wrap)
    let line_width = inner.width as usize;
    let total_visual_lines: usize = lines.iter().map(|line| {
        let line_len = line.spans.iter().map(|s| s.content.chars().count()).sum::<usize>();
        if line_len == 0 { 1 } else { (line_len + line_width - 1) / line_width }
    }).sum();

    let visible_height = inner.height as usize;
    let max_scroll = total_visual_lines.saturating_sub(visible_height);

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
    let cursor_char = app.input.chars().nth(app.input_cursor).unwrap_or(' ');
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
    let llm_status = app.llm_client.as_ref().map(|llm| format!("LLM: {}", llm.model));

    let (icon, text, color) = match &app.status {
        AppStatus::Starting => ("◐", "Starting".to_string(), theme.warning),
        AppStatus::MockMode => {
            if let Some(ref status) = llm_status {
                ("◉", status.clone(), theme.success)
            } else {
                ("◉", "Mock".to_string(), theme.info)
            }
        },
        AppStatus::Generating => ("◐", "Generating".to_string(), theme.accent),
        AppStatus::WaitingApproval => ("⚠", "Pendiente: 1 Sí  2 Siempre  3 No  Esc Cancel".to_string(), theme.warning),
        AppStatus::Error(m) => ("✗", m.clone(), theme.error),
        _ => ("●", "Ready".to_string(), theme.success),
    };

    let status = Line::from(vec![
        Span::styled(format!(" {} {} ", icon, text), Style::default().fg(color)),
        Span::styled("│ Ctrl+C salir │ Esc cerrar │ Click tools", Style::default().fg(theme.fg_dim)),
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
