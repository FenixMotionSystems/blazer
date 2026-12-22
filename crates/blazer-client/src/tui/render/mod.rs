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
    render_chatgpt_modal, render_effort_picker_modal, render_help_modal,
    render_image_preview_modal, render_mcp_action_picker_modal, render_mcp_registry_picker_modal,
    render_model_picker_modal, render_provider_custom_modal, render_provider_picker_modal,
    render_rewind_picker_modal, render_session_picker_modal, render_sync_modal,
    render_tools_modal,
    render_task_models_modal, render_theme_picker_modal,
};
use crate::tui::tools_ui::render_tool_modal;
use crate::tui::{App, SubAgentView};
use ratatui::{
    layout::{Constraint, Direction, Layout, Rect},
    Frame,
};

fn input_visual_lines(input: &str, cursor: usize, available_width: usize) -> usize {
    if available_width == 0 {
        return 1;
    }
    let mut chars: Vec<char> = input.chars().collect();
    if cursor >= input.len() {
        chars.push('\u{00a0}');
    }
    wrap_char_ranges(&chars, available_width).len().max(1)
}

// ── Per-section frame timing ────────────────────────────────────────────────
// Opt-in, same env var as the frame aggregate. The aggregate said 71 ms with
// five messages in the transcript and nothing else to go on; this says which
// part of the frame it went in. Off by default so an untraced run pays one
// relaxed atomic load per section.
//
// Records elapsed nanoseconds only. No chat text, no tool output, no input.
const SECTION_LABELS: &[&str] = &[
    "top_bar",
    "chat_area",
    "todo_strip",
    "subagent_cards",
    "input_area",
    "status_bar",
    "selection",
    "popups",
    "modals",
    "toasts",
    // Outside `ui`: the per-frame cache refresh and the terminal write. Left
    // out, they were the part of a 51 ms frame nobody could see (2026-10-08).
    "ctx_spend",
    "ctx_prompt",
    "ctx_entries",
    "ctx_text",
    "terminal_draw",
    "terminal_title",
    "chat_window_build",
    "chat_paragraph",
];

pub(crate) const SECTION_CTX_SPEND: usize = 10;
pub(crate) const SECTION_CTX_PROMPT: usize = 11;
pub(crate) const SECTION_CTX_ENTRIES: usize = 12;
pub(crate) const SECTION_CTX_TEXT: usize = 13;
pub(crate) const SECTION_TERMINAL_DRAW: usize = 14;
pub(crate) const SECTION_TERMINAL_TITLE: usize = 15;
pub(crate) const SECTION_CHAT_WINDOW_BUILD: usize = 16;
pub(crate) const SECTION_CHAT_PARAGRAPH: usize = 17;

static SECTION_TRACE_ON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static SECTION_NS: [std::sync::atomic::AtomicU64; 18] =
    [const { std::sync::atomic::AtomicU64::new(0) }; 18];

/// Transcript layout outcomes since the last report.
///
/// Height pass: a cached row count (`HEIGHT_HIT`), a message measured again
/// (`HEIGHT_MISS`), or one that cannot be cached because a tool is running
/// (`HEIGHT_UNCACHEABLE`). Line pass, only for messages on screen: the lines
/// came from the line cache (`LINE_HIT`), or the markdown and wrapping were
/// done again (`LINE_BUILD`). A frame where nothing changed should report
/// heights and lines, and no misses, no builds.
pub(crate) static CHAT_CACHE_COUNTS: [std::sync::atomic::AtomicU64; 5] =
    [const { std::sync::atomic::AtomicU64::new(0) }; 5];

pub(crate) const HEIGHT_HIT: usize = 0;
pub(crate) const HEIGHT_MISS: usize = 1;
pub(crate) const HEIGHT_UNCACHEABLE: usize = 2;
pub(crate) const LINE_HIT: usize = 3;
pub(crate) const LINE_BUILD: usize = 4;

