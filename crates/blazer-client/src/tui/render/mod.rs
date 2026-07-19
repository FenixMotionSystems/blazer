pub mod activity;
pub mod chat;
pub mod height_cache;
pub mod input;
pub mod splash;
pub mod subagents;
pub mod utils;

pub use self::chat::*;
pub use self::input::*;
pub use self::splash::*;
pub use self::subagents::*;
pub use self::utils::*;

use crate::tui::chrome::{render_status_bar, render_top_bar};
use crate::tui::messages::wrap_char_ranges;
use crate::tui::modals::AppModal;
use crate::tui::modals::{
    render_agent_delete_confirm_modal, render_agent_new_modal, render_agents_list_modal,
    render_effort_picker_modal, render_help_modal, render_image_preview_modal,
    render_mcp_action_picker_modal, render_mcp_registry_picker_modal,
    render_model_picker_modal, render_provider_custom_modal, render_provider_picker_modal,
    render_revert_picker_modal, render_session_picker_modal, render_sync_modal,
};
use crate::tui::tools_ui::render_tool_modal;
use crate::tui::{App, SubAgentView};
use ratatui::{
    layout::{Constraint, Direction, Layout, Rect},
    Frame,
};

fn input_visual_lines(input: &str, available_width: usize) -> usize {
    if available_width == 0 {
        return 1;
    }
    let chars: Vec<char> = input.chars().collect();
    wrap_char_ranges(&chars, available_width).len().max(1)
}

pub fn ui(f: &mut Frame, app: &mut App) {
    let theme = app.theme.clone();

    if !app.startup_complete {
        render_startup(f, app, &theme);
        return;
    }

    // -4 = 2 border chars + 2 for the "> " prefix
    let available_input_width = f.area().width.saturating_sub(4) as usize;
    let session_input = app
        .active_session()
        .map_or(String::new(), |s| s.input.clone());
    let text_lines = input_visual_lines(&session_input, available_input_width)
        .min(4)
        .max(1) as u16;
    let queue_extra: u16 = if app.command_queue.is_empty() { 0 } else { 1 };
    let input_height = text_lines + 2 + queue_extra; // +2 for top/bottom border; images shown as floating modal

    // Session tabs strip removed (cluttered the header). Switch sessions via the
    // /sessions picker, which shows an animated spinner for in-progress ones.
    let tab_height: u16 = 0;
    // Layout slots are always: [0]=topbar [1]=tabs(0h) [2]=chat [3]=input [4]=status
    // tab slot is 0-height — indices never change.
    let layout = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(2),
            Constraint::Length(tab_height),
            Constraint::Min(0),
            Constraint::Length(input_height),
            Constraint::Length(1),
        ])
        .split(f.area());

    // For SubAgentFull: show the sub-agent's session info in the standard topbar.
    let original_active = app.active_session_id.clone();
    if let SubAgentView::SubAgentFull(ref sid) = app.sub_agent_view.clone() {
        app.active_session_id = Some(sid.clone());
    }
    render_top_bar(f, layout[0], app, &theme);
    app.active_session_id = original_active;

    let _ = tab_height; // strip removed; slot kept 0-height to preserve indices

    // Swarm panel grid shows ONLY live members (PARTE 1): if the last running
    // member finished/closed while the user was in the grid, collapse back to
    // the normal chat layout instead of rendering an empty panel view. The
    // per-member ResponseComplete hook usually beats us to this same flip;
    // this is the catch-all for every other path (swarm_close, crashes, …).
    if matches!(app.sub_agent_view, SubAgentView::SubAgents)
        && app.live_sub_agents_ordered().is_empty()
    {
        app.return_to_sub_agent_parent();
        app.sub_agent_view = SubAgentView::Coordinator;
    }

    match &app.sub_agent_view.clone() {
        SubAgentView::SubAgents => {
            let grid_area = Rect::new(
                layout[2].x,
                layout[2].y,
                layout[2].width,
                layout[2].height.saturating_add(layout[3].height),
            );
            render_subagents_grid(f, grid_area, app, &theme);
            render_status_bar(f, layout[4], app, &theme);
            render_modals(f, app, &theme);
            return;
        }
        SubAgentView::SubAgentFull(sid) => {
            let sid = sid.clone();
            // Set sub-agent as active so chat and input render for it.
            let prev_active = app.active_session_id.clone();
            app.active_session_id = Some(sid.clone());
            render_subagent_full(f, layout[2], app, &sid, &theme);
            render_input_area(f, layout[3], app, &theme);
            render_status_bar(f, layout[4], app, &theme);
            app.active_session_id = prev_active;
            render_modals(f, app, &theme);
            return;
        }
        SubAgentView::Coordinator => {
            // fall through to normal rendering below
        }
    }

    // Coordinator view — split chat area for sub-agent cards
    let sub_agents = app.active_sub_agents_ordered();
    let card_area_height = (sub_agents.len() as u16 * 3).min(layout[2].height.saturating_sub(6));
    let chat_constraints = if card_area_height > 0 {
        vec![Constraint::Min(0), Constraint::Length(card_area_height)]
    } else {
        vec![Constraint::Min(0)]
    };
    let chat_split = Layout::default()
        .direction(Direction::Vertical)
        .constraints(chat_constraints)
        .split(layout[2]);

    render_chat_area(f, chat_split[0], app, &theme);
    if card_area_height > 0 {
        chat::render_subagent_cards(f, chat_split[1], app, &theme);
    }
    render_input_area(f, layout[3], app, &theme);
    render_status_bar(f, layout[4], app, &theme);

    if app.modal.is_none() {
        apply_selection_highlight(f, app, &theme);
    }

    // Popups (above input, below modal)
    render_image_chips_modal(f, layout[3], app, &theme);
    render_command_menu(f, layout[3], app, &theme);
    render_mention_popup(f, layout[3], app, &theme);
    render_mode_popup(f, layout[3], app, &theme);

    render_modals(f, app, &theme);
}

