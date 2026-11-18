use crate::tui::render::chat::render_chat_area;
use crate::tui::render::input::render_input_area;
use crate::tui::session_state::TuiSessionState;
use crate::tui::theme::Theme;
use crate::tui::App;
use crate::tr;
use ratatui::{
    layout::{Constraint, Direction, Layout, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Paragraph},
    Frame,
};

fn swarm_status(app: &App, state: &TuiSessionState) -> std::borrow::Cow<'static, str> {
    use blazer_core::AgentLifecycleStatus as Status;
    match state.swarm_lifecycle.as_ref() {
        Some(Status::Spawning) => "spawning".into(),
        Some(Status::Running) => tr!(app, "swarm-running"),
        Some(Status::Idle) | Some(Status::Completed) => "idle".into(),
        Some(Status::WaitingCoordinator) => "waiting coordinator".into(),
        Some(Status::Paused) => "paused".into(),
        Some(Status::Crashed) => "crashed".into(),
        Some(Status::Closing) => "closing".into(),
        Some(Status::Closed) | Some(Status::ForceClosed) => state
            .swarm_lifecycle_reason
            .as_deref()
            .map(|reason| format!("closed ({reason})").into())
            .unwrap_or_else(|| "closed".into()),
        Some(Status::Failed) => "failed".into(),
        Some(Status::Unknown(value)) => format!("unknown ({value})").into(),
        None if state.is_agent_running || state.streaming_response.is_some() => {
            tr!(app, "swarm-running")
        }
        None => tr!(app, "swarm-done"),
    }
}

pub fn render_swarm_panel(
    f: &mut Frame,
    area: Rect,
    app: &mut App,
    session_id: &str,
    is_active: bool,
    theme: &Theme,
) {
    let session_title = app
        .sessions
        .get(session_id)
        .map(|s| {
            let agent_fallback = tr!(app, "agent-fallback");
            let name = s
                .sub_agent_name
                .as_deref()
                .map(blazer_core::subagent_name::display_name)
                .or_else(|| s.session.as_ref().and_then(|se| se.title.clone()))
                .unwrap_or_else(|| agent_fallback.to_string());
            let status = swarm_status(app, s);
            format!(" {} — {} ", name, status)
        })
        .unwrap_or_else(|| " agent ".to_string());

    let border_color = if is_active {
        theme.accent
    } else {
        theme.bg_alt
    };

    let block = Block::default()
        .title(Line::from(vec![Span::styled(
            session_title,
            Style::default()
                .fg(if is_active {
                    theme.accent
                } else {
                    theme.fg_dim
                })
                .add_modifier(if is_active {
                    Modifier::BOLD
                } else {
                    Modifier::empty()
                }),
        )]))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(border_color));

    let inner = block.inner(area);
    f.render_widget(block, area);

    if inner.height < 4 || inner.width < 4 {
        return;
    }

    // Split inner into chat area and input area
    let split = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(0), Constraint::Length(3)])
        .split(inner);

    let chat_area = split[0];
    let input_area = split[1];

    // Temporarily set active_session_id so existing render functions work correctly
    let prev_active = app.active_session_id.clone();
    app.active_session_id = Some(session_id.to_string());

    render_chat_area(f, chat_area, app, theme);
    render_input_area(f, input_area, app, theme);

    app.active_session_id = prev_active;
}

pub fn render_swarm_view(f: &mut Frame, area: Rect, app: &mut App, theme: &Theme) {
    let coordinator_id = match app.swarm_coordinator_id.clone() {
        Some(id) => id,
        None => return,
    };

    let active_id = app.active_session_id.clone();

    // Collect sub-agent IDs (all sessions except coordinator), sorted by spawn time
    let sub_agent_ids: Vec<String> = {
        let mut pairs: Vec<(String, std::time::Instant)> = app
            .sessions
            .iter()
            .filter(|(id, _)| *id != &coordinator_id)
            .map(|(id, s)| {
                (
                    id.clone(),
                    s.spawned_at.unwrap_or(std::time::Instant::now()),
                )
            })
            .collect();
        pairs.sort_by_key(|(_, t)| *t);
        pairs.into_iter().map(|(id, _)| id).collect()
    };

    // Split area into left (coordinator, 50%) and right (sub-agents, 50%)
    let columns = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
        .split(area);

    let left_area = columns[0];
    let right_area = columns[1];

    // Render coordinator panel on the left
    let coord_is_active = active_id.as_deref() == Some(&coordinator_id);
    render_swarm_panel(f, left_area, app, &coordinator_id, coord_is_active, theme);

    // Render sub-agents on the right
    if sub_agent_ids.is_empty() {
        // Placeholder when no sub-agents yet
        let placeholder_block = Block::default()
            .title(tr!(app, "sub-agents-title"))
            .borders(Borders::ALL)
            .border_style(Style::default().fg(theme.bg_alt));
        let placeholder_inner = placeholder_block.inner(right_area);
        f.render_widget(placeholder_block, right_area);
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(
                tr!(app, "no-sub-agents"),
                Style::default().fg(theme.fg_dim),
            ))),
            placeholder_inner,
        );
    } else if sub_agent_ids.len() == 1 {
        // Single sub-agent: full right column
        let sid = &sub_agent_ids[0];
        let is_active = active_id.as_deref() == Some(sid.as_str());
        render_swarm_panel(f, right_area, app, sid, is_active, theme);
    } else {
        // Multiple sub-agents: stack them vertically in the right column
        let count = sub_agent_ids.len() as u16;
        let constraints: Vec<Constraint> = (0..count)
            .map(|_| Constraint::Ratio(1, count as u32))
            .collect();
        let stacked = Layout::default()
            .direction(Direction::Vertical)
            .constraints(constraints)
            .split(right_area);

        for (i, sid) in sub_agent_ids.iter().enumerate() {
            if i < stacked.len() {
                let is_active = active_id.as_deref() == Some(sid.as_str());
                render_swarm_panel(f, stacked[i], app, sid, is_active, theme);
            }
        }
    }
}