pub(crate) fn count_chat_cache(slot: usize) {
    if SECTION_TRACE_ON.load(std::sync::atomic::Ordering::Relaxed) {
        CHAT_CACHE_COUNTS[slot].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
}

pub(crate) fn take_chat_cache_counts() -> [u64; 5] {
    let mut out = [0u64; 5];
    for (i, slot) in out.iter_mut().enumerate() {
        *slot = CHAT_CACHE_COUNTS[i].swap(0, std::sync::atomic::Ordering::Relaxed);
    }
    out
}

pub(crate) fn enable_section_timing() {
    SECTION_TRACE_ON.store(true, std::sync::atomic::Ordering::Relaxed);
}

pub(crate) fn section_timings() -> Vec<(&'static str, f64)> {
    SECTION_LABELS
        .iter()
        .enumerate()
        .map(|(i, label)| {
            let ns = SECTION_NS[i].swap(0, std::sync::atomic::Ordering::Relaxed);
            (*label, ns as f64 / 1_000_000.0)
        })
        .collect()
}

/// Run one section of the frame, timing it when the trace is on.
pub(crate) fn timed<T>(idx: usize, body: impl FnOnce() -> T) -> T {
    if !SECTION_TRACE_ON.load(std::sync::atomic::Ordering::Relaxed) {
        return body();
    }
    let t = std::time::Instant::now();
    let out = body();
    SECTION_NS[idx].fetch_add(
        t.elapsed().as_nanos() as u64,
        std::sync::atomic::Ordering::Relaxed,
    );
    out
}

/// Below this many rows the composer keeps every row it has and the mode rides
/// its bottom border: the chat is what a short window cannot afford to lose.
const MODE_LINE_NEEDS_ROWS: u16 = 18;

/// The line the session's mode lives on: a row of its own when the layout gave
/// it one, on the composer's border when it did not.
fn render_the_mode_line(
    f: &mut Frame,
    input_area: Rect,
    own_row: Rect,
    chosen: bool,
    app: &App,
    theme: &crate::tui::theme::Theme,
) {
    if chosen {
        render_mode_line(f, own_row, app, theme);
    } else {
        render_mode_line_on_the_border(f, input_area, app, theme);
    }
}

/// Paint the frame, then tell it which cells are links.
///
/// The links (`[Image 1]` and the chips, lote 152) are never written into the
/// text: a `Line`'s width counts characters, and the sequences are put into the
/// byte stream by the backend instead (`rehome::Rehome`). What this leaves
/// behind is two lists that cannot disagree — the cells a link covers, for the
/// terminal, and the cells a Ctrl+click opens, for us.
pub fn ui(f: &mut Frame, app: &mut App) {
    app.marker_scopes.clear();
    app.chip_links.clear();
    app.ready_opens.clear();
    app.open_regions.clear();
    paint(f, app);
    let links = crate::tui::open_with::frame_links(
        f.buffer_mut(),
        &app.marker_scopes,
        &app.chip_links,
        &app.ready_opens,
    );
    if let Ok(mut slot) = app.links.lock() {
        *slot = links.spans;
    }
    app.open_regions = links.open;
}

fn paint(f: &mut Frame, app: &mut App) {
    let theme = app.theme.clone();

    // P7d — the wheel dispatches by cursor position against these rects, so a
    // rect that outlives its panel steals the wheel from whatever is drawn in
    // its place. Cleared HERE, once per frame, rather than inside
    // `render_subagents_grid`: that function returns early when the last
    // member goes idle, and `ui` then collapses the view back to the
    // coordinator — so the rects of a finished swarm survived, covering the
    // coordinator's own chat, and every wheel tick in the parent scrolled a
    // dead sub-agent's session instead. Reported live 2026-09-14: "scroll roto
    // al volver al padre", and only in the padre, because in the grid the
    // rects still matched the panels under them.
    app.swarm_panel_rects.clear();
    // Panel geometry is per frame too: a panel that left the grid must not
    // keep answering for the bar at its old coordinates.
    app.scroll_areas.clear();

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
    let session_cursor = app.active_session().map_or(0, |s| s.input_cursor);
    let text_lines = input_visual_lines(&session_input, session_cursor, available_input_width)
        .min(4)
        .max(1) as u16;
    let queue_extra: u16 = if app.command_queue().is_empty() { 0 } else { 1 };
    // A connector waiting for a sign-in gets one row of its own, above the box
    // and never inside it: the sentence has to be readable whole, and the box
    // keeps the rows the person is typing into.
    // The row belongs to the line, not to one of the two places a waiting
    // connector can come from: this machine's (a browser here) and the
    // server's (a browser there) get the same row above the box.
    let sign_in_extra: u16 = if app.mcp_sign_in_notice().is_some() {
        1
    } else {
        0
    };
    let input_height = text_lines + 2 + queue_extra + sign_in_extra; // +2 for top/bottom border; images shown as floating modal
    // The mode line costs a row when the terminal can spare one, and rides the
    // composer's bottom border when it cannot: a 12-row window has no row to
    // give, and the mode is the last thing that should go (07-12).
    let mode_line_own_row = f.area().height >= MODE_LINE_NEEDS_ROWS;
    let mode_line_height: u16 = u16::from(mode_line_own_row);

    // Session tabs strip removed (cluttered the header). Switch sessions via the
    // /sessions picker, which shows an animated spinner for in-progress ones.
    let tab_height: u16 = 0;
    // Layout slots are always: [0]=topbar [1]=tabs(0h) [2]=chat [3]=input
    // [4]=mode line (0h on a short terminal) [5]=status. The tab slot is
    // 0-height — indices never change.
    let layout = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(2),
            Constraint::Length(tab_height),
            Constraint::Min(0),
            Constraint::Length(input_height),
            Constraint::Length(mode_line_height),
            Constraint::Length(1),
        ])
        .split(f.area());

    // Whose session the top bar describes — model, context, token counts.
    // SubAgentFull is the member's own window. In the overview the answer is
    // the HIGHLIGHTED panel, the one Alt walks between: the header is the only
    // place with room for "what is it doing and how much context does it have",
    // and pointing it at the coordinator instead made every panel look alike.
    let original_active = app.active_session_id.clone();
    match &app.sub_agent_view.clone() {
        SubAgentView::SubAgentFull(sid) => app.active_session_id = Some(sid.clone()),
        SubAgentView::SubAgents => {
            if let Some(focus) = app.sub_agent_focus.clone() {
                if app.sessions.contains_key(&focus) {
                    app.active_session_id = Some(focus);
                }
            }
        }
        SubAgentView::Coordinator => {}
    }
    timed(0, || render_top_bar(f, layout[0], app, &theme));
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
                layout[2]
                    .height
                    .saturating_add(layout[3].height)
                    .saturating_add(layout[4].height),
            );
            render_subagents_grid(f, grid_area, app, &theme);
            timed(5, || render_status_bar(f, layout[5], app, &theme));
            timed(8, || render_modals(f, app, &theme));
            return;
        }
        SubAgentView::SubAgentFull(sid) => {
            let sid = sid.clone();
            // Set sub-agent as active so chat and input render for it.
            let prev_active = app.active_session_id.clone();
            app.active_session_id = Some(sid.clone());
            render_subagent_full(f, layout[2], app, &sid, &theme);
            timed(4, || render_input_area(f, layout[3], app, &theme));
            render_the_mode_line(f, layout[3], layout[4], mode_line_own_row, app, &theme);
            render_status_bar(f, layout[5], app, &theme);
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
    // While the agent waits for an answer the question needs every row the chat
    // has (heading, wrapped text, up to eight options): the strip is context,
    // the question is blocking.
    let todo_height = app
        .active_session()
        .filter(|session| session.pending_user_question.is_none())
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

    timed(1, || render_chat_area(f, chat_split[0], app, &theme));
    let mut slot = 1;
    if todo_height > 0 {
        timed(2, || {
            todos::render_todo_strip(f, chat_split[slot], app, &theme)
        });
        slot += 1;
    }
    if card_area_height > 0 {
        timed(3, || {
            chat::render_subagent_cards(f, chat_split[slot], app, &theme)
        });
    }
    render_input_area(f, layout[3], app, &theme);
    render_the_mode_line(f, layout[3], layout[4], mode_line_own_row, app, &theme);
    render_status_bar(f, layout[5], app, &theme);

    if app.modal.is_none() {
        timed(6, || apply_selection_highlight(f, app, &theme));
    }

    // Popups (above input, below modal)
    timed(7, || render_image_chips_modal(f, layout[3], app, &theme));
    render_command_menu(f, layout[3], app, &theme);
    render_mention_popup(f, layout[3], app, &theme);
    render_mode_popup(f, layout[3], app, &theme);

    render_modals(f, app, &theme);

    // Last, so it lands on top of everything including modals. That is the
    // requirement, not an accident of ordering: the warning a modal raises has
    // to be readable while that modal is still open.
    timed(9, || app.toasts.expire(std::time::Instant::now()));
    toasts::render_toasts(f, app, &theme);
}