fn render_swarm_spawn_approval_modal(
    f: &mut Frame,
    app: &mut App,
    theme: &crate::tui::theme::Theme,
) {
    use ratatui::{
        style::Modifier,
        text::{Line, Span},
        widgets::{Block, BorderType, Borders, Clear, Paragraph, Wrap},
    };

    let area = centered_rect(60, 60, f.area());
    app.modal_rendered_area = Some(area);

    let m = match &app.modal {
        Some(AppModal::SwarmSpawnApproval(m)) => m,
        _ => return,
    };

    let title = if m.is_batch() {
        format!(" Swarm Spawn Approval — {} agents ", m.specs.len())
    } else {
        " Swarm Spawn Approval ".to_string()
    };
    let block = Block::default()
        .title(title)
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(ratatui::style::Style::default().fg(theme.accent));
    f.render_widget(Clear, area);
    f.render_widget(block, area);

    let inner = Block::default().borders(Borders::NONE).inner(area);

    let lines: Vec<Line> = if m.is_batch() {
        // Batch view: checkbox list; Enter approves the SELECTED subset.
        let mut lines = vec![];
        for (i, spec) in m.specs.iter().enumerate() {
            let checkbox = if m.selected.get(i).copied().unwrap_or(false) {
                "[x]"
            } else {
                "[ ]"
            };
            let cursor = if i == m.cursor { ">" } else { " " };
            let head_style = if i == m.cursor {
                ratatui::style::Style::default().add_modifier(Modifier::BOLD)
            } else {
                ratatui::style::Style::default()
            };
            lines.push(Line::from(Span::styled(
                format!(" {cursor} {checkbox} [{}]", spec.agent_type),
                head_style,
            )));
            let mut detail = format!("      {}", spec.objective);
            if !spec.workspace.is_empty() {
                detail.push_str(&format!("  ({})", spec.workspace));
            }
            lines.push(Line::from(Span::styled(
                detail,
                ratatui::style::Style::default().add_modifier(Modifier::DIM),
            )));
        }
        lines.push(Line::from(Span::raw("")));
        lines.push(Line::from(Span::styled(
            " [↑/↓] Move   [Space] Toggle   [Enter] Approve selected   [Esc] Reject all",
            ratatui::style::Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::DIM),
        )));
        lines
    } else {
        // Single-member view: the legacy compact card (Enter approves, Esc rejects).
        let spec = m.specs.first();
        let empty = String::new();
        let (agent_type, objective, workspace, description) = spec
            .map(|s| (&s.agent_type, &s.objective, &s.workspace, &s.description))
            .unwrap_or((&empty, &empty, &empty, &empty));
        vec![
            Line::from(Span::styled(
                format!(" Agent: {agent_type}"),
                ratatui::style::Style::default().add_modifier(Modifier::BOLD),
            )),
            Line::from(Span::raw(format!(" Workspace: {workspace}"))),
            Line::from(Span::raw("")),
            Line::from(Span::raw(" Objective:")),
            Line::from(Span::raw(format!("  {objective}"))),
            Line::from(Span::raw("")),
            Line::from(Span::raw(format!(" {description}"))),
            Line::from(Span::raw("")),
            Line::from(Span::styled(
                " [Enter] Approve    [Esc] Reject",
                ratatui::style::Style::default()
                    .fg(theme.accent)
                    .add_modifier(Modifier::DIM),
            )),
        ]
    };

    let text = ratatui::text::Text::from(lines);
    f.render_widget(Paragraph::new(text).wrap(Wrap { trim: false }), inner);
}

