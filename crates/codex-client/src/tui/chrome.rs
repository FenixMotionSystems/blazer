use std::time::Instant;

use ratatui::{
    layout::{Alignment, Constraint, Direction, Layout, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Paragraph},
};

use super::{truncate_inline, App, AppStatus};
use crate::tui::theme::Theme;

pub(super) fn render_top_bar(f: &mut ratatui::Frame, area: Rect, app: &App, theme: &Theme) {
    let session_name = app
        .session
        .as_ref()
        .map(|s| s.name.as_str())
        .unwrap_or("Sin sesion");
    let time_str = chrono::Local::now().format("%H:%M").to_string();

    let mode_label = match app.mode.as_str() {
        "ask" => "✋ ask",
        "edit" => "✍ edit",
        "auto" => "⚡ auto",
        "plan" => "📋 plan",
        "question" => "💬 chat",
        _ => &app.mode,
    };
    let mode_color = match app.mode.as_str() {
        "ask" => theme.warning,
        "edit" => theme.primary,
        "auto" => theme.success,
        "plan" => theme.accent,
        _ => theme.warning,
    };

    let title = Line::from(vec![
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
        Span::styled(&time_str, Style::default().fg(theme.fg_dim)),
    ]);

    let right_text = if area.width >= 110 {
        app.context_meter_text()
    } else {
        app.context_usage_text()
    };
    let sections = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(55), Constraint::Percentage(45)])
        .split(area);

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

    let mode_label = match app.mode.as_str() {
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
    match &app.status {
        AppStatus::Starting => ("◐", "Starting".to_string(), theme.warning),
        AppStatus::Ready => ("◉", "Listo".to_string(), theme.success),
        AppStatus::Connecting => ("◌", "Conectando...".to_string(), theme.warning),
        AppStatus::Connected => ("◎", "Conectado".to_string(), theme.primary),
        AppStatus::Generating => {
            let ctx = if let Some(ref stream) = app.streaming_response {
                if let Some(last_tool) = stream.tool_results.last() {
                    match last_tool.tool_name.as_str() {
                        "read_file" => "Leyendo archivo...",
                        "write_file" => "Escribiendo archivo...",
                        "edit_file" => "Editando archivo...",
                        "grep" | "glob" | "search" => "Buscando en el proyecto...",
                        "bash" => "Ejecutando comando...",
                        "git" => "Consultando git...",
                        _ => "Procesando...",
                    }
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

fn shortcut_text(app: &App, width: u16) -> String {
    if matches!(app.status, AppStatus::WaitingApproval) {
        if width >= 90 {
            "↑↓ navegar · Enter confirmar · 1/2/3 atajo · Esc cancelar".to_string()
        } else {
            "↑↓ mover · Enter ok · 1/2/3 · Esc".to_string()
        }
    } else if matches!(app.status, AppStatus::WaitingUserInput) {
        if width >= 90 {
            "↑↓ opciones · Enter responder · 1..9 atajo · Esc cancelar".to_string()
        } else {
            "↑↓ · Enter · 1..9 · Esc".to_string()
        }
    } else if !app.command_queue.is_empty() && width >= 120 {
        "Ctrl+M modo · Ctrl+T cola · Ctrl+Shift+T vaciar · Ctrl+C×2 salir · Tab · PgUp/PgDn"
            .to_string()
    } else if !app.command_queue.is_empty() && width >= 90 {
        "Ctrl+M · Ctrl+T · Ctrl+Shift+T · Ctrl+C×2 · Tab".to_string()
    } else if width >= 120 {
        "Ctrl+M modo · Ctrl+C×2 salir · Ctrl+Backspace palabra · Tab completa · PgUp/PgDn scroll"
            .to_string()
    } else if width >= 90 {
        "Ctrl+M · Ctrl+C×2 · Tab · PgUp/PgDn".to_string()
    } else {
        "Ctrl+M · Ctrl+C×2 · Tab".to_string()
    }
}
