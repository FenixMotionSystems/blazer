// TUI components - widgets, themes, layouts

pub mod theme;

use anyhow::Result;
use crossterm::event::{self, Event, KeyCode, KeyModifiers, KeyEventKind, MouseEventKind};
use ratatui::{
    backend::Backend,
    layout::{Alignment, Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, BorderType, Clear, Paragraph, Wrap, Scrollbar, ScrollbarOrientation, ScrollbarState},
    Terminal,
};
use std::time::{Duration, Instant};
use std::collections::HashSet;
use codex_common::{Session, ChatMessage, MessageRole, ToolType, ToolExecution, ToolStatus, ToolPermissions};
use codex_core::mock::{MockAgent, mock_tool_result};
use crate::tui::theme::Theme;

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
    Header,     // File header
}

/// Info about scrollable area for click handling
#[derive(Clone, Copy)]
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
}

#[derive(Clone, PartialEq)]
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
            mode: "rust_embedded".into(),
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
        }
    }
}

impl App {
    pub fn new() -> Self {
        let mut app = Self::default();
        app.load_permissions();
        app
    }

    fn load_permissions(&mut self) {
        if let Ok(content) = std::fs::read_to_string("tool_permissions.json") {
            if let Ok(perms) = serde_json::from_str::<ToolPermissions>(&content) {
                self.permissions = Some(perms);
            }
        }
    }

