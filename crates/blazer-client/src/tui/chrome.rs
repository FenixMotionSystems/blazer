use std::time::Instant;

use ratatui::{
    layout::{Alignment, Constraint, Direction, Layout, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Paragraph},
};

use super::{truncate_inline, App, AppStatus};
use crate::tui::messages::display_width;
use crate::tui::theme::Theme;

/// Fit a filesystem path into `max` display columns by trimming from the
/// **head** (so the meaningful leaf directory stays visible), prefixing an
/// ellipsis when truncated. Returns empty when there is no room.
fn fit_path_tail(path: &str, max: usize) -> String {
    if max == 0 || path.is_empty() {
        return String::new();
    }
    if display_width(path) <= max {
        return path.to_string();
    }
    if max <= 1 {
        return "…".to_string();
    }
    let budget = max - 1; // reserve one column for the ellipsis
    let mut acc: Vec<char> = Vec::new();
    let mut width = 0usize;
    for ch in path.chars().rev() {
        let cw = display_width(&ch.to_string());
        if width + cw > budget {
            break;
        }
        acc.push(ch);
        width += cw;
    }
    acc.reverse();
    let tail: String = acc.into_iter().collect();
    format!("…{tail}")
}

pub(super) fn render_top_bar(f: &mut ratatui::Frame, area: Rect, app: &App, theme: &Theme) {
    let session_name = app
        .active_session()
        .and_then(|s| s.session.as_ref())
        .and_then(|s| s.title.as_deref())
        .filter(|t| !t.trim().is_empty())
        .unwrap_or("Sin sesion");
    let time_str = chrono::Local::now().format("%H:%M").to_string();

    let mode = app
        .active_session()
        .map_or("chat".to_string(), |s| s.mode.clone());
    let mode_label = match mode.as_str() {
        "ask" => "✋ ask",
        "edit" => "✍ edit",
        "auto" => "⚡ auto",
        "plan" => "📋 plan",
        "chat" | "question" => "💬 chat",
        _ => &mode,
    };
    let mode_color = match mode.as_str() {
        "ask" => theme.warning,
        "edit" => theme.primary,
        "auto" => theme.success,
        "plan" => theme.accent,
        _ => theme.warning,
    };

    let right_text = if area.width >= 110 {
        app.context_meter_text()
    } else {
        app.context_usage_text()
    };
    let sections = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(55), Constraint::Percentage(45)])
        .split(area);

    let mut spans = vec![
        Span::styled(
            " BLAZER ",
            Style::default()
                .fg(theme.bg)
                .bg(theme.primary)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw("  "),
        Span::styled(session_name, Style::default().fg(theme.fg)),
        Span::raw("  "),
        Span::styled(mode_label, Style::default().fg(mode_color)),
        Span::raw("  "),
        Span::styled(time_str.clone(), Style::default().fg(theme.fg_dim)),
    ];

    // Repo path next to the clock, so the user can tell which project this
    // agent is operating on. Trimmed to the space left in the left section.
    if !app.project_label.is_empty() {
        let sep = " · ";
        let used = display_width(" BLAZER ")
            + 2
            + display_width(session_name)
            + 2
            + display_width(mode_label)
            + 2
            + display_width(&time_str)
            + display_width(sep);
        let avail = (sections[0].width as usize)
            .saturating_sub(used)
            .saturating_sub(1);
        let path = fit_path_tail(&app.project_label, avail);
        if !path.is_empty() {
            spans.push(Span::styled(sep, Style::default().fg(theme.fg_dim)));
            spans.push(Span::styled(path, Style::default().fg(theme.fg_dim)));
        }
    }

    let title = Line::from(spans);

    f.render_widget(
        Block::default()
            .borders(Borders::BOTTOM)
            .border_style(Style::default().fg(theme.bg_alt)),
        area,
    );
    f.render_widget(Paragraph::new(title), sections[0]);
    f.render_widget(
        Paragraph::new(Line::from(Span::styled(
            truncate_inline(&right_text, sections[1].width.saturating_sub(1) as usize),
            Style::default().fg(theme.fg_dim),
        )))
        .alignment(Alignment::Right),
        sections[1],
    );
}

pub(super) fn render_status_bar(f: &mut ratatui::Frame, area: Rect, app: &App, theme: &Theme) {
    if app.exit_prompt_until.map_or(false, |t| Instant::now() < t) {
        f.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(
                    " ⚠  Presiona Ctrl+C de nuevo para salir  ⚠ ",
                    Style::default()
                        .fg(theme.bg)
                        .bg(theme.error)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled("  (Esc para cancelar)", Style::default().fg(theme.fg_dim)),
            ])),
            area,
        );
        return;
    }

    let (icon, text, color) = status_summary(app, theme);
    let queue_hint = if !app.command_queue.is_empty() {
        format!(" · {} en cola", app.command_queue.len())
    } else {
        String::new()
    };
    let shortcuts = shortcut_text(app, area.width);

    let mode = app
        .active_session()
        .map_or("chat".to_string(), |s| s.mode.clone());
    let mode_label = match mode.as_str() {
        "ask" => "✋ Ask",
        "edit" => "✍ Edit",
        "auto" => "⚡ Auto",
        "plan" => "📋 Plan",
        _ => "💬 Chat",
    };

    let status = Line::from(vec![
        Span::styled(
            format!(" {} ", mode_label),
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(format!(" {} {} ", icon, text), Style::default().fg(color)),
        Span::styled(
            format!("│ {}{}", shortcuts, queue_hint),
            Style::default().fg(theme.fg_dim),
        ),
    ]);

    f.render_widget(Paragraph::new(status), area);
}