fn render_swarm_spawn_approval_modal(
    f: &mut Frame,
    app: &mut App,
    theme: &crate::tui::theme::Theme,
) {
    use crate::tui::modals::hints;
    use ratatui::{
        style::{Modifier, Style},
        text::{Line, Span},
        widgets::{Clear, Paragraph, Wrap},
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

    // The same box every other picker gets.
    //
    // This one used to size itself, badly: `specs * 2 + 2` assumed one row for
    // an agent's head and one for its objective, but objectives run to several
    // sentences and wrap to six or eight rows apiece — so a four-agent batch
    // asked for ten rows and needed forty, and the modal came out a slot with
    // the text scrolling inside it. Measuring the text properly would fix the
    // arithmetic and still leave this the one modal whose shape moves around.
    // A standard box is simpler and matches everything else; the content
    // scrolls when it does not fit, which every other list already does.
    let area = crate::tui::modals::centered_rect(70, 70, f.area());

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
            // Coloured the way the other pickers colour a row, instead of one
            // undifferentiated white line: the cursor and the tick in the
            // accent, the agent's role in the primary, so the eye finds where
            // it is and what each entry is without reading the words.
            let marker_style = if i == m.cursor {
                Style::default()
                    .fg(theme.accent)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(theme.fg_dim)
            };
            lines.push(Line::from(vec![
                Span::styled(format!(" {cursor} "), marker_style),
                Span::styled(
                    format!("{checkbox} "),
                    Style::default().fg(if m.selected.get(i).copied().unwrap_or(false) {
                        theme.success
                    } else {
                        theme.fg_dim
                    }),
                ),
                Span::styled(
                    spec.agent_type.clone(),
                    head_style.fg(theme.primary).add_modifier(Modifier::BOLD),
                ),
            ]));
            let mut detail = format!("      {}", spec.objective);
            if !spec.workspace.is_empty() {
                detail.push_str(&format!("  ({})", spec.workspace));
            }
            lines.push(Line::from(Span::styled(
                detail,
                ratatui::style::Style::default().add_modifier(Modifier::DIM),
            )));
        }
        // No legend line here any more — it rides the bottom border, where a
        // long list cannot scroll it out of sight.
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

    app.modal_rendered_area = Some(area);

    // Hints on the bottom border, like every other picker.
    //
    // They used to be the LAST line of the content, which works only while the
    // content fits. Five agents with real objectives scroll for pages, so the
    // legend was pushed off the bottom and the modal appeared to have none at
    // all — the one modal you reach without knowing how you got there.
    //
    // `picker_block` also paints no background, which is the right answer here:
    // nothing else in the interface paints one either, so the chat behind shows
    // the terminal's own. Setting `theme.bg` on this block is what made the
    // panel a lighter card floating over a darker transcript — that comment
    // claimed to be fixing the mismatch and was causing it.
    let space_word = hints::word(&app.lang, hints::label::SPACE);
    let legend = hints::Legend::new(
        &app.lang,
        &[
            ("↑↓", hints::label::MOVE),
            (space_word.as_str(), hints::label::MARK),
            ("Enter", hints::label::APPROVE),
            ("Esc", hints::label::REJECT),
        ],
    );
    let block = hints::picker_block(title.trim(), &legend.hints(), area.width, theme);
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
    // Only a list drawn THIS frame may be hit-tested.
    app.modal_list = None;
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
        Some(AppModal::RewindPicker(_)) => {
            render_rewind_picker_modal(f, app, &theme);
        }
        Some(AppModal::Tools(_)) => {
            render_tools_modal(f, app, &theme);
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
        Some(AppModal::Status(_)) => {
            crate::tui::app_status_modal::render_status_modal(f, app, &theme);
        }
        Some(AppModal::ThemePicker(_)) => {
            render_theme_picker_modal(f, app, &theme);
        }
        Some(AppModal::TaskModels(_)) => {
            render_task_models_modal(f, app, &theme);
        }
        Some(AppModal::GenerationTiers(_)) => {
            crate::tui::app_generation_tiers_modal::render_generation_tiers_modal(f, app, &theme);
        }
        Some(AppModal::KeyEntry(_)) => {
            crate::tui::app_key_entry::render_key_entry_modal(f, app, &theme);
        }
        Some(AppModal::Cost(_)) => {
            crate::tui::app_cost_modal::render_cost_modal(f, app, &theme);
        }
        Some(AppModal::GenerationApproval(_)) => {
            crate::tui::app_generation_approval::render_generation_approval_modal(f, app, &theme);
        }
        Some(AppModal::RemotePrompt(_)) => {
            crate::tui::modals::render_remote_prompt_modal(f, app, &theme);
        }
        Some(AppModal::PeerHeld(_)) => {
            crate::tui::app_peers::render_peer_held_modal(f, app, &theme);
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
    fn the_legend_survives_a_list_too_long_to_fit() {
        // It used to be the LAST line of the content, so five agents with real
        // objectives pushed it off the bottom and the modal looked as though it
        // had no shortcuts at all. On the border it cannot be scrolled away.
        // `render_with_size` builds six long specs on purpose.
        let (screen, _area, _buf_w) = render_with_size(120, 30);

        assert!(
            screen.contains("mover") && screen.contains("Esc"),
            "the legend is not on screen with a list that overflows"
        );
    }

    #[test]
    fn the_box_is_the_standard_one_every_other_picker_gets() {
        // It used to size itself from `specs * 2 + 2`, which assumed an
        // objective fits on one row. They wrap to six or eight, so a batch
        // asked for ten rows and needed forty — "super fino". It now takes the
        // same 70×70 box as the rest and scrolls when the content is longer.
        for (w, h) in [(120u16, 60u16), (80, 24)] {
            let (_screen, area, _buf_w) = render_with_size(w, h);
            let expected =
                crate::tui::modals::centered_rect(70, 70, ratatui::layout::Rect::new(0, 0, w, h));
            assert_eq!(area, expected, "not the standard box at {w}x{h}");
        }
    }

    #[test]
    fn a_short_terminal_never_draws_past_the_screen() {
        let (_screen, area, _buf_w) = render_with_size(80, 20);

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

/// The connector that wants a sign-in says so on the screen, in the words the
/// person reads: one row above the input, in the language in force. Nothing
/// opens a browser here — the test only looks at the frame.
#[cfg(test)]
mod mcp_sign_in_render_tests {
    use super::*;
    use ratatui::{backend::TestBackend, Terminal};

    fn screen_with(lang: unic_langid::LanguageIdentifier) -> String {
        screen_of(lang, vec!["linear".to_string()], Vec::new())
    }

    /// The screen of a session with one connector waiting: this machine's, the
    /// server's, or one of each.
    fn screen_of(
        lang: unic_langid::LanguageIdentifier,
        local: Vec<String>,
        remote: Vec<String>,
    ) -> String {
        let mut app = App::default();
        app.startup_complete = true;
        app.lang = lang;
        app.mcp_sign_ins = local;
        app.mcp_server_sign_ins = remote;
        let backend = TestBackend::new(120, 30);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| ui(f, &mut app)).unwrap();
        terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect()
    }

    #[test]
    fn the_notice_is_on_the_screen_and_asks_for_the_browser_in_both_languages() {
        let spanish = screen_with(crate::tui::i18n::lang_es());
        assert!(
            spanish.contains(
                "El conector linear pide iniciar sesión. Pulsa Enter para abrir el navegador."
            ),
            "the Spanish notice is not on the screen:\n{spanish}"
        );

        let english = screen_with(crate::tui::i18n::lang_en());
        assert!(
            english.contains(
                "Connector linear needs you to sign in. Press Enter to open your browser."
            ),
            "the English notice is not on the screen:\n{english}"
        );
    }

    /// A connector of the server's is waiting for a browser on the server, so
    /// the line says where the login is done instead of offering Enter — that
    /// key opens nothing here (lote 119).
    #[test]
    fn a_connector_of_the_server_says_the_login_is_done_in_the_web_in_both_languages() {
        let spanish = screen_of(
            crate::tui::i18n::lang_es(),
            Vec::new(),
            vec!["cloudflare".to_string()],
        );
        assert!(
            spanish.contains(
                "El conector cloudflare del servidor pide iniciar sesión. Se hace desde la web: Ajustes → MCP."
            ),
            "the Spanish notice of a server connector is not on the screen:\n{spanish}"
        );
        assert!(
            !spanish.contains("Pulsa Enter"),
            "a server connector was offered a browser this machine cannot open:\n{spanish}"
        );

        let english = screen_of(
            crate::tui::i18n::lang_en(),
            Vec::new(),
            vec!["cloudflare".to_string()],
        );
        assert!(
            english.contains(
                "Connector cloudflare of the server needs you to sign in. That is done in the web: Settings → MCP."
            ),
            "the English notice of a server connector is not on the screen:\n{english}"
        );
        assert!(
            !english.contains("Press Enter"),
            "a server connector was offered a browser this machine cannot open:\n{english}"
        );
    }

    /// One line, and this machine's connector is the one it names: that is the
    /// one Enter can act on.
    #[test]
    fn the_local_connector_is_the_one_that_gets_the_line() {
        let screen = screen_of(
            crate::tui::i18n::lang_es(),
            vec!["linear".to_string()],
            vec!["cloudflare".to_string()],
        );
        assert!(screen.contains("El conector linear pide iniciar sesión"), "{screen}");
        assert!(
            !screen.contains("cloudflare del servidor"),
            "two notices on one line:\n{screen}"
        );
    }

    #[test]
    fn no_connector_waiting_means_no_extra_row() {
        let mut app = App::default();
        app.startup_complete = true;
        let backend = TestBackend::new(120, 30);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| ui(f, &mut app)).unwrap();
        let quiet: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(
            !quiet.contains("pide iniciar sesión"),
            "a notice nobody asked for:\n{quiet}"
        );
    }
}

#[cfg(test)]
mod swarm_panel_rect_lifetime_tests {
    use super::*;
    use crate::tui::session_state::TuiSessionState;
    use ratatui::{backend::TestBackend, Terminal};

    fn draw(app: &mut App) {
        let backend = TestBackend::new(100, 30);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| ui(f, app)).unwrap();
    }

    // Reported live 2026-09-14: "sigo con scroll roto al volver al padre desde
    // alt w". The swarm panel rects are the wheel's dispatch table — a hit
    // scrolls THAT panel's session instead of the active one. They were only
    // ever cleared inside `render_subagents_grid`, which returns early the
    // moment the last member goes idle, and `ui` then collapses the view back
    // to the coordinator. So a finished swarm's rects stayed on the table,
    // covering the coordinator's own chat, and every wheel tick in the parent
    // moved a dead sub-agent's transcript instead. Only the parent, because in
    // the grid the rects still matched the panels drawn under them.
    #[test]
    fn a_finished_swarm_leaves_no_rects_to_steal_the_parents_wheel() {
        let mut app = App::default();
        app.startup_complete = true;
        let coord = app
            .active_session_id
            .clone()
            .expect("default active session");

        // The coordinator needs a transcript taller than the viewport, or
        // there is no scroll for the wheel to steal in the first place.
        if let Some(s) = app.sessions.get_mut(&coord) {
            for i in 0..60 {
                s.messages.push(blazer_common::ChatMessage {
                    id: format!("coord-{i}"),
                    role: blazer_common::MessageRole::Assistant,
                    content: format!("linea de coordinador numero {i}"),
                    thinking: None,
                    tools: vec![],
                    attachments: vec![],
                    timestamp: chrono::Utc::now(),
                    kind: None,
                });
            }
            s.scroll_offset = 30;
            s.last_max_scroll = 100;
        }

        let mut child = TuiSessionState::new("child".into());
        child.is_subagent = true;
        child.parent_session_id = Some(coord.clone());
        child.spawned_at = Some(std::time::Instant::now());
        child.is_agent_running = true; // live → gets a panel
        app.sessions.insert("child".into(), child);
        app.sub_agent_view = SubAgentView::SubAgents;

        draw(&mut app);
        assert!(
            !app.swarm_panel_rects.is_empty(),
            "the live member must register a panel rect to begin with"
        );

        // The member finishes. `ui` collapses back to the coordinator and
        // `render_subagents_grid` is never reached again.
        app.sessions.get_mut("child").unwrap().is_agent_running = false;
        draw(&mut app);

        assert!(
            matches!(app.sub_agent_view, SubAgentView::Coordinator),
            "the view must collapse once no member is live"
        );
        assert!(
            app.swarm_panel_rects.is_empty(),
            "a finished swarm left {} rect(s) behind; the wheel will dispatch \
             the parent's scroll to a dead sub-agent",
            app.swarm_panel_rects.len()
        );

        // The symptom itself: a wheel tick over the chat must move the
        // coordinator, not the corpse.
        let child_before = app.sessions["child"].scroll_offset;
        app.wheel_scroll_under_cursor(50, 15, -3);
        assert_eq!(
            app.sessions["child"].scroll_offset, child_before,
            "the wheel reached a finished sub-agent's session"
        );
        assert!(
            app.scroll_anim.is_some(),
            "the wheel must smooth-scroll the coordinator's own transcript"
        );
    }
}

#[cfg(test)]
mod ask_user_screen_tests {
    use super::*;
    use blazer_common::{ToolExecution, ToolExecutionResult, ToolMetadata, ToolStatus};
    use blazer_core::todo::{TodoItem, TodoPriority, TodoStatus};
    use ratatui::{backend::TestBackend, Terminal};

    fn todo(id: u32, status: TodoStatus) -> TodoItem {
        TodoItem {
            id,
            title: format!("tarea {id}"),
            status,
            priority: TodoPriority::Medium,
            created_at: 0,
            completed_at: None,
        }
    }

    const QUESTION: &str = "¿Qué vía seguimos con el arreglo?";

    fn question_args() -> serde_json::Value {
        serde_json::json!({"question": QUESTION, "options": ["Vía lenta", "Vía rápida"]})
    }

    /// The output the agent really records for an answered `ask_user`.
    fn answered_output(answer: &str, selected: Option<usize>) -> String {
        let request = blazer_core::tools::parse_ask_user_request(&question_args()).unwrap();
        blazer_core::tools::render_ask_user_response(&request, answer, selected)
    }

    fn ask_user_tool(output: String, success: bool) -> ToolExecution {
        ToolExecution {
            id: "ask-1".into(),
            tool_name: "ask_user".into(),
            args: question_args(),
            status: if success {
                ToolStatus::Success { duration_ms: 5 }
            } else {
                ToolStatus::Error {
                    message: "failed".into(),
                }
            },
            result: Some(ToolExecutionResult {
                success,
                output,
                error: None,
                metadata: ToolMetadata::default(),
            }),
        }
    }

    fn screen(app: &mut App, w: u16, h: u16) -> Vec<String> {
        let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
        // Two frames: the first primes the scroll bookkeeping, as live.
        for _ in 0..2 {
            terminal.draw(|f| ui(f, app)).unwrap();
        }
        let buf = terminal.backend().buffer().clone();
        (0..h)
            .map(|y| {
                (0..w)
                    .map(|x| buf[(x, y)].symbol().to_string())
                    .collect::<String>()
            })
            .collect()
    }

    fn app_with_todos() -> App {
        let mut app = App::default();
        app.startup_complete = true;
        let s = app.active_session_mut().unwrap();
        s.todos = vec![
            todo(1, TodoStatus::Done),
            todo(2, TodoStatus::Pending),
            todo(3, TodoStatus::Pending),
            todo(4, TodoStatus::Pending),
            todo(5, TodoStatus::Pending),
            todo(6, TodoStatus::Pending),
        ];
        app
    }

    fn joined(rows: &[String]) -> String {
        rows.join("\n")
    }

    fn long_question(app: &mut App) {
        let s = app.active_session_mut().unwrap();
        s.pending_user_question = Some(crate::tui::models::PendingUserQuestion {
            question: "¿Cómo prefieres que siga con el arreglo? Hay varias vías y conviene \
                       decidir antes de tocar nada más en el árbol de trabajo"
                .into(),
            options: (1..=7).map(|i| format!("Opción {i}")).collect(),
            allow_freeform: true,
            selected_option: Some(0),
            freeform_active: false,
            freeform_answer: String::new(),
            freeform_answer_cursor: 0,
            freeform_answer_images: vec![],
            parked_input: None,
            parked_input_cursor: 0,
            parked_images: vec![],
            rich: None,
            position: None,
            toggled: vec![],
        });
    }

    // The task strip took five rows from the chat while the agent was waiting
    // for an answer, so on a normal terminal the top of the question (its
    // heading and the start of the text) scrolled out of view.
    #[test]
    fn a_pending_question_keeps_every_row_the_task_strip_used_to_take() {
        let mut app = app_with_todos();
        long_question(&mut app);
        let rows = screen(&mut app, 80, 22);
        let text = joined(&rows);
        assert!(
            text.contains("Necesito tu respuesta"),
            "heading cut:\n{text}"
        );
        assert!(text.contains("Hay varias vías"), "question cut:\n{text}");
        assert!(text.contains("Opción 7"), "options cut:\n{text}");
        assert!(!text.contains("Tareas"), "strip still drawn:\n{text}");
    }

    #[test]
    fn the_task_strip_comes_back_once_the_question_is_answered() {
        let mut app = app_with_todos();
        let text = joined(&screen(&mut app, 80, 22));
        assert!(text.contains("Tareas 1/6"), "{text}");
    }

    // Answering used to leave a `System` notice ("Pregunta del agente: …") and,
    // right below the answer, the `ask_user` tool row with its `[diff]` — the
    // same exchange told twice, the second time as a tool call.
    /// What a session file really holds for a turn that asked a question, read
    /// back through the same conversion a reopened session goes through (and
    /// through JSON, as on disk).
    fn reloaded_messages(result: &str) -> Vec<blazer_common::ChatMessage> {
        use blazer_core::session::SessionEntry;
        let ts = chrono::Utc::now().to_rfc3339();
        let entries = vec![
            SessionEntry::User {
                content: "arregla lo de la TUI".into(),
                ts: ts.clone(),
                kind: None,
            },
            SessionEntry::Assistant {
                content: "Antes de seguir tengo una duda.".into(),
                thinking: None,
                ts: ts.clone(),
                input_tokens: None,
                output_tokens: None,
                model: None,
                provider: None,
                kind: None,
            },
            SessionEntry::ToolCall {
                name: "ask_user".into(),
                args: question_args(),
                result: result.into(),
                ts: ts.clone(),
            },
            SessionEntry::Assistant {
                content: "Vale, sigo.".into(),
                thinking: None,
                ts,
                input_tokens: None,
                output_tokens: None,
                model: None,
                provider: None,
                kind: None,
            },
        ];
        let on_disk: Vec<SessionEntry> =
            serde_json::from_str(&serde_json::to_string(&entries).unwrap()).unwrap();
        App::session_entries_to_chat_messages(&on_disk, &crate::tui::i18n::lang_es())
    }

    fn screen_of(messages: Vec<blazer_common::ChatMessage>) -> String {
        let mut app = App::default();
        app.startup_complete = true;
        app.active_session_mut().unwrap().messages = messages;
        joined(&screen(&mut app, 80, 24))
    }

    fn assert_once(text: &str, needle: &str) {
        assert_eq!(
            text.matches(needle).count(),
            1,
            "{needle:?} should appear exactly once:\n{text}"
        );
    }

    // Reopening a session used to bring back only the `ask_user` call, and the
    // question card was a local message that was never saved: with the call
    // hidden, the question and the answer simply were not there.
    #[test]
    fn a_reopened_session_shows_the_question_and_its_answer_once() {
        let text = screen_of(reloaded_messages(&answered_output("Vía rápida", Some(1))));
        assert_once(&text, QUESTION);
        assert_once(&text, "Vía lenta");
        assert_once(&text, "Vía rápida");
        assert_once(&text, "Vale, sigo.");
        assert!(!text.contains("ask_user"), "tool row drawn:\n{text}");
        assert!(!text.contains("[diff]"), "{text}");
        assert!(!text.contains("System"), "{text}");
        assert!(!text.contains("Answer:"), "raw tool output drawn:\n{text}");
    }

    #[test]
    fn a_typed_answer_is_shown_once_under_the_question() {
        let text = screen_of(reloaded_messages(&answered_output(
            "Mejor una tercera",
            None,
        )));
        assert_once(&text, QUESTION);
        assert_once(&text, "Mejor una tercera");
    }

    // A call that failed (no interactive host, cancelled, disabled) is the one
    // thing the card must not swallow.
    #[test]
    fn a_failed_question_call_stays_visible_after_reopening() {
        let text = screen_of(reloaded_messages(
            "Error: AskUser no está disponible sin un host interactivo.",
        ));
        assert!(text.contains("ask_user"), "failure hidden:\n{text}");
        assert!(
            text.contains("no está disponible"),
            "reason hidden:\n{text}"
        );
        assert!(text.contains('✗'), "not marked as failed:\n{text}");
    }

    #[test]
    fn a_failed_question_call_stays_visible_live() {
        let mut app = App::default();
        app.startup_complete = true;
        let mut stream = crate::tui::models::StreamingResponse::new();
        stream.tool_results.push(ask_user_tool(
            "Error: AskUser no está disponible sin un host interactivo.".into(),
            false,
        ));
        app.active_session_mut().unwrap().streaming_response = Some(stream);
        let text = joined(&screen(&mut app, 80, 24));
        assert!(text.contains("ask_user"), "failure hidden:\n{text}");
        assert!(text.contains('✗'), "{text}");
    }

    // Live and reopened must be the same picture: the card comes from the call
    // itself, so answering does not also push a message for the answer.
    #[test]
    fn answering_live_draws_the_same_card_once_and_no_extra_messages() {
        let mut app = app_with_todos();
        long_question(&mut app);
        app.active_session_mut()
            .unwrap()
            .pending_user_question
            .as_mut()
            .unwrap()
            .selected_option = Some(1);
        app.submit_pending_user_answer();
        assert!(
            app.active_session().unwrap().messages.is_empty(),
            "answering must not add transcript messages of its own"
        );

        // The agent's own record of the call arrives and settles.
        let mut stream = crate::tui::models::StreamingResponse::new();
        stream
            .tool_results
            .push(ask_user_tool(answered_output("Vía rápida", Some(1)), true));
        stream.content = "Vale, sigo.".into();
        app.active_session_mut().unwrap().streaming_response = Some(stream);

        let text = joined(&screen(&mut app, 80, 30));
        assert_once(&text, QUESTION);
        assert_once(&text, "Vía rápida");
        assert!(!text.contains("ask_user"), "{text}");
        assert!(!text.contains("[diff]"), "{text}");
        assert!(
            !text.contains("You"),
            "the answer was echoed as a message:\n{text}"
        );
    }

    // While the question is open the prompt box is the only thing on screen
    // for it: the call has no result yet and draws nothing, not even a lone
    // "Blazer" header.
    #[test]
    fn an_open_question_call_draws_nothing_in_the_transcript() {
        let mut app = app_with_todos();
        let mut stream = crate::tui::models::StreamingResponse::new();
        let mut tool = ask_user_tool(String::new(), true);
        tool.status = ToolStatus::Running {
            percent: 0,
            elapsed_ms: 10,
        };
        tool.result = None;
        stream.tool_results.push(tool);
        app.active_session_mut().unwrap().streaming_response = Some(stream);
        let text = joined(&screen(&mut app, 80, 22));
        assert!(!text.contains("ask_user"), "{text}");
        assert!(!text.contains("Blazer"), "empty header drawn:\n{text}");

        // The same call left unanswered in a settled message.
        let mut app = App::default();
        app.startup_complete = true;
        let mut open = ask_user_tool(String::new(), true);
        open.status = ToolStatus::Running {
            percent: 0,
            elapsed_ms: 10,
        };
        open.result = None;
        let s = app.active_session_mut().unwrap();
        for (id, content, tools) in [
            ("open", "", vec![open]),
            ("after", "MARCADOR-POSTERIOR", vec![]),
        ] {
            s.messages.push(blazer_common::ChatMessage {
                id: id.into(),
                role: blazer_common::MessageRole::Assistant,
                content: content.into(),
                thinking: None,
                tools,
                attachments: vec![],
                kind: None,
                timestamp: chrono::Utc::now(),
            });
        }
        let text = joined(&screen(&mut app, 80, 22));
        assert_eq!(text.matches("Blazer").count(), 1, "{text}");
        assert!(text.contains("MARCADOR-POSTERIOR"), "{text}");
    }

    // Heights, scroll and the text selection are all measured from the lines
    // the card is drawn with, so the last row must still be reachable after a
    // long transcript with cards in it.
    #[test]
    fn question_cards_do_not_push_the_last_line_off_screen() {
        let mut messages = Vec::new();
        for _ in 0..6 {
            messages.extend(reloaded_messages(&answered_output("Vía rápida", Some(1))));
        }
        messages.push(blazer_common::ChatMessage {
            id: "last".into(),
            role: blazer_common::MessageRole::Assistant,
            content: "MARCADOR-FINAL-VISIBLE".into(),
            thinking: None,
            tools: vec![],
            attachments: vec![],
            kind: None,
            timestamp: chrono::Utc::now(),
        });
        let text = screen_of(messages);
        assert!(text.contains("MARCADOR-FINAL-VISIBLE"), "{text}");
    }
}

/// The mode line: the session's mode and the key that changes it, right under
/// the composer, the way Claude Code paints «⏵⏵ bypass permissions on
/// (shift+tab to cycle)». Decided on 07-12: Shift+Tab rotates the mode, so the
/// screen has to say which one is in force where the person is typing.
#[cfg(test)]
mod mode_line_tests {
    use super::*;
    use ratatui::{backend::TestBackend, Terminal};

    /// A session in `mode`, with the splash out of the way.
    fn app_in(lang: unic_langid::LanguageIdentifier, mode: &str) -> App {
        let mut app = App::default();
        app.startup_complete = true;
        app.lang = lang;
        app.set_active_session_mode(mode);
        app
    }

    fn draw(app: &mut App, width: u16, height: u16) -> Terminal<TestBackend> {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|f| ui(f, app)).unwrap();
        terminal
    }

    fn row_text(terminal: &Terminal<TestBackend>, y: u16) -> String {
        let buffer = terminal.backend().buffer();
        (0..buffer.area.width)
            .map(|x| buffer[(x, y)].symbol().to_string())
            .collect()
    }

    fn rows(terminal: &Terminal<TestBackend>) -> Vec<String> {
        let buffer = terminal.backend().buffer();
        (0..buffer.area.height).map(|y| row_text(terminal, y)).collect()
    }

    /// The first row that carries `needle`, and where in it the needle starts.
    fn find(terminal: &Terminal<TestBackend>, needle: &str) -> Option<(u16, u16)> {
        for y in 0..terminal.backend().buffer().area.height {
            let text = row_text(terminal, y);
            if let Some(byte) = text.find(needle) {
                // Columns, not bytes: the mode labels carry an emoji.
                let x = text[..byte].chars().count() as u16;
                return Some((x, y));
            }
        }
        None
    }

    /// The line says the mode, says the key, and says it in the language the
    /// person is reading (07-12, lote 133).
    #[test]
    fn the_mode_and_the_hint_sit_together_under_the_composer_in_both_languages() {
        for (lang, hint) in [
            (crate::tui::i18n::lang_es(), "Shift+Tab para cambiar"),
            (crate::tui::i18n::lang_en(), "Shift+Tab to cycle"),
        ] {
            let mut app = app_in(lang, "ask");
            let terminal = draw(&mut app, 120, 30);
            let (_, y) = find(&terminal, hint)
                .unwrap_or_else(|| panic!("nobody says «{hint}» on screen:\n{}", rows(&terminal).join("\n")));
            let row = row_text(&terminal, y);
            assert!(
                row.contains("ask"),
                "the line names the key but not the mode in force: {row:?}"
            );
        }
    }

    /// The colour is the one the top bar uses for the same mode: one mapping,
    /// two places.
    #[test]
    fn the_mode_takes_the_colour_the_bar_gives_it() {
        let mut app = app_in(crate::tui::i18n::lang_es(), "edit");
        let terminal = draw(&mut app, 120, 30);
        let (bar_x, bar_y) = find(&terminal, "edit").expect("the bar names the mode");
        let (_, line_y) =
            find(&terminal, "Shift+Tab para cambiar").expect("the mode line is on screen");
        // The label the line paints, in its own row.
        let row = row_text(&terminal, line_y);
        let byte = row.find("edit").expect("the line names the mode");
        let line_x = row[..byte].chars().count() as u16;
        let buffer = terminal.backend().buffer();
        assert!(
            line_y > bar_y,
            "the label found under the box is the bar's, not the line's"
        );
        assert_eq!(
            buffer[(line_x, line_y)].fg,
            buffer[(bar_x, bar_y)].fg,
            "the line paints the mode in another colour than the bar"
        );
    }

    /// A short terminal keeps every row it has: the line rides the composer's
    /// bottom border instead of asking for a row of its own.
    #[test]
    fn a_short_terminal_keeps_the_line_on_the_composers_border() {
        let mut app = app_in(crate::tui::i18n::lang_es(), "ask");
        let terminal = draw(&mut app, 80, 12);
        let (_, y) = find(&terminal, "Shift+Tab para cambiar")
            .unwrap_or_else(|| panic!("no line on a short terminal:\n{}", rows(&terminal).join("\n")));
        let row = row_text(&terminal, y);
        assert!(
            row.starts_with('╰') && row.trim_end().ends_with('╯'),
            "the line took a row of its own on a 12-row terminal: {row:?}"
        );
    }

    /// With room to spare it is a row of its own, under the box.
    #[test]
    fn a_tall_terminal_gives_the_line_its_own_row_under_the_box() {
        let mut app = app_in(crate::tui::i18n::lang_es(), "ask");
        let terminal = draw(&mut app, 120, 30);
        let (_, y) = find(&terminal, "Shift+Tab para cambiar").expect("the line is on screen");
        let row = row_text(&terminal, y);
        assert!(
            !row.contains('╰') && !row.contains('╯'),
            "the line is riding the border on a 30-row terminal: {row:?}"
        );
        let above = row_text(&terminal, y - 1);
        assert!(
            above.starts_with('╰'),
            "the line is not under the composer: {above:?}"
        );
        // And it is the row the status bar leaves: not over it, not two rows
        // above with a gap in between.
        assert_eq!(
            y,
            28,
            "on a 30-row screen the line is row 28, above the status bar"
        );
    }

    /// Encargo 265 B: at the bottom the mode is painted once, not twice in a
    /// row. The line under the composer keeps the mode and its Shift+Tab hint;
    /// the status bar keeps the status and the keys, without the mode again.
    #[test]
    fn the_mode_is_painted_once_at_the_bottom_in_both_languages() {
        // A wide emoji leaves a blank cell behind, so rows are compared with
        // their whitespace collapsed.
        fn squashed(row: &str) -> String {
            row.split_whitespace().collect::<Vec<_>>().join(" ")
        }
        for (lang, hint, ready) in [
            (crate::tui::i18n::lang_es(), "Shift+Tab para cambiar", "Listo"),
            (crate::tui::i18n::lang_en(), "Shift+Tab to cycle", "Ready"),
        ] {
            for (width, height) in [(120u16, 30u16), (80, 24), (80, 12)] {
                let mut app = app_in(lang.clone(), "auto");
                app.status = crate::tui::models::AppStatus::Ready;
                let terminal = draw(&mut app, width, height);
                let rows: Vec<String> = rows(&terminal).iter().map(|r| squashed(r)).collect();
                let label = "⚡ auto";
                let bottom = &rows[rows.len() - 2..];
                let painted = bottom.iter().filter(|row| row.contains(label)).count();
                assert_eq!(
                    painted, 1,
                    "the mode is painted {painted} times in the last two rows at \
                     {width}x{height}:\n{}",
                    rows.join("\n")
                );
                let line = rows.iter().find(|row| row.contains(hint)).unwrap_or_else(|| {
                    panic!("no hint at {width}x{height}:\n{}", rows.join("\n"))
                });
                assert!(
                    line.contains(label),
                    "the line keeps the mode next to its hint: {line:?}"
                );
                let status = rows.last().expect("the status bar row");
                assert!(
                    !status.contains(label),
                    "the status bar does not repeat the mode: {status:?}"
                );
                assert!(
                    status.contains(ready),
                    "the status bar keeps the status: {status:?}"
                );
            }
        }
    }
}