fn centered_rect(
    percent_x: u16,
    percent_y: u16,
    r: ratatui::layout::Rect,
) -> ratatui::layout::Rect {
    let popup_layout = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Percentage((100 - percent_y) / 2),
            Constraint::Percentage(percent_y),
            Constraint::Percentage((100 - percent_y) / 2),
        ])
// Removed from this history: it came from another project and was rewritten later.
}

fn render_modals(f: &mut Frame, app: &mut App, theme: &crate::tui::theme::Theme) {
    match app.modal.as_ref() {
        Some(AppModal::Tool(tool_modal)) => {
            let tm = tool_modal.clone();
            render_tool_modal(f, app, &tm, &theme);
        }
        Some(AppModal::ModelPicker(_)) => {
            render_model_picker_modal(f, app, &theme);
        }
        Some(AppModal::EffortPicker(_)) => {
            render_effort_picker_modal(f, app, &theme);
        }
        Some(AppModal::ProviderPicker(_)) => {
            render_provider_picker_modal(f, app, &theme);
        }
        Some(AppModal::ProviderCustom(_)) => {
            render_provider_custom_modal(f, app, &theme);
        }
        Some(AppModal::SessionPicker(_)) => {
            render_session_picker_modal(f, app, &theme);
        }
        Some(AppModal::McpActionPicker(_)) => {
            render_mcp_action_picker_modal(f, app, &theme);
        }
        Some(AppModal::McpRegistryPicker(_)) => {
            render_mcp_registry_picker_modal(f, app, &theme);
        }
        Some(AppModal::ImagePreview(_)) => {
            render_image_preview_modal(f, app, &theme);
        }
        Some(AppModal::SwarmSpawnApproval(_)) => {
            render_swarm_spawn_approval_modal(f, app, &theme);
        }
        Some(AppModal::RevertPicker(_)) => {
            render_revert_picker_modal(f, app, &theme);
        }
        Some(AppModal::AgentsList(_)) => {
            render_agents_list_modal(f, app, &theme);
        }
        Some(AppModal::AgentNew(_)) => {
            render_agent_new_modal(f, app, &theme);
        }
        Some(AppModal::AgentDeleteConfirm { .. }) => {
            render_agent_delete_confirm_modal(f, app, &theme);
        }
        Some(AppModal::Sync(_)) => {
            render_sync_modal(f, app, &theme);
        }
        Some(AppModal::Help(_)) => {
            render_help_modal(f, app, &theme);
        }
        None => {}
    }
}