    fn add_welcome_message(&mut self) {
        self.messages.push(ChatMessage {
            id: "welcome".into(),
            role: MessageRole::System,
            content: "Bienvenido a Codex!\n\n\
                Modo mockup - respuestas simuladas.\n\
                Click en las tools para ver detalles.\n\n\
                Comandos:\n\
                  \"hola\" - Saludo\n\
                  \"lee src/main.rs\" - Leer archivo\n\
                  \"edita src/main.rs\" - Editar archivo\n\
                  \"busca TODO\" - Buscar\n\
                  \"ayuda\" - Comandos".into(),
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

    fn handle_click(&mut self, x: u16, y: u16) {
        // If modal is open, check for close click (outside modal or on X)
        if self.modal.is_some() {
            // For now, any click closes the modal
            // In a full implementation, we'd check if click is outside modal bounds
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

        let session = self.session.as_ref().unwrap();
        let mut rx = self.mock_agent.generate_response(&user_input, session);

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
                    let needs_approval = if let Some(perms) = &self.permissions {
                        perms.should_approve(&tool, &args)
                    } else {
                        true
                    };

                    if needs_approval {
                        self.pending_approvals.push(PendingApproval { id, tool, args });
                        self.status = AppStatus::WaitingApproval;
                    } else {
                        let result = mock_tool_result(&tool, &args);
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
                            self.collapsed_tools.insert(tool.id.clone());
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
                if let Some(new_mode) = parts.get(1) {
                    self.mode = new_mode.to_string();
                    self.messages.push(ChatMessage {
                        id: uuid::Uuid::new_v4().to_string(),
                        role: MessageRole::System,
                        content: format!("Modo: {}", new_mode),
                        thinking: None,
                        tools: vec![],
                        timestamp: chrono::Local::now().into(),
                    });
                }
            }
            "/thinking" | "/t" => {
                self.show_thinking = !self.show_thinking;
            }
            "/help" | "/h" | "/?" => {
                self.messages.push(ChatMessage {
                    id: uuid::Uuid::new_v4().to_string(),
                    role: MessageRole::System,
                    content: "Comandos: /clear /mode /thinking /help\nAtajos: Ctrl+C salir, Esc cerrar modal\nClick en tools para ver diff".into(),
                    thinking: None,
                    tools: vec![],
                    timestamp: chrono::Local::now().into(),
                });
            }
            _ => {}
        }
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

/// Generate mock diff lines for demonstration
fn generate_mock_diff(file_path: &str, _content: &str) -> Vec<DiffLine> {
    vec![
        DiffLine {
            line_number: None,
            content: format!("--- a/{}", file_path),
            diff_type: DiffType::Header,
        },
        DiffLine {
            line_number: None,
            content: format!("+++ b/{}", file_path),
            diff_type: DiffType::Header,
        },
        DiffLine {
            line_number: None,
            content: "@@ -10,7 +10,9 @@ fn main() {".into(),
            diff_type: DiffType::Header,
        },
        DiffLine {
            line_number: Some(10),
            content: "    let config = Config::new();".into(),
            diff_type: DiffType::Context,
        },
        DiffLine {
            line_number: Some(11),
            content: "    let app = App::new(config);".into(),
            diff_type: DiffType::Context,
        },
        DiffLine {
            line_number: Some(12),
            content: "    app.run();".into(),
            diff_type: DiffType::Removed,
        },
        DiffLine {
            line_number: Some(12),
            content: "    // Initialize logging".into(),
            diff_type: DiffType::Added,
        },
        DiffLine {
            line_number: Some(13),
            content: "    tracing_subscriber::init();".into(),
            diff_type: DiffType::Added,
        },
        DiffLine {
            line_number: Some(14),
            content: "    app.run().await?;".into(),
            diff_type: DiffType::Added,
        },
        DiffLine {
            line_number: Some(15),
            content: "    Ok(())".into(),
            diff_type: DiffType::Context,
        },
        DiffLine {
            line_number: Some(16),
            content: "}".into(),
            diff_type: DiffType::Context,
        },
    ]
}

pub async fn run_app<B: Backend>(terminal: &mut Terminal<B>) -> Result<()> {
    let mut app = App::new();
    let start_time = Instant::now();

    loop {
        app.frame_count = app.frame_count.wrapping_add(1);

        if !app.startup_complete {
            if start_time.elapsed() > Duration::from_millis(2000) {
                app.startup_complete = true;
                app.add_welcome_message();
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
                            } else {
                                app.input.clear();
                                app.input_cursor = 0;
                            }
                        }
                        (KeyCode::Enter, KeyModifiers::NONE) => {
                            if app.modal.is_none() && app.startup_complete {
                                app.handle_submit().await;
                            }
                        }
                        (KeyCode::Char(c), KeyModifiers::NONE | KeyModifiers::SHIFT) => {
                            if app.modal.is_none() && app.startup_complete {
                                app.input.insert(app.input_cursor, c);
                                app.input_cursor += 1;
                            }
                        }
                        (KeyCode::Backspace, _) => {
                            if app.modal.is_none() && app.input_cursor > 0 {
                                app.input_cursor -= 1;
                                app.input.remove(app.input_cursor);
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
                            app.scroll_up();
                        }
                        (KeyCode::Down, _) | (KeyCode::PageDown, _) => {
                            app.scroll_down();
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
        Span::styled(&app.mode, Style::default().fg(theme.accent)),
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
                ToolStatus::Success { .. } => ("✓", theme.success),
                ToolStatus::Error { .. } => ("✗", theme.error),
                ToolStatus::Running { .. } => ("◐", theme.warning),
                _ => ("○", theme.fg_dim),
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
                // Other tools: collapsible output preview
                if let Some(result) = &tool.result {
                    let output_preview: Vec<String> = result.output.lines().take(5).map(|s| s.to_string()).collect();
                    for line in output_preview {
                        lines.push(Line::from(vec![
                            Span::styled("  │ ", Style::default().fg(theme.bg_alt)),
                            Span::styled(line, Style::default().fg(theme.fg_dim)),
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

    f.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .scroll((app.scroll_offset as u16, 0)),
        inner
    );

    // Store scroll info for click handling
    app.scroll_area = Some(ScrollArea {
        area,
        total_lines: total_visual_lines,
        visible_height,
        max_scroll,
    });

    if total_visual_lines > visible_height {
        let scrollbar = Scrollbar::new(ScrollbarOrientation::VerticalRight)
            .begin_symbol(Some("▲"))
            .end_symbol(Some("▼"))
            .track_symbol(Some("│"))
            .thumb_symbol("┃");
        let mut state = ScrollbarState::new(total_visual_lines).position(app.scroll_offset);
        f.render_stateful_widget(scrollbar, area, &mut state);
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
    let (icon, text, color) = match &app.status {
        AppStatus::Starting => ("◐", "Starting", theme.warning),
        AppStatus::MockMode => ("◉", "Mock", theme.info),
        AppStatus::Generating => ("◐", "Generating", theme.accent),
        AppStatus::WaitingApproval => ("!", "Approval", theme.warning),
        AppStatus::Error(m) => ("✗", m.as_str(), theme.error),
        _ => ("●", "Ready", theme.success),
    };

    let status = Line::from(vec![
        Span::styled(format!(" {} {} ", icon, text), Style::default().fg(color)),
        Span::styled("│ Ctrl+C salir │ Esc cerrar │ Click tools", Style::default().fg(theme.fg_dim)),
    ]);

    f.render_widget(Paragraph::new(status), area);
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
