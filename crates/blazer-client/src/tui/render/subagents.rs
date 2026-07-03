use crate::tr;
use crate::tui::App;
use ratatui::{
    layout::{Constraint, Direction, Layout, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders},
    Frame,
};

/// Mini topbar rendered inside a sub-agent panel (single line).
fn render_mini_topbar(
    f: &mut Frame,
    area: Rect,
    app: &App,
    session_id: &str,
    theme: &crate::tui::theme::Theme,
) {
    use ratatui::widgets::Paragraph;
    let Some(s) = app.sessions.get(session_id) else {
        return;
    };

    let agent_fallback = tr!(app, "agent-fallback");
    let sub_fallback = tr!(app, "sub-type-fallback");
    let name = s
        .sub_agent_name
        .as_deref()
        .unwrap_or(agent_fallback.as_ref());
    let agent_type = s
        .agent_type_name
        .as_deref()
        .unwrap_or(sub_fallback.as_ref());
    let elapsed = s.elapsed_label();

    let (icon, icon_color) = if s.agent_errored {
        ("\u{2717}", theme.error) // ✗ crashed
    } else if s.is_agent_running && !s.pending_approvals.is_empty() {
        ("\u{26a0}", theme.warning) // ⚠ blocked
    } else if s.is_agent_running || s.streaming_response.is_some() {
        ("\u{27f3}", theme.accent) // ⟳ running
    } else {
        ("\u{2713}", ratatui::style::Color::Green) // ✓ done
    };

    let line = Line::from(vec![
        Span::styled(format!("{} ", icon), Style::default().fg(icon_color)),
        Span::styled(
            format!("{} · {}", agent_type, name),
            Style::default().add_modifier(Modifier::BOLD),
        ),
        Span::raw(format!("  {}", elapsed)),
    ]);

    f.render_widget(Paragraph::new(line), area);
}

/// Renders a single sub-agent panel: border + mini topbar + chat + input.
pub fn render_subagent_panel(
    f: &mut Frame,
    area: Rect,
    app: &mut App,
    session_id: &str,
    is_focused: bool,
    theme: &crate::tui::theme::Theme,
) {
    let border_color = if is_focused {
        theme.accent
    } else {
        theme.bg_alt
    };

    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(border_color));

    let inner = block.inner(area);
    f.render_widget(block, area);

    if inner.height < 4 {
        return; // too small to render anything useful
    }

    // inner layout: [mini_topbar=1, chat=Min(0), input=3]
    let parts = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Min(0),
            Constraint::Length(3),
        ])
        .split(inner);

    render_mini_topbar(f, parts[0], app, session_id, theme);

    let prev_active = app.active_session_id.clone();
    app.active_session_id = Some(session_id.to_string());
    crate::tui::render::chat::render_chat_area(f, parts[1], app, theme);
    crate::tui::render::input::render_input_area(f, parts[2], app, theme);
    app.active_session_id = prev_active;
}

/// Renders the sub-agents grid: floor(N/2) left column, ceil(N/2) right column.
pub fn render_subagents_grid(
    f: &mut Frame,
    area: Rect,
    app: &mut App,
    theme: &crate::tui::theme::Theme,
) {
    let ids = app.sub_agents_ordered();
    if ids.is_empty() {
        return;
    }

    let focus = app.sub_agent_focus.clone().unwrap_or_default();

    if ids.len() == 1 {
        render_subagent_panel(f, area, app, &ids[0], true, theme);
        return;
    }

    let n = ids.len();
    let left_count = n / 2; // floor
    let right_count = n - left_count; // ceil

    let columns = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
        .split(area);

    // Left column
    let left_constraints: Vec<Constraint> = (0..left_count)
        .map(|_| Constraint::Ratio(1, left_count as u32))
        .collect();
    let left_slots = Layout::default()
        .direction(Direction::Vertical)
        .constraints(left_constraints)
        .split(columns[0]);
    for (i, sid) in ids[..left_count].iter().enumerate() {
        render_subagent_panel(f, left_slots[i], app, sid, *sid == focus, theme);
    }

    // Right column
    let right_constraints: Vec<Constraint> = (0..right_count)
        .map(|_| Constraint::Ratio(1, right_count as u32))
        .collect();
    let right_slots = Layout::default()
        .direction(Direction::Vertical)
        .constraints(right_constraints)
        .split(columns[1]);
    for (i, sid) in ids[left_count..].iter().enumerate() {
        render_subagent_panel(f, right_slots[i], app, sid, *sid == focus, theme);
    }
}

/// Renders a single sub-agent in full screen.
/// The caller (render/mod.rs) is responsible for setting active_session_id to session_id
/// and rendering the standard topbar, input, and status bar.
/// This function only renders the chat area.
pub fn render_subagent_full(
    f: &mut Frame,
    area: Rect,
    app: &mut App,
    _session_id: &str,
    theme: &crate::tui::theme::Theme,
) {
    crate::tui::render::chat::render_chat_area(f, area, app, theme);
}