fn status_summary(app: &App, theme: &Theme) -> (&'static str, String, ratatui::style::Color) {
    if app
        .active_session()
        .map_or(false, |s| !s.pending_approvals.is_empty())
    {
        return ("⚠", "Pendiente".to_string(), theme.warning);
    }

    match &app.status {
        AppStatus::Starting => ("◐", "Starting".to_string(), theme.warning),
        AppStatus::Ready => ("◉", "Listo".to_string(), theme.success),
        AppStatus::Connecting => ("◌", "Conectando...".to_string(), theme.warning),
        AppStatus::Connected => ("◎", "Conectado".to_string(), theme.primary),
        AppStatus::Generating => {
            let ctx = if let Some(ref stream) = app
                .active_session()
                .and_then(|s| s.streaming_response.as_ref())
            {
                if let Some(last_tool) = stream.tool_results.last() {
                    tool_status_label(&last_tool.tool_name)
                } else if !stream.thinking.is_empty() {
                    "Razonando..."
                } else {
                    "Generando..."
                }
            } else {
                "Generando..."
            };
            ("◐", ctx.to_string(), theme.primary)
        }
        AppStatus::WaitingApproval => ("⚠", "Pendiente".to_string(), theme.warning),
        AppStatus::WaitingUserInput => ("✋", "Pregunta".to_string(), theme.warning),
        AppStatus::Error(m) => ("✗", m.clone(), theme.error),
    }
}

/// Maps a tool name to a short, human-readable status shown in the footer
/// while it runs. Filtering by tool name lets the user see roughly what the
/// agent is doing at each step. Falls back to a generic label for unknown tools.
fn tool_status_label(tool_name: &str) -> &'static str {
    match tool_name {
        // Filesystem
        "read_file" => "Leyendo archivo...",
        "write_file" => "Escribiendo archivo...",
        "edit_file" => "Editando archivo...",
        "list_dir" => "Listando directorio...",
        "copy_file" | "move_file" => "Moviendo archivos...",
        // Search
        "grep" | "glob" | "search" | "tool_search" => "Buscando en el proyecto...",
        // Shell / exec
        "bash" | "workspace_exec" => "Ejecutando comando...",
        "super_shell_spawn" => "Lanzando comando...",
        "super_shell_write"
        | "super_shell_read"
        | "super_shell_list_executions"
        | "super_shell_kill" => "Gestionando terminal...",
        "git" => "Consultando git...",
        // Memory
        "memory_save" => "Escribiendo memoria...",
        "memory_read" | "memory_index" => "Consultando memoria...",
        // Skills
        "skill_write" => "Preparando skill...",
        "skill_refine" => "Refinando skill...",
        "skill_read" | "skill_index" => "Consultando skills...",
        // Web
        "web_search" => "Buscando en la web...",
        "web_fetch" | "fetch" => "Descargando página...",
        // Browser
        "browser_open" | "browser_navigate" => "Navegando...",
        "browser_screenshot" | "screenshot" => "Capturando pantalla...",
        "browser_type" | "type_text" | "key_press" => "Escribiendo en la página...",
        "browser_click" | "mouse_click" | "mouse_move" => "Interactuando con la página...",
        "browser_content" | "browser_console" | "browser_evaluate" => "Inspeccionando la página...",
        "browser_resize" | "browser_close" => "Controlando el navegador...",
        // Vision
        "image_analysis" | "vision" => "Analizando imagen...",
        // Oracle / escalation
        "oracle_call" => "Consultando al oráculo...",
        // Planning / todos
        "plan_write" | "plan_read" | "plan_list" => "Planificando...",
        "todo" | "todo_create" | "todo_edit" | "todo_complete" | "todo_delete" | "todo_read"
        | "todo_reorder" => "Actualizando tareas...",
        // Canvas / artifacts
        "canvas" | "canvas_edit" => "Editando canvas...",
        "artifact_publish" | "artifact_read" | "artifact_list" => "Gestionando artefactos...",
        // Sub-agents / swarm
        "sub_agent" | "sub_agent_inject" | "swarm_spawn" | "swarm_message" => {
            "Coordinando subagentes..."
        }
        // Misc
        "ask_user" => "Preguntando...",
        "mcp_call" => "Llamando a herramienta MCP...",
        "switch_mode" => "Cambiando de modo...",
        "host_capabilities" => "Inspeccionando el entorno...",
        _ => "Procesando...",
    }
}

fn shortcut_text(app: &App, _width: u16) -> String {
    if matches!(app.status, AppStatus::WaitingApproval)
        || app
            .active_session()
            .map_or(false, |s| !s.pending_approvals.is_empty())
    {
        "↑↓ navegar · Enter confirmar · 1/2/3 atajo · Esc cancelar".to_string()
    } else if matches!(app.status, AppStatus::WaitingUserInput) {
        "↑↓ opciones · Enter responder · 1..9 · Esc cancelar".to_string()
    } else if !app.command_queue.is_empty() {
        format!(
            "{} en cola · Ctrl+T editar · Ctrl+Shift+T vaciar",
            app.command_queue.len()
        )
    } else {
        "/help".to_string()
    }
}

#[cfg(test)]
mod path_fit_tests {
    use super::fit_path_tail;

    #[test]
    fn keeps_full_path_when_it_fits() {
        assert_eq!(
            fit_path_tail("~/proyectos/blazer", 40),
            "~/proyectos/blazer"
        );
    }

    #[test]
    fn trims_head_and_keeps_leaf_when_too_long() {
        // 6 columns: one for the ellipsis + the 5-char tail "lazer"
        assert_eq!(fit_path_tail("~/proyectos/blazer", 6), "…lazer");
    }

    #[test]
    fn empty_when_no_room() {
        assert_eq!(fit_path_tail("~/proyectos/blazer", 0), "");
        assert_eq!(fit_path_tail("", 10), "");
    }
}
