use std::time::Instant;

use ratatui::{
    layout::{Alignment, Constraint, Direction, Layout, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Paragraph},
};

use super::{truncate_inline, App, AppStatus};
use crate::tr;
use crate::tui::i18n;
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
    let session_name: String = app
        .active_session()
        .and_then(|s| s.session.as_ref())
        .and_then(|s| s.title.as_deref())
        .filter(|t| !t.trim().is_empty())
        .map(|s| s.to_string())
        .unwrap_or_else(|| tr!(app, "no-session").to_string());
    let time_str = chrono::Local::now().format("%H:%M").to_string();

    let mode = app
        .active_session()
        .map_or("chat".to_string(), |s| s.mode.clone());
    let mode_label: std::borrow::Cow<'static, str> = match mode.as_str() {
        "ask" => tr!(app, "mode-ask"),
        "edit" => tr!(app, "mode-edit"),
        "auto" => tr!(app, "mode-auto"),
        "plan" => tr!(app, "mode-plan"),
        "chat" | "question" => tr!(app, "mode-chat"),
        _ => std::borrow::Cow::Owned(mode.clone()),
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

    let title_block = format!(" {} ", tr!(app, "app-title"));
    let mut spans = vec![
        Span::styled(
            title_block.clone(),
            Style::default()
                .fg(theme.bg)
                .bg(theme.primary)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw("  "),
        Span::styled(session_name.clone(), Style::default().fg(theme.fg)),
        Span::raw("  "),
        Span::styled(mode_label.clone(), Style::default().fg(mode_color)),
        Span::raw("  "),
        Span::styled(time_str.clone(), Style::default().fg(theme.fg_dim)),
    ];

    // Repo path next to the clock, so the user can tell which project this
    // agent is operating on. Trimmed to the space left in the left section.
    if !app.project_label.is_empty() {
        let sep = " · ";
        let used = display_width(&title_block)
            + 2
            + display_width(&session_name)
            + 2
            + display_width(&mode_label)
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
                    format!(" {} ", tr!(app, "exit-prompt")),
                    Style::default()
                        .fg(theme.bg)
                        .bg(theme.error)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!("  {}", tr!(app, "cancel-hint")),
                    Style::default().fg(theme.fg_dim),
                ),
            ])),
            area,
        );
        return;
    }

    let (icon, text, color) = status_summary(app, theme);
    let queue_hint = if !app.command_queue.is_empty() {
        format!(
            " · {}",
            i18n::t(
                &app.lang,
                "queue-count",
                &[("count", &app.command_queue.len())]
            )
        )
    } else {
        String::new()
    };
    let shortcuts = shortcut_text(app, area.width);

    let mode = app
        .active_session()
        .map_or("chat".to_string(), |s| s.mode.clone());
    let mode_label = match mode.as_str() {
        "ask" => tr!(app, "mode-ask"),
        "edit" => tr!(app, "mode-edit"),
        "auto" => tr!(app, "mode-auto"),
        "plan" => tr!(app, "mode-plan"),
        _ => tr!(app, "mode-chat"),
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
        return ("⚠", tr!(app, "pending").to_string(), theme.warning);
    }

    match &app.status {
        AppStatus::Starting => ("◐", tr!(app, "status-starting").to_string(), theme.warning),
        AppStatus::Ready => ("◉", tr!(app, "status-ready").to_string(), theme.success),
        AppStatus::Connecting => (
            "◌",
            tr!(app, "status-connecting").to_string(),
            theme.warning,
        ),
        AppStatus::Connected => ("◎", tr!(app, "status-connected").to_string(), theme.primary),
        AppStatus::Generating => {
            let ctx = if let Some(ref stream) = app
                .active_session()
                .and_then(|s| s.streaming_response.as_ref())
            {
                if let Some(last_tool) = stream.tool_results.last() {
                    tool_status_label(&last_tool.tool_name, app)
                } else if !stream.thinking.is_empty() {
                    tr!(app, "status-reasoning").to_string()
                } else {
                    tr!(app, "status-generating").to_string()
                }
            } else {
                tr!(app, "status-generating").to_string()
            };
            ("◐", ctx, theme.primary)
        }
        AppStatus::WaitingApproval => ("⚠", tr!(app, "pending").to_string(), theme.warning),
        AppStatus::WaitingUserInput => (
            "✋",
            tr!(app, "status-waiting-user").to_string(),
            theme.warning,
        ),
        AppStatus::Error(m) => ("✗", m.clone(), theme.error),
    }
}

