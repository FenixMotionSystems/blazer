use crate::tr;
use crate::tui::models::{ClickAction, ClickableRegion};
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
        .map(blazer_core::subagent_name::display_name)
        .unwrap_or_else(|| agent_fallback.to_string());
    let agent_type = s
        .agent_type_name
        .as_deref()
        .unwrap_or(sub_fallback.as_ref());
    let elapsed = s.elapsed_label();
    // The objective the coordinator gave this member; it is the first thing
    // the panel was seeded with, and it makes the title say what the agent is
    // for, not just who it is.
    let objective: Option<String> = s
        .messages
        .iter()
        .find(|message| matches!(message.role, blazer_common::MessageRole::User))
        .map(|message| message.content.lines().next().unwrap_or("").trim().to_string())
        .filter(|line| !line.is_empty())
        .map(|line| line.chars().take(40).collect());

    let (icon, icon_color) = if s.agent_errored {
        ("\u{2717}", theme.error) // ✗ crashed
    } else if s.is_agent_running && !s.pending_approvals.is_empty() {
        ("\u{26a0}\u{fe0f}", theme.warning) // ⚠ blocked
    } else if s.is_agent_running || s.streaming_response.is_some() {
        ("\u{27f3}", theme.accent) // ⟳ running
    } else {
        ("\u{2713}", theme.success) // ✓ done
    };

    let line = Line::from(vec![
        Span::styled(format!("{} ", icon), Style::default().fg(icon_color)),
        Span::styled(
            match objective.as_deref() {
                Some(objective) => format!("{} · {} — {}", name, agent_type, objective),
                None => format!("{} · {}", name, agent_type),
            },
            Style::default().add_modifier(Modifier::BOLD),
        ),
        Span::raw(format!("  {}", elapsed)),
    ]);

    f.render_widget(Paragraph::new(line), area);
}

/// Renders a single sub-agent panel: border + mini topbar + chat + input.
/// Returns the FULL panel rect so the caller can register it as a click-to-
/// focus region AFTER all panels are drawn — `render_chat_area` rebuilds
/// `app.clickable_regions` on every call, so regions pushed mid-grid would
/// be wiped by the next panel. Returning the full panel rect (not just the
/// header) makes the whole panel clickable for focus (P2a). `None` when
/// the panel was too small to render anything.
pub fn render_subagent_panel(
    f: &mut Frame,
    area: Rect,
    app: &mut App,
    session_id: &str,
    is_focused: bool,
    theme: &crate::tui::theme::Theme,
) -> Option<Rect> {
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
        return None; // too small to render anything useful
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

    Some(area)
}

/// Renders the sub-agents grid: floor(N/2) left column, ceil(N/2) right column.
/// Only LIVE members get a panel (PARTE 1: idle/finished/crashed/closed
/// members keep their session state in memory but drop out of the grid).
pub fn render_subagents_grid(
    f: &mut Frame,
    area: Rect,
    app: &mut App,
    theme: &crate::tui::theme::Theme,
) {
    let ids = app.live_sub_agents_ordered();
    if ids.is_empty() {
        return;
    }

    let focus = app.sub_agent_focus.clone().unwrap_or_default();

    // (session_id, panel rect) of every rendered panel; converted into
    // click-to-focus regions after the loop (see render_subagent_panel docs).
    // P7d — the wheel arm dispatches by cursor position against these rects.
    // `ui` clears them at the top of every frame (including the frames this
    // function never runs on), so all that is left here is to fill them in.
    let mut panel_regions: Vec<(String, Rect)> = Vec::with_capacity(ids.len());

    if ids.len() == 1 {
        if let Some(rect) = render_subagent_panel(f, area, app, &ids[0], true, theme) {
            panel_regions.push((ids[0].clone(), rect));
        }
    } else {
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
            if let Some(rect) =
                render_subagent_panel(f, left_slots[i], app, sid, *sid == focus, theme)
            {
                panel_regions.push((sid.clone(), rect));
            }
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
            if let Some(rect) =
                render_subagent_panel(f, right_slots[i], app, sid, *sid == focus, theme)
            {
                panel_regions.push((sid.clone(), rect));
            }
        }
    }

    // Click-to-focus on each panel (PARTE 2). Pushed LAST so the per-panel
    // render_chat_area rebuilds can't wipe them. The region covers the full
    // panel rect so clicking anywhere in the panel body changes focus (P2a).
    for (sid, rect) in panel_regions {
        app.swarm_panel_rects.push((sid.clone(), rect));
        app.clickable_regions.push(ClickableRegion {
            rect,
            action: ClickAction::FocusSubagentPanel(sid),
        });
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

#[cfg(test)]
mod panel_name_tests {
    use super::*;
    use crate::tui::session_state::TuiSessionState;
    use ratatui::{backend::TestBackend, Terminal};

    /// The title is the sentence a person scans: WHO (the one name the core
    /// chose), what kind, and what they were asked for. It used to be
    /// «explore · mote» in one place and «[execute]» plus a uuid in another.
    #[test]
    fn the_panel_title_says_the_agents_name_type_and_objective() {
        let mut app = App::default();
        let parent = app.active_session_id.clone().expect("default session");
        let mut child = TuiSessionState::new("child-1".to_string());
        child.is_subagent = true;
        child.parent_session_id = Some(parent);
        child.sub_agent_name = Some("mote".into());
        child.agent_type_name = Some("explore".into());
        child.messages.push(blazer_common::ChatMessage::new_user(
            "Revisa el gestor de correo y reporta".to_string(),
        ));
        app.sessions.insert("child-1".into(), child);

        let theme = crate::tui::theme::Theme::default();
        let mut terminal = Terminal::new(TestBackend::new(120, 30)).unwrap();
        terminal
            .draw(|frame| {
                render_subagent_panel(frame, frame.area(), &mut app, "child-1", true, &theme);
            })
            .unwrap();
        let screen: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(
            screen.contains("Mote · explore — Revisa el gestor de correo"),
            "panel title is missing the name/type/objective:\n{screen}"
        );
    }

    /// Three members in the grid, three different names: this is the screen the
    /// person uses to tell them apart, so a shared label (or the agent type
    /// standing in for the name) makes the grid useless.
    #[test]
    fn three_panels_show_three_different_names() {
        let mut app = App::default();
        let parent = app.active_session_id.clone().expect("default session");
        app.swarm_coordinator_id = Some(parent.clone());
        for (id, name) in [("c1", "vega"), ("c2", "lyra"), ("c3", "orion")] {
            let mut child = TuiSessionState::new(id.to_string());
            child.is_subagent = true;
            child.parent_session_id = Some(parent.clone());
            child.sub_agent_name = Some(name.into());
            child.agent_type_name = Some("execute".into());
            child.sub_agent_turn_active = true;
            app.sessions.insert(id.into(), child);
        }

        let theme = crate::tui::theme::Theme::default();
        let mut terminal = Terminal::new(TestBackend::new(120, 40)).unwrap();
        terminal
            .draw(|frame| {
                render_subagents_grid(frame, frame.area(), &mut app, &theme);
            })
            .unwrap();
        let screen: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        for name in ["Vega", "Lyra", "Orion"] {
            assert!(screen.contains(name), "«{name}» is missing:\n{screen}");
        }
    }
}
