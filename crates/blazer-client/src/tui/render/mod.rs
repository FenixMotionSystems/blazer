pub mod activity;
pub mod chat;
pub mod height_cache;
pub mod input;
pub mod splash;
pub mod subagents;
pub mod toasts;
pub mod todos;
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
    render_chatgpt_modal, render_revert_picker_modal, render_session_picker_modal, render_sync_modal,
    render_task_models_modal, render_theme_picker_modal,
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

    // `/matrix` easter egg: full-screen rain replaces the UI for its duration.
    if app
        .matrix_started
        .is_some_and(|t| t.elapsed() < crate::tui::animation::MATRIX_DUR)
    {
        render_matrix_rain(f, app, &theme);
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

    // Coordinator view — split chat area for the todo strip and sub-agent cards
    let sub_agents = app.active_sub_agents_ordered();
    let card_area_height = (sub_agents.len() as u16 * 3).min(layout[2].height.saturating_sub(6));
    // The todo strip sits between the conversation and the sub-agent cards:
    // what the agent is working through, where you look for what it is doing.
    let todo_height = app
        .active_session()
        .map(|session| todos::strip_height(&session.todos, layout[2].height))
        .unwrap_or(0);
    let mut chat_constraints = vec![Constraint::Min(0)];
    if todo_height > 0 {
        chat_constraints.push(Constraint::Length(todo_height));
    }
    if card_area_height > 0 {
        chat_constraints.push(Constraint::Length(card_area_height));
    }
    let chat_split = Layout::default()
        .direction(Direction::Vertical)
        .constraints(chat_constraints)
        .split(layout[2]);

    render_chat_area(f, chat_split[0], app, &theme);
    let mut slot = 1;
    if todo_height > 0 {
        todos::render_todo_strip(f, chat_split[slot], app, &theme);
        slot += 1;
    }
    if card_area_height > 0 {
        chat::render_subagent_cards(f, chat_split[slot], app, &theme);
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

    // Last, so it lands on top of everything including modals. That is the
    // requirement, not an accident of ordering: the warning a modal raises has
    // to be readable while that modal is still open.
    app.toasts.expire(std::time::Instant::now());
    toasts::render_toasts(f, app, &theme);
}

fn render_swarm_spawn_approval_modal(
    f: &mut Frame,
    app: &mut App,
    theme: &crate::tui::theme::Theme,
) {
    use ratatui::{
        layout::{Constraint, Direction, Layout},
        style::{Modifier, Style},
        text::{Line, Span},
        widgets::{Block, BorderType, Borders, Clear, Paragraph, Wrap},
    };

    let m = match &app.modal {
        Some(AppModal::SwarmSpawnApproval(m)) => m,
        _ => return,
    };

    let title = if m.is_batch() {
        format!(" Swarm Spawn Approval — {} agents ", m.specs.len())
    } else {
        " Swarm Spawn Approval ".to_string()
    };

    // Width first — it does not depend on the content — so the lines can be
    // measured against the width they will actually be wrapped to, and the
    // height taken from the measurement instead of from a guess.
    //
    // The guess was `specs * 2 + 2`: one row for an agent's head and one for
    // its objective. Objectives run to several sentences and wrap to six or
    // eight rows apiece, so a four-agent batch asked for ten rows and needed
    // forty. The box came out a slot with the text scrolling inside it.
    let popup_width = (f.area().width as u32 * 70 / 100) as u16;
    let inner_width = popup_width.saturating_sub(2).max(1);

    let cursor = m.cursor;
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

    let text = ratatui::text::Text::from(lines.clone());
    let paragraph = Paragraph::new(text).wrap(Wrap { trim: false });

    // Now the box can be sized to what the text really occupies: the wrapped
    // count plus the two border rows, never under ten, never over 80% of the
    // screen (past that it stops being a dialogue and starts being the page).
    let wrapped = paragraph.line_count(inner_width) as u16;
    let max_h = (f.area().height as u32 * 80 / 100) as u16;
    let target_h = wrapped
        .saturating_add(2)
        .max(10)
        .min(max_h.max(10))
        .min(f.area().height);

    let popup_v = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(f.area().height.saturating_sub(target_h) / 2),
            Constraint::Length(target_h),
            Constraint::Length(f.area().height.saturating_sub(target_h) / 2),
        ])
        .split(f.area());
    let popup_h = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage(15),
            Constraint::Percentage(70),
            Constraint::Percentage(15),
        ])
        .split(popup_v[1]);
    let area = popup_h[1];
    app.modal_rendered_area = Some(area);

    let block = Block::default()
        .title(title)
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        // The interior is painted in the theme's own background. Without this
        // the cleared cells keep the terminal's default, which on most themes
        // is a different shade from the chat behind it — the panel read as a
        // lighter grey card floating over a black transcript.
        .style(Style::default().bg(theme.bg))
        .border_style(Style::default().fg(theme.accent));
    f.render_widget(Clear, area);
    f.render_widget(block.clone(), area);

    // P1a — use the block's own inner() so the title and 4 borders are
    // respected (Block::default().borders(NONE).inner(area) returns area
    // unchanged, which is exactly the bug that ate the title row).
    let inner = block.inner(area);

    // P1c — auto-scroll so the cursor's head line stays visible. Compute
    // total wrapped line count and the cursor's wrapped offset, then
    // scroll the paragraph so the cursor lands near the bottom of the
    // viewport. For the single view the content always fits, so this
    // is a no-op.
    let inner_h = inner.height as usize;
    let inner_w = inner.width;
    let total_lines = if inner_w >= 1 {
        paragraph.line_count(inner_w)
    } else {
        0
    };
    let scroll_y: u16 = if m.is_batch() && total_lines > inner_h && inner_h > 0 {
        let head_unwrapped = cursor.saturating_mul(2);
        let head_lines = if inner_w >= 1 && head_unwrapped <= lines.len() {
            Paragraph::new(lines[..head_unwrapped].to_vec())
                .wrap(Wrap { trim: false })
                .line_count(inner_w)
        } else {
            0
        };
        // Pin the cursor near the bottom (one line of headroom) so the
        // detail line underneath it is visible too.
        let desired_top = head_lines.saturating_sub(inner_h.saturating_sub(2));
        let max_top = total_lines.saturating_sub(inner_h);
        desired_top.min(max_top).min(u16::MAX as usize) as u16
    } else {
        0
    };

    // P1d — paint a solid background so chat artefacts don't bleed in.
    let styled = paragraph
        .scroll((scroll_y, 0))
        .style(Style::default().bg(theme.bg));
    f.render_widget(styled, inner);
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
        Some(AppModal::ChatGpt(_)) => {
            render_chatgpt_modal(f, app, &theme);
        }
        Some(AppModal::Help(_)) => {
            render_help_modal(f, app, &theme);
        }
        Some(AppModal::ThemePicker(_)) => {
            render_theme_picker_modal(f, app, &theme);
        }
        Some(AppModal::TaskModels(_)) => {
            render_task_models_modal(f, app, &theme);
        }
        None => {}
    }
}

