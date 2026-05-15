use crate::tui::App;
use ratatui::{
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders},
    Frame,
};

fn swarm_status_str(app: &App, session_id: &str) -> &'static str {
    let running = app
        .sessions
        .get(session_id)
        .map_or(false, |s| s.is_agent_running || s.streaming_response.is_some());
    if running {
        "\u{27f3} running"
    } else {
        "\u{2713} done"
    }
}

pub fn render_swarm_panel(
    f: &mut Frame,
    area: Rect,
    app: &mut App,
    session_id: &str,
    is_active: bool,
    theme: &crate::tui::theme::Theme,
) {
    let border_color = if is_active {
        theme.accent
    } else {
        theme.bg_alt
    };

    let status = swarm_status_str(app, session_id);

    let title = app
        .sessions
        .get(session_id)
        .and_then(|s| s.session.as_ref())
        .and_then(|s| s.title.clone())
        .unwrap_or_else(|| session_id[..session_id.len().min(8)].to_string());

    let layout = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(0), Constraint::Length(3)])
        .split(area);

    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(border_color))
        .title(Line::from(vec![
            Span::raw(format!(" {} ", title)),
            Span::styled(status, Style::default().fg(Color::Green).add_modifier(Modifier::DIM)),
            Span::raw(" "),
        ]));

    f.render_widget(block, area);
    let inner = Block::default().borders(Borders::ALL).inner(area);

    let chat_area = Rect {
        x: inner.x,
        y: inner.y,
        width: inner.width,
        height: layout[0].height.saturating_sub(1),
    };

    let prev_active = app.active_session_id.clone();
    app.active_session_id = Some(session_id.to_string());
    crate::tui::render::chat::render_chat_area(f, chat_area, app, theme);

    let input_area = layout[1];
    crate::tui::render::input::render_input_area(f, input_area, app, theme);
    app.active_session_id = prev_active;
}

pub fn render_swarm_view(f: &mut Frame, area: Rect, app: &mut App, theme: &crate::tui::theme::Theme) {
    let coordinator_id = match app.swarm_coordinator_id.clone() {
        Some(id) => id,
        None => return,
    };

    let sub_ids: Vec<String> = app
        .sessions
        .keys()
        .filter(|id| **id != coordinator_id)
        .cloned()
        .collect();

    let active = app.active_session_id.clone().unwrap_or_default();

    if sub_ids.len() <= 1 {
        let columns = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
            .split(area);

        render_swarm_panel(f, columns[0], app, &coordinator_id, active == coordinator_id, theme);
        if let Some(sub_id) = sub_ids.first() {
            render_swarm_panel(f, columns[1], app, sub_id, active == *sub_id, theme);
        } else {
            let block = Block::default()
                .borders(Borders::ALL)
                .border_style(Style::default().fg(theme.bg_alt))
                .title(" Waiting for sub-agents... ");
            f.render_widget(block, columns[1]);
        }
    } else {
        let columns = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
            .split(area);

        render_swarm_panel(f, columns[0], app, &coordinator_id, active == coordinator_id, theme);

        let card_height = (columns[1].height / sub_ids.len() as u16).max(6);
        let right_constraints: Vec<Constraint> = sub_ids
            .iter()
            .map(|_| Constraint::Length(card_height))
            .collect();
        let card_areas = Layout::default()
            .direction(Direction::Vertical)
            .constraints(right_constraints)
            .split(columns[1]);

        for (sub_id, card_area) in sub_ids.iter().zip(card_areas.iter()) {
            render_swarm_panel(f, *card_area, app, sub_id, active == *sub_id, theme);
        }
    }
}