/// The branch of the folder rides the mode line, under the composer (13-12:
/// «rama abajo, que hay hueco ahí»). It is on as the TUI is installed, the
/// switch is still `[ui.bar] branch`, and when the row runs out of columns
/// the branch is the one that gives way — never the mode.
#[cfg(test)]
mod mode_line_branch_tests {
    use super::*;
    use crate::tui::app_bar::BranchDeltas;
    use ratatui::{backend::TestBackend, Terminal};

    /// A session whose folder has read a branch two ahead and one behind, and
    /// the default preferences: `branch` on, `spend` on.
    fn app_with_branch(name: &str) -> App {
        let mut app = App::default();
        app.startup_complete = true;
        app.lang = crate::tui::i18n::lang_es();
        app.set_active_session_mode("ask");
        app.bar.branch = Some(name.to_string());
        app.bar.deltas = BranchDeltas {
            ahead: 2,
            behind: 1,
        };
        app
    }

    fn rows_of(app: &mut App, width: u16, height: u16) -> Vec<String> {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|f| ui(f, app)).unwrap();
        let buffer = terminal.backend().buffer();
        (0..height)
            .map(|y| {
                (0..width)
                    .map(|x| buffer[(x, y)].symbol().to_string())
                    .collect::<String>()
            })
            .collect()
    }

    /// What the row painted after the `⎇`: the whole label, the name alone, or
    /// nothing. A branch painted in part reads as another branch.
    fn painted_branch(row: &str) -> Option<String> {
        let at = row.find('⎇')?;
        Some(row[at..].trim_end().to_string())
    }

    /// The branch is on the line under the composer the moment the loop has
    /// read a name, without anybody writing `[ui.bar]` — and the bars keep
    /// nothing of it: it left the status bar when it moved here.
    #[test]
    fn the_branch_rides_the_mode_line_by_default_and_leaves_the_bars_alone() {
        let mut app = app_with_branch("fix/lote222");
        let rows = rows_of(&mut app, 120, 30);
        let line = rows
            .iter()
            .find(|row| row.contains("Shift+Tab para cambiar"))
            .expect("the mode line is on screen");
        assert_eq!(
            painted_branch(line).as_deref(),
            Some("⎇ fix/lote222 ↑2 ↓1"),
            "the mode line does not carry the whole branch: {line:?}"
        );

        // The bars: neither the status bar at the bottom nor the top one.
        let status = rows.last().expect("the status bar row");
        assert!(!status.contains('⎇'), "the status bar still paints it: {status:?}");
        let top: String = rows.iter().take(2).cloned().collect::<Vec<_>>().join("");
        assert!(!top.contains('⎇'), "the top bar paints it: {top:?}");
    }

    /// A narrow window is the mode's: the branch loses its figures, then the
    /// whole name, and never takes a column of the mode's own text — if the
    /// row carries a branch, it carries the whole mode line. (Below the width
    /// where the mode itself no longer fits the row, the terminal clips the
    /// hint; that clipping is the mode's, not the branch's.)
    #[test]
    fn the_branch_gives_way_before_the_mode_when_the_room_runs_out() {
        let whole = "⎇ fix/lote222 ↑2 ↓1";
        let name_alone = "⎇ fix/lote222";
        let mut saw_whole = false;
        let mut saw_name_alone = false;
        let mut saw_none = false;
        for width in [120u16, 90, 70, 64, 62, 60, 58, 56, 54, 52, 50, 48, 44, 40, 36, 32] {
            let mut app = app_with_branch("fix/lote222");
            let rows = rows_of(&mut app, width, 30);
            let line = rows
                .iter()
                .find(|row| row.contains("Shift+Tab"))
                .unwrap_or_else(|| panic!("the mode line lost its hint at {width} columns"));
            match painted_branch(line) {
                Some(text) if text == whole => {
                    saw_whole = true;
                    assert!(
                        line.contains("Shift+Tab para cambiar"),
                        "the mode gave up columns to the branch at {width}: {line:?}"
                    );
                }
                Some(text) if text == name_alone => {
                    saw_name_alone = true;
                    assert!(
                        line.contains("Shift+Tab para cambiar"),
                        "the mode gave up columns to the branch at {width}: {line:?}"
                    );
                }
                Some(other) => panic!("a branch painted in part at {width}: {other:?}"),
                None => saw_none = true,
            }
        }
        assert!(saw_whole, "no width painted the whole label");
        assert!(
            saw_name_alone,
            "no width painted the name without its figures"
        );
        assert!(saw_none, "no width gave the whole row to the mode");
    }

    /// The switch still rules: `branch = false` takes it off the line, however
    /// much has been read.
    #[test]
    fn the_file_switch_takes_the_branch_off_the_line() {
        let mut app = app_with_branch("fix/lote222");
        app.bar.prefs.branch = false;
        let rows = rows_of(&mut app, 120, 30);
        let line = rows
            .iter()
            .find(|row| row.contains("Shift+Tab para cambiar"))
            .expect("the mode line is on screen");
        assert!(painted_branch(line).is_none(), "off is off: {line:?}");
    }
}