#[cfg(test)]
mod swarm_spawn_approval_render_tests {
    use super::*;
    use crate::tui::modals::{SwarmSpawnApprovalModal, SwarmSpawnMemberSpec};
    use crate::tui::theme::Theme;
    use ratatui::{backend::TestBackend, Terminal};

    fn spec(objective: &str) -> SwarmSpawnMemberSpec {
        SwarmSpawnMemberSpec {
            agent_type: "investigate".into(),
            objective: objective.into(),
            workspace: "/tmp/w".into(),
            description: String::new(),
        }
    }

    fn render_with_size(w: u16, h: u16) -> (String, ratatui::layout::Rect, usize) {
        let mut app = App::default();
        let long = "investigate deeply the long objective to see how the modal wraps content ";
        let specs: Vec<SwarmSpawnMemberSpec> = (0..6).map(|_| spec(long)).collect();
        let modal = SwarmSpawnApprovalModal::new("t1".into(), "s1".into(), specs);
        app.modal = Some(AppModal::SwarmSpawnApproval(modal));
        let theme = Theme::default();
        let backend = TestBackend::new(w, h);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|f| render_swarm_spawn_approval_modal(f, &mut app, &theme))
            .unwrap();
        let area = app.modal_rendered_area.expect("modal area recorded");
        let buffer_width = w as usize;
        let screen: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        (screen, area, buffer_width)
    }

    #[test]
    fn long_objectives_get_a_tall_box_not_a_slot() {
        // Six agents whose objectives wrap to several rows each. The height
        // used to be `specs * 2 + 2` — one row per head, one per objective —
        // so this asked for fourteen rows and needed far more. On a tall
        // terminal the box came out a thin slot with the text scrolling
        // inside it, which is how Javiju saw it: "super fino".
        let (_screen, area, _buf_w) = render_with_size(120, 60);

        assert!(
            area.height > 14,
            "the box was sized by the old guess, not by the text: {}",
            area.height
        );
        // Still a dialogue, not the whole screen.
        assert!(area.height <= 48, "taller than 80% of 60 rows: {}", area.height);
    }

    #[test]
    fn a_short_terminal_still_clamps_instead_of_overflowing() {
        // The measurement must never win over the screen it has to fit in.
        let (_screen, area, _buf_w) = render_with_size(80, 20);

        assert!(area.height <= 20, "drew past the terminal: {}", area.height);
        assert!(area.y + area.height <= 20, "bottom fell off the screen");
    }

    #[test]
    fn title_sits_on_its_own_row_inside_the_top_border() {
        let (screen, area, buf_w) = render_with_size(80, 24);
        // The first row of the rendered area is the top border. The
        // title spans it (BorderType::Rounded) so the row contains the
        // "─" framing plus the title text. The very next row is the
        // start of the inner area — its first and last cells are the
        // left/right borders, with content between. The bug was that
        // the Paragraph painted over the title and the left/right
        // borders, so a checkbox label was appearing on the title row.
        let row_len = area.width as usize;
        let area_x = area.x as usize;
        let area_y = area.y as usize;
        let top_row: String = screen
            .chars()
            .skip(area_y * buf_w + area_x)
            .take(row_len)
            .collect();
        // Top row should be the title row, NOT a checkbox row.
        assert!(
            top_row.contains("Swarm Spawn Approval"),
            "top border row should carry the title, got: {top_row:?}",
        );
        assert!(
            !top_row.contains("[x]") && !top_row.contains("[ ]"),
            "title row should not also contain a checkbox, got: {top_row:?}",
        );
    }

    #[test]
    fn no_content_overlaps_bottom_border_with_many_specs() {
        let (screen, area, buf_w) = render_with_size(200, 50);
        // The last row of the modal area is the bottom border. It must
        // not contain any non-border text from the spec list.
        let row_len = area.width as usize;
        let last_row: String = screen
            .chars()
            .skip((area.y as usize + area.height as usize - 1) * buf_w + area.x as usize)
            .take(row_len)
            .collect();
        assert!(
            !last_row.contains("[x]") && !last_row.contains("[ ]"),
            "bottom border should be clean, got: {last_row:?}",
        );
    }

    #[test]
    fn cursor_stays_visible_when_content_overflows_small_terminal() {
        // 80x24 with 6 specs: the content still won't all fit on a 70%
        // wide × ~14-row inner, so auto-scroll must keep the cursor on
        // screen. We assert the cursor head appears somewhere in the
        // buffer.
        let (screen, _area, _buf_w) = render_with_size(80, 24);
        // cursor=0 means the first spec is selected, so its checkbox
        // should be visible somewhere.
        assert!(
            screen.contains("[x]"),
            "selected checkbox should be visible in the modal viewport",
        );
    }
}