/// Maps a tool name to a short, human-readable status shown in the footer
/// while it runs. Filtering by tool name lets the user see roughly what the
/// agent is doing at each step. Falls back to a generic label for unknown tools.
fn tool_status_label(tool_name: &str, app: &App) -> String {
    let key = match tool_name {
        // Filesystem
        "read_file" => "tool-reading",
        "write_file" => "tool-writing",
        "edit_file" => "tool-editing",
        "list_dir" => "tool-listing",
        "copy_file" | "move_file" => "tool-moving",
        // Search
        "grep" | "glob" | "search" | "tool_search" => "tool-searching",
        // Shell / exec
        "bash" | "workspace_exec" => "tool-running",
        "super_shell_spawn" => "tool-spawning",
        "super_shell_write"
        | "super_shell_read"
        | "super_shell_list_executions"
        | "super_shell_kill" => "tool-terminal",
        "git" => "tool-git",
        // Memory
        "memory_save" => "tool-memory-save",
        "memory_read" | "memory_index" => "tool-memory-read",
        // Skills
        "skill_write" => "tool-skill-write",
        "skill_refine" => "tool-skill-refine",
        "skill_read" | "skill_index" => "tool-skill-read",
        // Web
        "web_search" => "tool-web-search",
        "web_fetch" | "fetch" => "tool-web-fetch",
        // Browser
        "browser_open" | "browser_navigate" => "tool-browser-nav",
        "browser_screenshot" | "screenshot" => "tool-browser-screenshot",
        "browser_type" | "type_text" | "key_press" => "tool-browser-type",
        "browser_click" | "mouse_click" | "mouse_move" => "tool-browser-click",
        "browser_content" | "browser_console" | "browser_evaluate" => "tool-browser-inspect",
        "browser_resize" | "browser_close" => "tool-browser-control",
        // Vision
        "image_analysis" | "vision" => "tool-vision",
        // Oracle / escalation
        "oracle_call" => "tool-oracle",
        // Planning / todos
        "plan_write" | "plan_read" | "plan_list" => "tool-plan",
        "todo" | "todo_create" | "todo_edit" | "todo_complete" | "todo_delete" | "todo_read"
        | "todo_reorder" => "tool-todos",
        // Canvas / artifacts
        "canvas" | "canvas_edit" => "tool-canvas",
        "artifact_publish" | "artifact_read" | "artifact_list" => "tool-artifact",
        // Sub-agents / swarm
        "sub_agent" | "sub_agent_inject" | "swarm_spawn" | "swarm_add" | "swarm_message" => {
            "tool-coordinating"
        }
        // Misc
        "ask_user" => "tool-ask-user",
        "mcp_call" => "tool-mcp",
        "switch_mode" => "tool-switch-mode",
        "host_capabilities" => "tool-host-capabilities",
        _ => "tool-processing",
    };
    i18n::t_simple(&app.lang, key).to_string()
}

fn shortcut_text(app: &App, _width: u16) -> String {
    if matches!(app.status, AppStatus::WaitingApproval)
        || app
            .active_session()
            .map_or(false, |s| !s.pending_approvals.is_empty())
    {
        tr!(app, "approval-hint").to_string()
    } else if matches!(app.status, AppStatus::WaitingUserInput) {
        tr!(app, "user-input-hint").to_string()
    } else if !app.command_queue.is_empty() {
        format!(
            "{} · Ctrl+T editar · Ctrl+Shift+T vaciar",
            i18n::t(
                &app.lang,
                "queue-count",
                &[("count", &app.command_queue.len())]
            )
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
