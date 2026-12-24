use crate::tr;
use crate::tui::animation;
use crate::tui::messages::wrap_char_ranges_with_cursor;
use crate::tui::models::*;
use crate::tui::theme::{lerp_rgb, Theme};
use crate::tui::utils::COMMANDS;
use crate::tui::App;
use ratatui::{
    layout::{Constraint, Direction, Layout, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Clear, Paragraph},
    Frame,
};
use std::time::Instant;
use unicode_width::UnicodeWidthStr;

/// The cells one painted character takes in the composer: a hard newline is
/// painted as a blank, so it takes one, and a character the terminal cannot draw
/// takes none.
fn char_cells(ch: char) -> u16 {
    if ch == '\n' {
        return 1;
    }
    unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0) as u16
}

pub fn render_input_area(f: &mut Frame, area: Rect, app: &mut App, theme: &Theme) {
    // A connector that answered 401 is waiting for the person, and this is the
    // row that says so: above the box, always visible, and what the bare Enter
    // acts on (`handle_submit`). The box itself keeps its own rows.
    let area = match app.mcp_sign_in_notice() {
        Some(notice) if area.height > 3 => {
            let split = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Length(1), Constraint::Min(3)])
                .split(area);
            f.render_widget(
                Paragraph::new(Line::from(Span::styled(
                    format!(" {notice}"),
                    Style::default()
                        .fg(theme.warning)
                        .add_modifier(Modifier::BOLD),
                ))),
                split[0],
            );
            split[1]
        }
        _ => area,
    };
    let mode_str = app
        .active_session()
        .map(|s| s.mode.as_str().to_string())
        .unwrap_or_default();
    let border_color = match mode_str.as_str() {
        "auto" | "bypass_permissions" => theme.accent,
        "edit" | "accept_edits" => theme.success,
        "ask" => theme.warning,
        "plan" => theme.fg_dim,
        _ => theme.primary,
    };

    let input_text = app
        .active_session()
        .map(|s| s.input.clone())
        .unwrap_or_default();
    let lower = input_text.trim().to_lowercase();
    // P5c — input title gets a spinner while the agent is running
    // (and a chip counting pending images, if any). The title is
    // otherwise unchanged.
    let now = Instant::now();
    let is_running = app.active_session().is_some_and(|s| s.is_agent_running);
    let spinner = if is_running {
        let step = (now.saturating_duration_since(app.anim_epoch).as_millis()
            / animation::TOOL_SPINNER_STEP_MS as u128) as usize
            % animation::TOOL_SPINNER.len();
        format!("{} ", animation::TOOL_SPINNER[step])
    } else {
        String::new()
    };
    let image_chip = app
        .active_session()
        .map(|session| attachment_title_chip(&session.pending_images))
        .unwrap_or_default();
    // «Otra respuesta» borrowed this box: the title says the text is the answer
    // to the pending question, not a chat message (2026-11-11).
    let answering_question = app
        .active_session()
        .and_then(|s| s.pending_user_question.as_ref())
        .is_some_and(|question| question.freeform_active);
    // Ctrl+R borrowed the composer: the title says the text is a match from the
    // history and how it was found, not something typed now.
    let history_search = app
        .active_session()
        .and_then(|s| s.history_search.as_ref())
        .map(|search| search.query.clone());
    let (title_text, title_color) = if let Some(query) = history_search {
        (
            format!(
                " {} ",
                crate::tui::i18n::t(&app.lang, "input-title-search", &[("query", &query)])
            ),
            theme.accent,
        )
    } else if answering_question {
        (
            format!(
                " {}{}{} ",
                spinner,
                tr!(app, "input-title-answer"),
                image_chip
            ),
            theme.warning,
        )
    } else if lower.starts_with("!reminder") {
        (
            format!(
                " {}{}{} ",
                spinner,
                tr!(app, "input-title-reminder"),
                image_chip
            ),
            theme.warning,
        )
    } else if lower.starts_with("!steer") {
        (
            format!(
                " {}{}{} ",
                spinner,
                tr!(app, "input-title-steer"),
                image_chip
            ),
            theme.accent,
        )
    } else if app.active_input_should_wait()
        && !app
            .active_session()
            .is_some_and(|session| session.is_subagent)
    {
        // While the agent works the box is a choice between two moments, and
        // no key on screen says which is which. Where the terminal cannot
        // deliver Ctrl+Enter the label names the prefix that does (2026-12-03).
        let key = if app.keyboard_enhanced {
            "input-title-while-busy"
        } else {
            "input-title-while-busy-prefix"
        };
        let hint = crate::tui::i18n::t_simple(&app.lang, key);
        (
            format!(" {}{}{} ", spinner, hint, image_chip),
            theme.primary,
        )
    } else {
        (
            format!(" {}{}{} ", spinner, tr!(app, "input-title"), image_chip),
            theme.primary,
        )
    };

    // Ctrl+S leaves the box empty on purpose, so the title says that a message
    // waits parked beside it: the text is not lost, it is set aside, and the
    // same key brings it back.
    let title_text = if app
        .active_session()
        .is_some_and(|session| session.stashed_draft.is_some())
    {
        format!(
            "{} {} ",
            title_text.trim_end(),
            crate::tui::i18n::t_simple(&app.lang, "input-stash-mark")
        )
    } else {
        title_text
    };

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(border_color))
        .title(Span::styled(title_text, Style::default().fg(title_color)));

    let inner = block.inner(area);
    f.render_widget(block.clone(), area);

    // P5a — paint the TOP edge of the input border with the same
    // primary→secondary gradient as the topbar's bottom rule, so
    // the input and the topbar frame the chat with one shared
    // language. Skipped when the input is too narrow to read the
    // gradient usefully.
    if area.width >= 6 && area.height >= 1 {
        let buf = f.buffer_mut();
        // Top edge is the row above the inner area. With rounded
        // borders, the corners are '╭' and '╮' — we keep those and
        // only recolor the '─' segments.
        let y = area.y;
        let x_start = area.x + 1;
        let x_end = area.x + area.width.saturating_sub(1);
        let span = (x_end - x_start) as f32;
        if span > 0.0 {
            for x in x_start..x_end {
                let cell = &mut buf[(x, y)];
                // Only recolor the '─' segments; leave corners + side
                // edges alone.
                if cell.symbol() == "─" {
                    let t = (x - x_start) as f32 / span;
                    cell.set_fg(lerp_rgb(theme.primary, theme.secondary, t));
                }
            }
        }
    }

    // Lote 254 — `[ui] input_bottom_gradient` paints the BOTTOM edge row
    // (the '└───┘' line, corners included) with a secondary→primary
    // gradient, so the box crosses the header's primary→secondary rule.
    // Without the key the bottom edge keeps the mode-aware color the
    // Block set. Needs its own row: with height 1 it would be the top
    // edge's row.
    if theme.input_bottom_gradient && area.width >= 2 && area.height >= 2 {
        let buf = f.buffer_mut();
        let y = area.y + area.height - 1;
        let span = (area.width - 1) as f32;
        for x in area.x..area.x + area.width {
            let cell = &mut buf[(x, y)];
            let t = (x - area.x) as f32 / span;
            cell.set_fg(lerp_rgb(theme.secondary, theme.primary, t));
        }
    }

    let has_queue = !app.command_queue().is_empty();

    // Up to three messages, one per row, as long as the box keeps a row for
    // the input itself. With no room, the first message alone is shown.
    let queue_rows = if !has_queue || inner.height <= 1 {
        0
    } else {
        inner.height.saturating_sub(1).min(3)
    };

    let (queue_area, input_area) = if queue_rows == 0 {
        (None, inner)
    } else {
        let split = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Length(queue_rows), Constraint::Min(1)])
            .split(inner);
        (Some(split[0]), split[1])
    };

    if let Some(queue_area) = queue_area {
        let rows = app.queued_command_rows(queue_area.height as usize);
        // One column for the kind, so the words line up. Its width is the
        // widest label in front, so a single «ya» does not start further left
        // than the rest and the rows do not shuffle as the queue drains.
        let label_width = rows
            .iter()
            .filter_map(|row| row.label.as_deref())
            .map(UnicodeWidthStr::width)
            .max()
            .unwrap_or(0);
        let mut lines = Vec::with_capacity(rows.len());
        for (index, row) in rows.into_iter().enumerate() {
            let mut spans: Vec<Span> = Vec::new();
            match row.label {
                Some(label) => {
                    let padding = label_width.saturating_sub(UnicodeWidthStr::width(&*label));
                    let color = if row.opens_now {
                        theme.accent
                    } else {
                        theme.warning
                    };
                    spans.push(Span::styled(label, Style::default().fg(color)));
                    spans.push(Span::raw(" ".repeat(padding + 2)));
                }
                // An order or a wake the app composed: no kind to show, but the
                // same column, so the person's messages stay aligned.
                None => spans.push(Span::raw(" ".repeat(label_width + 2))),
            }
            if index == 0 {
                // The row Ctrl+T would bring into the box.
                spans.push(Span::styled("▶ ", Style::default().fg(theme.warning)));
            } else {
                spans.push(Span::raw("  "));
            }
            spans.push(Span::styled(row.text, Style::default().fg(theme.fg)));
            lines.push(Line::from(spans));
        }
        f.render_widget(Paragraph::new(lines), queue_area);
    }

    let available = input_area.width.saturating_sub(2).max(1) as usize;
    app.last_input_available_width = available;
    if let Some(session) = app.active_session_mut() {
        session.input_available_width = available;
    }

    let session_input = app
        .active_session()
        .map_or(String::new(), |s| s.input.clone());
    let session_cursor = app.active_session().map_or(0, |s| s.input_cursor);

    let cursor_visible = app.cursor_blink_on && app.terminal_focused;
    let cursor_style = if cursor_visible {
        Style::default().fg(theme.bg).bg(theme.cursor)
    } else {
        Style::default().fg(theme.fg)
    };
    let text_style = Style::default().fg(theme.fg);
    let selection_style = Style::default().fg(theme.bg).bg(theme.selection);
    let prefix_first = "> ";
    let prefix_next = "  ";
    let selection_range = app.input_selection_range();

    let before = &session_input[..session_cursor];
    let cursor_char = session_input[session_cursor..]
        .chars()
        .next()
        .unwrap_or('\u{00a0}');
    let after = if session_cursor < session_input.len() {
        &session_input[session_cursor + cursor_char.len_utf8()..]
    } else {
        ""
    };

    let mut styled_chars: Vec<(char, Style)> = Vec::new();
    // Where each painted character stands in the box's own text: the click that
    // puts the caret (lote 185) reads it, and the words the ear is still
    // hearing are painted but are not text, so they map to the caret.
    let mut char_bytes: Vec<usize> = Vec::new();
    let mut byte_index = 0usize;
    for ch in before.chars() {
        let style = if selection_range
            .is_some_and(|(start, end)| byte_index >= start && byte_index < end)
        {
            selection_style
        } else {
            text_style
        };
        styled_chars.push((ch, style));
        char_bytes.push(byte_index);
        byte_index += ch.len_utf8();
    }
    let cursor_in_selection =
        selection_range.is_some_and(|(start, end)| session_cursor >= start && session_cursor < end);
    styled_chars.push((
        cursor_char,
        if cursor_in_selection {
            cursor_style
        } else {
            cursor_style
        },
    ));
    char_bytes.push(session_cursor);
    byte_index = session_cursor + cursor_char.len_utf8();
    // What the ear is still hearing (lote 185): painted here, in grey, right
    // after the caret — the place the words will land when the phrase closes.
    // The footer keeps the state; a sentence that rewrites itself has to be
    // where it is read.
    if let Some(preview) = app.dictation_partial_preview() {
        let ghost_style = Style::default().fg(theme.fg_dim);
        for ch in preview.chars() {
            styled_chars.push((ch, ghost_style));
            char_bytes.push(byte_index);
        }
    }
    for ch in after.chars() {
        let style = if selection_range
            .is_some_and(|(start, end)| byte_index >= start && byte_index < end)
        {
            selection_style
        } else {
            text_style
        };
        styled_chars.push((ch, style));
        char_bytes.push(byte_index);
        byte_index += ch.len_utf8();
    }

    let mut wrapped: Vec<Line> = Vec::new();
    let display_chars: Vec<char> = styled_chars.iter().map(|(ch, _)| *ch).collect();
    let cursor_char_index = before.chars().count();
    let (ranges, cursor_line) =
        wrap_char_ranges_with_cursor(&display_chars, available, cursor_char_index);
    let mut first = true;
    for &(line_start, line_end) in &ranges {
        let mut spans = vec![Span::styled(
            if first { prefix_first } else { prefix_next },
            Style::default().fg(theme.primary),
        )];
        let mut current_style: Option<Style> = None;
        let mut current_text = String::new();

        for (ch, style) in &styled_chars[line_start..line_end] {
            // Render \n as a space so the cursor block shows at end of line
            let display_ch = if *ch == '\n' { ' ' } else { *ch };
            match current_style {
                Some(active) if active == *style => current_text.push(display_ch),
                Some(active) => {
                    spans.push(Span::styled(std::mem::take(&mut current_text), active));
                    current_text.push(display_ch);
                    current_style = Some(*style);
                }
                None => {
                    current_text.push(display_ch);
                    current_style = Some(*style);
                }
            }
        }

        if let Some(active) = current_style {
            spans.push(Span::styled(current_text, active));
        }

        wrapped.push(Line::from(spans));
        first = false;
    }

    if wrapped.is_empty() {
        wrapped.push(Line::from(vec![
            Span::styled(prefix_first, Style::default().fg(theme.primary)),
            Span::styled(cursor_char.to_string(), cursor_style),
        ]));
    }

    let visible_count = input_area.height as usize;
    let start = cursor_line
        .saturating_add(1)
        .saturating_sub(visible_count)
        .min(wrapped.len().saturating_sub(visible_count));
    let visible = wrapped
        .into_iter()
        .skip(start)
        .take(visible_count)
        .collect::<Vec<_>>();
    f.render_widget(Paragraph::new(visible), input_area);

    // Where the words went, for the click that puts the caret in front of the
    // character it landed on (lote 185). Only this frame knows the wrap, the two
    // cells the prompt takes and how far the caret scrolled the text, so the
    // geometry is recorded here, line by line, as it was painted.
    let mut hit_lines: Vec<Vec<(u16, usize)>> = Vec::new();
    for &(line_start, line_end) in ranges.iter().skip(start).take(visible_count) {
        let mut cells = Vec::with_capacity(line_end - line_start + 1);
        let mut cell = 0u16;
        for index in line_start..=line_end {
            cells.push((
                cell,
                char_bytes
                    .get(index)
                    .copied()
                    .unwrap_or_else(|| session_input.len()),
            ));
            if index < line_end {
                cell = cell.saturating_add(char_cells(display_chars[index]));
            }
        }
        hit_lines.push(cells);
    }
    app.input_hit = Some(crate::tui::models::InputHit {
        rect: input_area,
        lines: hit_lines,
    });

    // The composer's `[Image 1]` names the first picture waiting to be sent
    // (lote 152): these rows are where the marker is looked for, and the paths
    // are what a Ctrl+click opens.
    let pending: Vec<String> = app
        .active_session()
        .map(|session| {
            session
                .pending_images
                .iter()
                .map(|attachment| attachment.path.clone())
                .collect()
        })
        .unwrap_or_default();
    if !pending.is_empty() && input_area.height > 0 {
        app.marker_scopes.push(crate::tui::open_with::MarkerScope {
            rows: input_area.y..input_area.y.saturating_add(input_area.height),
            paths: pending,
        });
    }
}

/// The session's mode and the key that turns it, in one short line under the
/// composer: the «⏵⏵ bypass permissions on (shift+tab to cycle)» of Claude Code
/// (07-12). `area` is a row of its own, given by the layout when the terminal
/// can spare one.
pub fn render_mode_line(f: &mut Frame, area: Rect, app: &App, theme: &Theme) {
    if area.width < 12 || area.height == 0 {
        return;
    }
    let row = Rect::new(
        area.x + 1,
        area.y,
        area.width.saturating_sub(2),
        area.height.min(1),
    );
    f.render_widget(
        Paragraph::new(mode_line(app, theme, row.width as usize)),
        row,
    );
}

/// The same line riding the composer's bottom border, for a terminal with no
/// rows to spare: it costs nothing there, and the mode is the one thing that has
/// to stay readable while you type. The corners are left alone.
pub fn render_mode_line_on_the_border(f: &mut Frame, input_area: Rect, app: &App, theme: &Theme) {
    if input_area.width < 14 || input_area.height < 3 {
        return;
    }
    let row = Rect::new(
        input_area.x + 1,
        input_area.y + input_area.height - 1,
        input_area.width.saturating_sub(2),
        1,
    );
    f.render_widget(
        Paragraph::new(mode_line(app, theme, row.width as usize)),
        row,
    );
}

/// The columns the mode text and the branch keep between them, so the branch
/// never lands flush against the hint however wide the terminal is.
const BRANCH_GAP_COLUMNS: usize = 2;

/// `✍ edit  (Shift+Tab para cambiar)  ·  ⎇ main ↑2 ↓1` — the mode in the colour
/// the top bar gives it, the key that changes it, and the branch of the folder
/// at the right end (13-12, «rama abajo, que hay hueco ahí»). One line, both
/// halves, always together: a mode nobody knows how to change is a mode you are
/// stuck in. When the row runs out the branch is the one that gives way —
/// figures first, then the whole name — and the mode never gives up a column.
fn mode_line(app: &App, theme: &Theme, width: usize) -> Line<'static> {
    let mut spans: Vec<Span<'static>>;
    // Inside the margin the line says the one thing that matters there: that
    // this is a copy, and the key that goes back and throws it away. While it
    // answers, it also says who is waiting — with a local model the margin
    // rides in the main conversation's slot, and one slot is one generation.
    if app.in_the_margin() {
        let busy = app
            .active_session()
            .is_some_and(|state| state.is_agent_running);
        let key = if busy {
            "btw-mode-line-busy"
        } else {
            "btw-mode-line"
        };
        spans = vec![Span::styled(
            crate::tui::i18n::t_simple(&app.lang, key).to_string(),
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        )];
    } else {
        let (label, colour) = crate::tui::chrome::mode_label_and_color(app, theme);
        spans = vec![
            Span::styled(
                label.into_owned(),
                Style::default().fg(colour).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("  {}", tr!(app, "mode-line-hint")),
                Style::default().fg(theme.fg_dim),
            ),
        ];
    }
    // The branch takes the columns the mode leaves, never the other way round:
    // it moved here because this line had the room (13-12).
    let used = spans
        .iter()
        .map(|span| span.content.width())
        .sum::<usize>();
    let room = width.saturating_sub(used + BRANCH_GAP_COLUMNS);
    if let Some(label) = app.bar.branch_label(room) {
        let gap = width
            .saturating_sub(used + label.width())
            .max(BRANCH_GAP_COLUMNS);
        spans.push(Span::raw(" ".repeat(gap)));
        spans.push(Span::styled(label, Style::default().fg(theme.fg_dim)));
    }
    Line::from(spans)
}

/// Icon for an attachment chip, decided by MIME type: audio and video ride the
/// same `/attach` path as images (commit dd9e36bc), and the chip has to say
/// which is which.
pub fn attachment_icon(mime_type: &str) -> &'static str {
    if mime_type.starts_with("audio/") {
        "🎵"
    } else if mime_type.starts_with("video/") {
        "🎬"
    } else {
        "📷"
    }
}

/// Icon of the attachment counter in the composer title: one kind keeps its
/// icon, a mixed turn wears the paperclip.
fn attachment_title_icon(images: &[blazer_common::llm::ImageAttachment]) -> &'static str {
    let mut kinds = images.iter().map(|image| attachment_icon(&image.mime_type));
    let Some(first) = kinds.next() else {
        return "📎";
    };
    if kinds.all(|icon| icon == first) {
        first
    } else {
        "📎"
    }
}

fn attachment_title_chip(images: &[blazer_common::llm::ImageAttachment]) -> String {
    if images.is_empty() {
        String::new()
    } else {
        format!(" {} {} ", attachment_title_icon(images), images.len())
    }
}

pub fn render_image_chips_modal(f: &mut Frame, input_area: Rect, app: &mut App, theme: &Theme) {
    let pending_images: Vec<_> = app
        .active_session()
        .map_or(Vec::new(), |s| s.pending_images.clone());
    if pending_images.is_empty() {
        return;
    }

    let modal_height = 3u16;
    let modal_width = input_area.width;
    let modal_y = input_area.y.saturating_sub(modal_height);
    let modal_area = Rect::new(input_area.x, modal_y, modal_width, modal_height);

    f.render_widget(Clear, modal_area);

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(theme.accent))
        .title(Span::styled(
            format!(" {} ", tr!(app, "images-title")),
            Style::default().fg(theme.accent),
        ));
    let inner = block.inner(modal_area);
    f.render_widget(block, modal_area);

    let mut x_offset: u16 = inner.x;
    let mut spans = vec![];

    for (i, img) in pending_images.iter().enumerate() {
        let name = std::path::Path::new(&img.path)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| img.path.clone());
        if i > 0 {
            let sep = " ";
            spans.push(Span::styled(sep, Style::default()));
            x_offset += UnicodeWidthStr::width(sep) as u16;
        }
        // Body: " 🖼 name " → opens the attachment (preview for images, file
        // info for audio/video); the icon says which kind of file it is.
        let body_text = format!(" {} {} ", attachment_icon(&img.mime_type), name);
        let body_width = UnicodeWidthStr::width(body_text.as_str()) as u16;
        spans.push(Span::styled(
            body_text,
            Style::default().fg(theme.bg).bg(theme.accent),
        ));
        app.clickable_regions.push(ClickableRegion {
            rect: Rect::new(x_offset, inner.y, body_width, 1),
            action: ClickAction::PreviewImage(i),
        });
        // The same chip is the file itself under Ctrl+click, and its rectangle
        // is exact here — a chip is painted, not wrapped (lote 152).
        app.chip_links.push(crate::tui::open_with::OpenRegion {
            rect: Rect::new(x_offset, inner.y, body_width, 1),
            path: img.path.clone(),
        });
        x_offset += body_width;

        // × → removes the image
        let x_width = 1u16;
        spans.push(Span::styled(
            "×",
            Style::default().fg(theme.warning).bg(theme.accent),
        ));
        app.clickable_regions.push(ClickableRegion {
            rect: Rect::new(x_offset, inner.y, x_width, 1),
            action: ClickAction::RemoveImage(i),
        });
        x_offset += x_width;
    }
    spans.push(Span::styled(
        format!("  {}", tr!(app, "esc-remove-last")),
        Style::default().fg(theme.fg_dim),
    ));
    // The other half of the chip's promise: the click that opens it inside the
    // TUI is this one, and Ctrl makes it open outside (lote 152).
    spans.push(Span::styled(
        format!("  ·  {}", tr!(app, "open-ctrl-click-hint")),
        Style::default().fg(theme.fg_dim),
    ));
    f.render_widget(Paragraph::new(Line::from(spans)), inner);
}

/// How many orders the menu shows at a time.
const COMMAND_MENU_ROWS: usize = 12;

/// The rows `[first, last)` of a list of `len` that fit in `rows`, scrolled
/// so `selected` is always among them.
fn visible_window(len: usize, selected: usize, rows: usize) -> (usize, usize) {
    if len == 0 {
        return (0, 0);
    }
    let selected = selected.min(len - 1);
    let first = selected
        .saturating_sub(rows.saturating_sub(1))
        .min(len.saturating_sub(rows));
    (first, (first + rows).min(len))
}

pub fn render_command_menu(f: &mut Frame, input_area: Rect, app: &mut App, theme: &Theme) {
    if app.command_menu_selected.is_none() {
        return;
    }
    let filtered = app.filtered_commands();

    // Sits right on top of the box and scrolls: with every order listed (~50)
    // the menu used to grow to the top of the screen and cover the chat (10-12).
    let room = input_area.y.saturating_sub(2) as usize;
    let rows = COMMAND_MENU_ROWS.min(room).max(1);
    let selected_row = app.command_menu_selected.unwrap_or(0);
    let (first, last) = visible_window(filtered.len(), selected_row, rows);
    let menu_height = if filtered.is_empty() {
        3u16
    } else {
        (last - first + 2) as u16
    };
    let menu_width = 72u16.min(input_area.width);
    let menu_y = input_area.y.saturating_sub(menu_height);
    let menu_area = Rect::new(input_area.x, menu_y, menu_width, menu_height);

    f.render_widget(Clear, menu_area);

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(theme.primary))
        .title(Span::styled(
            format!(" {} ", tr!(app, "commands-title")),
            Style::default()
                .fg(theme.primary)
                .add_modifier(Modifier::BOLD),
        ));
    let inner = block.inner(menu_area);
    f.render_widget(block, menu_area);

    if filtered.is_empty() {
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(
                format!(" {} ", tr!(app, "no-matches")),
                Style::default().fg(theme.fg_dim),
            ))),
            inner,
        );
        return;
    }

    let selected = app.command_menu_selected.unwrap_or(0);
    let mut lines: Vec<Line> = Vec::new();
    // Inside a family the shortcut is not what is being taught: the family
    // spelling is.
    let in_family = app
        .active_session()
        .is_some_and(|s| crate::tui::command_families::family_being_typed(&s.input).is_some());

    for (visual_idx, &cmd_idx) in filtered.iter().enumerate().take(last).skip(first) {
        let spec = &COMMANDS[cmd_idx];
        let (name, short, desc) = (spec.name, spec.short, spec.desc);
        // Inside a family the menu teaches its spelling (`/model effort`), not
        // the row's own name.
        let spelling = app.command_menu_spelling(name);
        let is_sel = visual_idx == selected;

        let (bullet, style_main, style_dim) = if is_sel {
            (
                "●",
                Style::default()
                    .fg(theme.list_selected_fg)
                    .bg(theme.list_selected_bg),
                Style::default()
                    .fg(theme.list_selected_fg)
                    .bg(theme.list_selected_bg),
            )
        } else {
            (
                "○",
                Style::default().fg(theme.fg),
                Style::default().fg(theme.fg_dim),
            )
        };

        lines.push(Line::from(vec![
            Span::styled(format!(" {} ", bullet), style_main.clone()),
            Span::styled(spelling, style_main.clone().add_modifier(Modifier::BOLD)),
            Span::styled(
                if in_family {
                    String::new()
                } else {
                    format!(" /{} ", short)
                },
                style_dim,
            ),
            Span::styled(
                crate::tui::i18n::t_simple(&app.lang, desc).to_string(),
                style_main,
            ),
        ]));

        // Register clickable region for mouse
        let y = inner.y + (visual_idx - first) as u16;
        app.clickable_regions.push(ClickableRegion {
            rect: Rect::new(inner.x, y, inner.width, 1),
            action: ClickAction::SelectCommand(cmd_idx),
        });
    }

    f.render_widget(Paragraph::new(lines), inner);
}

pub fn render_mention_popup(f: &mut Frame, input_area: Rect, app: &mut App, theme: &Theme) {
    if app.mention_popup_selected.is_none() {
        return;
    }
    let mentions = app.filtered_mentions();
    if mentions.is_empty() {
        app.mention_popup_selected = None;
        return;
    }

    // Eight rows at a time, scrolled so the chosen one is always on screen: the
    // popup used to show the first eight and nothing else, so the ninth result
    // of a big project could not be reached (12-11).
    const VISIBLE: usize = 8;
    let selected = app
        .mention_popup_selected
        .unwrap_or(0)
        .min(mentions.len() - 1);
    let first = selected
        .saturating_sub(VISIBLE - 1)
        .min(mentions.len().saturating_sub(VISIBLE));
    let last = (first + VISIBLE).min(mentions.len());

    let menu_height = (last - first + 2) as u16;
    let menu_width = 72u16.min(input_area.width.max(20));
    let menu_y = input_area.y.saturating_sub(menu_height);
    let menu_area = Rect::new(input_area.x, menu_y, menu_width, menu_height);

    f.render_widget(Clear, menu_area);

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(theme.accent))
        .title(Span::styled(
            format!(" {} ", tr!(app, "mention-title")),
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        ));
    let inner = block.inner(menu_area);
    f.render_widget(block, menu_area);

    let mut lines: Vec<Line> = Vec::new();
    for (visual_idx, &hit_idx) in mentions.iter().enumerate().skip(first).take(last - first) {
        let Some(hit) = app.mention_at(hit_idx) else {
            continue;
        };
        let label = hit.label.clone();
        let origin = hit.origin.label(crate::tui::i18n::code(&app.lang));
        let is_sel = visual_idx == selected;

        let (bullet, style_main, style_secondary) = if is_sel {
            let selected = Style::default()
                .fg(theme.list_selected_fg)
                .bg(theme.list_selected_bg);
            ("●", selected, selected)
        } else {
            (
                "○",
                Style::default().fg(theme.fg),
                Style::default().fg(theme.fg_dim),
            )
        };
        // The origin, on the right, so "project / blazer / server" is read as a
        // word and not guessed from an icon or a colour.
        let mut spans = vec![
            Span::styled(format!(" {} ", bullet), style_main.clone()),
            Span::styled(label.clone(), style_main),
        ];
        let used = spans
            .iter()
            .map(|span| span.content.chars().count())
            .sum::<usize>();
        let origin_len = origin.chars().count();
        if used + origin_len + 2 < menu_width as usize {
            let pad = menu_width as usize - used - origin_len - 2;
            spans.push(Span::raw(" ".repeat(pad)));
            spans.push(Span::styled(format!("{origin} "), style_secondary));
        }
        lines.push(Line::from(spans));

        let y = inner.y + (visual_idx - first) as u16;
        app.clickable_regions.push(ClickableRegion {
            rect: Rect::new(inner.x, y, inner.width, 1),
            action: ClickAction::SelectMention(visual_idx),
        });
    }

    f.render_widget(Paragraph::new(lines), inner);
}

pub fn render_mode_popup(f: &mut Frame, _input_area: Rect, app: &mut App, theme: &Theme) {
    if app.mode_menu_selected.is_none() {
        return;
    }

    let modes: Vec<(&str, std::borrow::Cow<'static, str>)> = crate::tui::session_mode::PICKER_MODES
        .iter()
        .map(|&m| {
            let label = match m {
                "ask" => tr!(app, "ask-desc"),
                "edit" => tr!(app, "edit-desc"),
                "auto" => tr!(app, "auto-desc"),
                "yolo" => tr!(app, "yolo-desc"),
                "plan" => tr!(app, "plan-desc"),
                _ => tr!(app, "chat-desc"),
            };
            (m, label)
        })
        .collect();

    let menu_height = (modes.len() + 2) as u16;
    let menu_width = 52u16.min(f.area().width);

    // Position it at the bottom left, above the mode indicator in status bar
    let menu_y = f.area().height.saturating_sub(menu_height + 1);
    let menu_area = Rect::new(0, menu_y, menu_width, menu_height);

    f.render_widget(Clear, menu_area);

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(theme.accent))
        .title(Span::styled(
            format!(" {} ", tr!(app, "mode-picker-title")),
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        ));
    let inner = block.inner(menu_area);
    f.render_widget(block, menu_area);

    let selected = app.mode_menu_selected.unwrap_or(0);
    let mut lines: Vec<Line> = Vec::new();

    for (idx, &(_mode_id, ref label)) in modes.iter().enumerate() {
        let is_sel = idx == selected;

        let (bullet, style_main) = if is_sel {
            (
                "●",
                Style::default()
                    .fg(theme.list_selected_fg)
                    .bg(theme.list_selected_bg),
            )
        } else {
            ("○", Style::default().fg(theme.fg))
        };

        lines.push(Line::from(vec![
            Span::styled(format!(" {} ", bullet), style_main.clone()),
            Span::styled(format!("{}", label), style_main),
        ]));

        // Add clickable region
        let y = inner.y + idx as u16;
        app.clickable_regions.push(ClickableRegion {
            rect: Rect::new(inner.x, y, inner.width, 1),
            action: ClickAction::SelectMode(idx),
        });
    }

    f.render_widget(Paragraph::new(lines), inner);
}

#[cfg(test)]
mod input_render_tests {
    use super::*;
    use crate::tui::theme::Theme;
    use ratatui::{backend::TestBackend, Terminal};

    /// The order menu shows a window of rows that follows the selection,
    /// instead of every order at once.
    #[test]
    fn the_command_menu_scrolls_with_the_selection() {
        assert_eq!(visible_window(50, 0, 12), (0, 12));
        assert_eq!(visible_window(50, 11, 12), (0, 12));
        assert_eq!(visible_window(50, 12, 12), (1, 13));
        assert_eq!(visible_window(50, 49, 12), (38, 50));
        assert_eq!(visible_window(5, 3, 12), (0, 5));
        assert_eq!(visible_window(0, 0, 12), (0, 0));
    }

    /// With every order listed, the menu sits on top of the box and does not
    /// climb to the top of the screen.
    #[test]
    fn the_command_menu_stays_above_the_input() {
        let mut app = App::default();
        let mut terminal = Terminal::new(TestBackend::new(100, 60)).unwrap();
        app.command_menu_selected = Some(0);
        let input = Rect::new(0, 50, 100, 5);
        terminal
            .draw(|f| render_command_menu(f, input, &mut app, &Theme::default()))
            .unwrap();
        let buffer = terminal.backend().buffer().clone();
        let top = (0..50)
            .find(|&y| (0..100).any(|x| buffer[(x, y)].symbol() != " "))
            .expect("the menu is drawn");
        assert!(
            top >= 50 - (COMMAND_MENU_ROWS as u16 + 2),
            "the menu starts at row {top}"
        );
    }

    fn relative_luminance(c: ratatui::style::Color) -> f64 {
        use ratatui::style::Color;
        let channel = |v: u8| {
            let s = v as f64 / 255.0;
            if s <= 0.03928 {
                s / 12.92
            } else {
                ((s + 0.055) / 1.055).powf(2.4)
            }
        };
        match c {
            Color::Rgb(r, g, b) => {
                0.2126 * channel(r) + 0.7152 * channel(g) + 0.0722 * channel(b)
            }
            other => panic!("contrast is only defined for RGB colors, got {other:?}"),
        }
    }

    fn contrast_ratio(a: ratatui::style::Color, b: ratatui::style::Color) -> f64 {
        let (la, lb) = (relative_luminance(a), relative_luminance(b));
        let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
        (hi + 0.05) / (lo + 0.05)
    }

    fn find_text_cells(buffer: &ratatui::buffer::Buffer, text: &str) -> Vec<(u16, u16)> {
        let symbols: Vec<String> = text.chars().map(|c| c.to_string()).collect();
        let len = symbols.len() as u16;
        assert!(len > 0 && len <= buffer.area.width, "text fits on a row");
        for y in 0..buffer.area.height {
            for x in 0..=buffer.area.width - len {
                if symbols.iter().enumerate().all(|(offset, symbol)| {
                    buffer[(x + offset as u16, y)].symbol() == symbol
                }) {
                    return (0..len).map(|offset| (x + offset, y)).collect();
                }
            }
        }
        panic!("{text:?} is not drawn in the popup");
    }

    fn assert_selected_text(
        menu: &str,
        theme_name: &str,
        theme: &Theme,
        buffer: &ratatui::buffer::Buffer,
        text: &str,
    ) {
        for (x, y) in find_text_cells(buffer, text) {
            let cell = &buffer[(x, y)];
            assert_eq!(
                cell.fg, theme.list_selected_fg,
                "{theme_name}: {menu} secondary text at ({x},{y}) must use list_selected_fg"
            );
            assert_eq!(
                cell.bg, theme.list_selected_bg,
                "{theme_name}: {menu} secondary text at ({x},{y}) must use list_selected_bg"
            );
        }
        let ratio = contrast_ratio(theme.list_selected_fg, theme.list_selected_bg);
        assert!(
            ratio >= 4.5,
            "{theme_name}: {menu} selected text contrast is only {ratio:.2}:1"
        );
    }

    #[test]
    fn selected_popup_secondary_text_uses_list_colors_in_every_embedded_theme() {
        for (name, theme) in Theme::catalog(None) {
            let mut mention_app = App::default();
            mention_app.lang = crate::tui::i18n::lang_en();
            mention_app.mention_hits = vec![crate::tui::mentions::MentionHit {
                label: "src/lib.rs".into(),
                path: None,
                origin: crate::tui::mentions::MentionOrigin::Project,
                remote: None,
                image: false,
            }];
            {
                let session = mention_app.active_session_mut().expect("default session");
                session.input = "@".into();
                session.input_cursor = 1;
            }
            mention_app.mention_popup_selected = Some(0);
            let mut terminal = Terminal::new(TestBackend::new(80, 20)).unwrap();
            terminal
                .draw(|f| {
                    render_mention_popup(f, Rect::new(0, 10, 80, 5), &mut mention_app, &theme)
                })
                .unwrap();
            assert_selected_text(
                "@ menu origin",
                &name,
                &theme,
                terminal.backend().buffer(),
                "project",
            );

            let mut mode_app = App::default();
            mode_app.lang = crate::tui::i18n::lang_en();
            mode_app.mode_menu_selected = Some(0);
            let mut terminal = Terminal::new(TestBackend::new(100, 24)).unwrap();
            terminal
                .draw(|f| render_mode_popup(f, Rect::default(), &mut mode_app, &theme))
                .unwrap();
            assert_selected_text(
                "mode menu description",
                &name,
                &theme,
                terminal.backend().buffer(),
                "UI confirmation",
            );
        }
    }

    // P5a — the top border of the input box carries a primary→secondary
    // gradient, matching the topbar's bottom rule. The first and last
    // '─' cells should be color-distinct (different RGB) when the box
    // is wide enough to read the gradient.
    #[test]
    fn input_top_edge_paints_gradient_on_horizontal_segments() {
        let mut app = App::default();
        let theme = Theme::default();
        let backend = TestBackend::new(80, 24);
        let mut terminal = Terminal::new(backend).unwrap();
        // Place the input at the bottom of the screen — that mirrors
        // the production layout.
        let area = Rect::new(0, 18, 80, 6);
        terminal
            .draw(|f| render_input_area(f, area, &mut app, &theme))
            .unwrap();

        let buf = terminal.backend().buffer().clone();
        let y = area.y;
        // Skip the title region (left-aligned, eats ~10 cells from
        // the left corner) and the rounded corners themselves; pick
        // two cells inside the long horizontal '─' run and check
        // their colors differ.
        let left_x = area.x + 18;
        let right_x = area.x + area.width - 2;
        let left = buf.cell((left_x, y)).unwrap();
        let right = buf.cell((right_x, y)).unwrap();
        assert_eq!(left.symbol(), "─", "expected a '─' segment near the left");
        assert_eq!(right.symbol(), "─", "expected a '─' segment near the right");
        let left_fg = left.fg;
        let right_fg = right.fg;
        assert_ne!(
            left_fg, right_fg,
            "gradient endpoints should differ: {left_fg:?} vs {right_fg:?}"
        );
    }

    // Lote 254 — `[ui] input_bottom_gradient` paints the BOTTOM edge row
    // (corners included) secondary→primary, so the box crosses the header's
    // primary→secondary rule. The top edge keeps its usual primary→secondary
    // gradient either way, and without the key the bottom edge keeps the
    // mode-aware border color.
    #[test]
    fn input_bottom_edge_gradient_follows_the_theme_flag() {
        let render = |src: &str| {
            let theme = Theme::load_from_str(src).expect("theme parses");
            let mut app = App::default();
            // «chat» takes the fallthrough arm: the border color is primary.
            app.active_session_mut().expect("default session").mode = "chat".to_string();
            let backend = TestBackend::new(80, 24);
            let mut terminal = Terminal::new(backend).unwrap();
            let area = Rect::new(0, 18, 80, 6);
            terminal
                .draw(|f| render_input_area(f, area, &mut app, &theme))
                .unwrap();
            (terminal.backend().buffer().clone(), area, theme)
        };
        let accents = "[accents]\nprimary = \"#ff0000\"\nsecondary = \"#0000ff\"\n";
        let red = ratatui::style::Color::Rgb(255, 0, 0);
        let blue = ratatui::style::Color::Rgb(0, 0, 255);

        // With the key: the bottom row runs secondary→primary, corners
        // included — the first cell is exactly secondary, the last primary.
        let (buf, area, _theme) =
            render(&format!("{accents}[ui]\ninput_bottom_gradient = true\n"));
        let y_bottom = area.y + area.height - 1;
        let first = buf.cell((area.x, y_bottom)).unwrap();
        let last = buf.cell((area.x + area.width - 1, y_bottom)).unwrap();
        assert_eq!(first.symbol(), "╰", "rounded bottom-left corner");
        assert_eq!(last.symbol(), "╯", "rounded bottom-right corner");
        assert_eq!(first.fg, blue, "the bottom edge starts at secondary");
        assert_eq!(last.fg, red, "the bottom edge ends at primary");

        // The top edge keeps the usual direction even with the key set.
        let y_top = area.y;
        let dashes: Vec<u16> = (area.x + 1..area.x + area.width - 1)
            .filter(|&x| buf.cell((x, y_top)).unwrap().symbol() == "─")
            .collect();
        assert!(!dashes.is_empty(), "the top edge paints '─' segments");
        // The t the painter uses: x_start = area.x + 1, span = width - 2.
        let t = |x: u16| (x - 1) as f32 / 78.0;
        let first_dash = dashes[0];
        let last_dash = dashes[dashes.len() - 1];
        assert_eq!(
            buf.cell((first_dash, y_top)).unwrap().fg,
            lerp_rgb(red, blue, t(first_dash)),
            "the top edge still starts at primary"
        );
        assert_eq!(
            buf.cell((last_dash, y_top)).unwrap().fg,
            lerp_rgb(red, blue, t(last_dash)),
            "the top edge still reaches secondary"
        );

        // Without the key the bottom edge keeps the mode-aware border color
        // on every cell, corners included.
        let (buf, area, theme) = render(accents);
        let y_bottom = area.y + area.height - 1;
        for x in area.x..area.x + area.width {
            assert_eq!(
                buf.cell((x, y_bottom)).unwrap().fg,
                theme.primary,
                "cell {x} of the bottom edge keeps the border color"
            );
        }
    }

    fn render_input_text(input: &str, cursor: usize) -> String {
        let mut app = App::default();
        let session = app.active_session_mut().expect("default session");
        session.input = input.to_string();
        session.input_cursor = cursor;

        let theme = Theme::default();
        let backend = TestBackend::new(24, 6);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|f| render_input_area(f, Rect::new(0, 0, 24, 6), &mut app, &theme))
            .unwrap();
        terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect()
    }

    // Audio and video ride the same /attach path as images; the chip icon
    // says which kind of file it is.
    #[test]
    fn attachment_icon_follows_the_mime_type() {
        assert_eq!(attachment_icon("image/png"), "📷");
        assert_eq!(attachment_icon("image/jpeg"), "📷");
        assert_eq!(attachment_icon("audio/mpeg"), "🎵");
        assert_eq!(attachment_icon("audio/wav"), "🎵");
        assert_eq!(attachment_icon("video/mp4"), "🎬");
        assert_eq!(attachment_icon("video/webm"), "🎬");
        // Unknown or empty MIME: the attachment is still shown, as an image —
        // ImageAttachment::from_path falls back to image/png.
        assert_eq!(attachment_icon(""), "📷");
        assert_eq!(attachment_icon("application/pdf"), "📷");
    }

    #[test]
    fn the_composer_title_uses_the_attachment_kind_icon_or_the_mixed_icon() {
        use blazer_common::llm::ImageAttachment;
        let mut app = App::default();
        app.active_session_mut()
            .unwrap()
            .pending_images
            .push(ImageAttachment::from_path("/tmp/a.wav"));
        let audio = render_the_composer(&mut app, 80, 4);
        assert!(audio.contains('🎵'), "{audio}");
        assert!(audio.contains('1'), "{audio}");
        assert!(!audio.contains('📷'), "{audio}");

        let mut app = App::default();
        app.active_session_mut()
            .unwrap()
            .pending_images
            .extend([
                ImageAttachment::from_path("/tmp/una.png"),
                ImageAttachment::from_path("/tmp/otra.png"),
            ]);
        let images = render_the_composer(&mut app, 80, 4);
        assert!(images.contains('📷'), "{images}");
        assert!(images.contains('2'), "{images}");

        let mut app = App::default();
        app.active_session_mut()
            .unwrap()
            .pending_images
            .extend([
                ImageAttachment::from_path("/tmp/a.wav"),
                ImageAttachment::from_path("/tmp/una.png"),
            ]);
        let mixed = render_the_composer(&mut app, 80, 4);
        assert!(mixed.contains('📎'), "{mixed}");
        assert!(mixed.contains('2'), "{mixed}");
        assert!(!mixed.contains('📷'), "{mixed}");
        assert!(!mixed.contains('🎵'), "{mixed}");
    }

    // Reported 2026-11-11: the queue line showed only the first message, so
    // with several waiting there was no way to see what else was in it.
    #[test]
    fn the_queue_rows_show_up_to_three_messages_with_their_images() {
        use blazer_common::llm::ImageAttachment;
        use blazer_core::command_queue::{CommandPriority, QueuedCommand};

        let mut app = App::default();
        app.command_queue().push(
            QueuedCommand::UserMessage("primera".into()),
            CommandPriority::Normal,
        );
        app.command_queue().push(
            QueuedCommand::UserTurn {
                text: "segunda".into(),
                images: vec![
                    ImageAttachment::from_path("/tmp/una.png"),
                    ImageAttachment::from_path("/tmp/otra.png"),
                ],
                citations: Vec::new(),
            },
            CommandPriority::Normal,
        );
        app.command_queue().push(
            QueuedCommand::UserMessage("tercera".into()),
            CommandPriority::Normal,
        );

        let theme = Theme::default();
        let area = Rect::new(0, 0, 80, 7);
        let backend = TestBackend::new(area.width, area.height);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|f| render_input_area(f, area, &mut app, &theme))
            .unwrap();
        let text: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect();

        assert!(
            text.contains("▶ primera"),
            "first row marks the next out: {text}"
        );
        assert!(text.contains("segunda (+2 img)"), "{text}");
        assert!(text.contains("tercera"), "{text}");
    }

    /// Renders the composer at a given size and returns everything on screen.
    fn render_the_composer(app: &mut App, width: u16, height: u16) -> String {
        let theme = Theme::default();
        let area = Rect::new(0, 0, width, height);
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|f| render_input_area(f, area, app, &theme))
            .unwrap();
        terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect()
    }

    /// Design of 2026-12-03 (B): «¿alguna forma de saber si un mensaje es para
    /// el final o para en cuanto pueda?». The two kinds were painted exactly
    /// alike, so there was none. Each row now says which one it is.
    #[test]
    fn the_queue_rows_say_at_the_end_or_now() {
        use blazer_core::command_queue::{CommandPriority, QueuedCommand};

        let mut app = App::default();
        app.command_queue().push(
            QueuedCommand::UserTurn {
                text: "cambia el color del botón".into(),
                images: vec![],
                citations: vec![],
            },
            CommandPriority::Normal,
        );
        app.command_queue().push(
            QueuedCommand::Reminder {
                id: "r1".into(),
                text: "mira también el log de ayer".into(),
                images: vec![],
            },
            CommandPriority::Normal,
        );

        let text = render_the_composer(&mut app, 90, 6);
        assert!(
            text.contains('⏳') && text.contains("Al final"),
            "the at-the-end row carries no label: {text}"
        );
        assert!(
            text.contains('⚡') && text.contains("Ya"),
            "the now row carries no label: {text}"
        );
    }

    /// Same screen, other language: the labels are born in both.
    #[test]
    fn the_queue_labels_are_written_in_english_too() {
        use blazer_core::command_queue::{CommandPriority, QueuedCommand};

        let mut app = App::default();
        app.lang = crate::tui::i18n::lang_en();
        app.command_queue().push(
            QueuedCommand::UserTurn {
                text: "change the button colour".into(),
                images: vec![],
                citations: vec![],
            },
            CommandPriority::Normal,
        );
        app.command_queue().push(
            QueuedCommand::Reminder {
                id: "r1".into(),
                text: "look at yesterday's log".into(),
                images: vec![],
            },
            CommandPriority::Normal,
        );

        let text = render_the_composer(&mut app, 90, 6);
        assert!(text.contains("At the end"), "{text}");
        assert!(text.contains("Now"), "{text}");
        assert!(
            !text.contains("Al final") && !text.contains("⚡ Ya"),
            "Spanish leaked into the English screen: {text}"
        );
    }

    /// A «ya» cannot be read while the agent waits for an answer: the label has
    /// to say when it will be, or it reads as if it were stuck.
    #[test]
    fn a_now_message_waiting_for_an_answer_says_so() {
        use blazer_core::command_queue::{CommandPriority, QueuedCommand};

        let mut app = App::default();
        app.status = crate::tui::AppStatus::WaitingApproval;
        app.command_queue().push(
            QueuedCommand::Reminder {
                id: "r1".into(),
                text: "mira el log".into(),
                images: vec![],
            },
            CommandPriority::Normal,
        );

        let text = render_the_composer(&mut app, 90, 6);
        assert!(
            text.contains("se leerá cuando contestes"),
            "the now row promises a moment that has not come: {text}"
        );
    }

    /// The key that makes a message wait at the end and the one that jumps it
    /// to the next safe step are on the box, where the person is looking.
    #[test]
    fn while_the_agent_works_the_composer_title_says_what_each_key_does() {
        let mut app = App::default();
        app.keyboard_enhanced = true;
        app.status = crate::tui::AppStatus::Generating;
        app.active_session_mut().unwrap().is_agent_running = true;

        let text = render_the_composer(&mut app, 90, 4);
        assert!(text.contains("Enter: al final"), "{text}");
        assert!(text.contains("Ctrl+Enter: ya"), "{text}");

        // A terminal that cannot tell Ctrl+Enter from Enter gets the prefix
        // that does the same thing, or the label would be a lie.
        app.keyboard_enhanced = false;
        let text = render_the_composer(&mut app, 90, 4);
        assert!(text.contains("!reminder: ya"), "{text}");
        assert!(!text.contains("Ctrl+Enter: ya"), "{text}");

        // Idle, Enter sends at once: there is no choice to explain.
        app.status = crate::tui::AppStatus::Ready;
        app.active_session_mut().unwrap().is_agent_running = false;
        let text = render_the_composer(&mut app, 90, 4);
        assert!(!text.contains("Enter: al final"), "{text}");
    }

    #[test]
    fn without_room_the_queue_rows_show_only_the_first_message() {
        use blazer_core::command_queue::{CommandPriority, QueuedCommand};

        let mut app = App::default();
        for message in ["primera", "segunda", "tercera"] {
            app.command_queue().push(
                QueuedCommand::UserMessage(message.into()),
                CommandPriority::Normal,
            );
        }

        let theme = Theme::default();
        // Inner height 2: one row for the queue, one for the input.
        let area = Rect::new(0, 0, 80, 4);
        let backend = TestBackend::new(area.width, area.height);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|f| render_input_area(f, area, &mut app, &theme))
            .unwrap();
        let text: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect();

        assert!(text.contains("primera"), "{text}");
        assert!(!text.contains("segunda"), "no room, only the first: {text}");
        assert!(!text.contains("tercera"), "no room, only the first: {text}");
    }

    /// 2026-11-11: «Otra respuesta» no longer has a second text box. The
    /// composer is the answer, and its title has to say so.
    #[test]
    fn the_composer_title_says_the_text_answers_the_pending_question() {
        let mut app = App::default();
        app.active_session_mut().unwrap().pending_user_question =
            Some(crate::tui::models::PendingUserQuestion {
                question: "¿Cómo sigo?".into(),
                options: vec!["uno".into()],
                allow_freeform: true,
                selected_option: Some(1),
                freeform_active: true,
                freeform_answer: String::new(),
                freeform_answer_cursor: 0,
                freeform_answer_images: vec![],
                parked_input: Some(String::new()),
                parked_input_cursor: 0,
                parked_images: vec![],
                rich: None,
                position: None,
                toggled: vec![],
            });
        let expected = crate::tui::i18n::t_simple(&app.lang, "input-title-answer").into_owned();

        let area = Rect::new(0, 0, 40, 4);
        let theme = Theme::default();
        let backend = TestBackend::new(area.width, area.height);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|f| render_input_area(f, area, &mut app, &theme))
            .unwrap();
        let text: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect();

        assert!(text.contains(&expected), "missing {expected:?} in: {text}");
    }

    /// Ctrl+S leaves the box empty on purpose, so the box has to say that
    /// something is parked beside it: otherwise the text looks lost and the
    /// person presses the key again only by memory.
    #[test]
    fn the_composer_title_says_a_message_is_parked() {
        let mut app = App::default();
        let idle = render_the_composer(&mut app, 80, 4);
        assert!(!idle.contains("aparcado"), "nothing is parked yet: {idle}");

        app.active_session_mut().unwrap().input = "a medias".into();
        app.active_session_mut().unwrap().input_cursor = 8;
        assert!(app.stash_or_restore_input(), "the key parked nothing");

        let text = render_the_composer(&mut app, 80, 4);
        assert!(text.contains("aparcado"), "the mark is missing: {text}");

        app.lang = crate::tui::i18n::lang_en();
        let text = render_the_composer(&mut app, 80, 4);
        assert!(text.contains("parked"), "the mark in English: {text}");
        assert!(!text.contains("aparcado"), "one language at a time: {text}");
    }

    #[test]
    fn input_viewport_follows_cursor_instead_of_staying_at_the_bottom() {
        let prompt = "first\nsecond\nthird\nfourth\nfifth\nsixth";
        let top = render_input_text(prompt, 0);
        assert!(top.contains("first"));
        assert!(top.contains("fourth"));
        assert!(!top.contains("fifth"));
        assert!(!top.contains("sixth"));

        let bottom = render_input_text(prompt, prompt.len());
        assert!(!bottom.contains("first"));
        assert!(bottom.contains("third"));
        assert!(bottom.contains("sixth"));
    }

    /// Render `input` with the caret at `cursor` in a box of the given size, so a
    /// test can choose the wrap width (the inner width, minus 2 for the borders).
    fn render_input_in(input: &str, cursor: usize, area: Rect) -> ratatui::buffer::Buffer {
        let mut app = App::default();
        app.cursor_blink_on = true;
        app.terminal_focused = true;
        let session = app.active_session_mut().expect("default session");
        session.input = input.to_string();
        session.input_cursor = cursor;

        let theme = Theme::default();
        let backend = TestBackend::new(area.width, area.height);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|f| render_input_area(f, area, &mut app, &theme))
            .unwrap();
        terminal.backend().buffer().clone()
    }

    #[test]
    fn a_cursor_on_a_dropped_space_is_drawn_at_the_end_of_its_line() {
        // Width 3: the wrap trims the space at index 2, so the caret stood on a
        // character no line contained — it was drawn nowhere at all, and the
        // viewport followed the last line instead.
        let area = Rect::new(0, 0, 7, 6);
        let theme = Theme::default();
        let buf = render_input_in("ab cd ef", 2, area);

        // Inner row 0 holds "> ab" plus the caret block on the space: the first
        // cell of the inner area is the '>', 'a' and 'b' follow, and the caret
        // is the fourth.
        let (x, y) = (area.x + 4, area.y + 1);
        assert_eq!(buf.cell((x, y)).unwrap().symbol(), "b", "line 0 is 'ab'");
        let caret = buf.cell((x + 1, y)).unwrap();
        assert_eq!(
            caret.bg, theme.cursor,
            "the caret must be drawn on the space it stands on, at the end of the line"
        );
        // Nothing on the following lines wears the caret colour.
        for row in 2..4 {
            for col in area.x + 1..area.x + 5 {
                assert_ne!(
                    buf.cell((col, row)).unwrap().bg,
                    theme.cursor,
                    "only one cell may show the caret"
                );
            }
        }
    }

    #[test]
    fn the_input_viewport_follows_a_cursor_sitting_on_a_dropped_space() {
        // Two inner rows, four wrapped lines: with the caret on the space that
        // closes the first line, the view must show the first lines. It used to
        // think the caret was on the last one and scrolled to the end.
        let area = Rect::new(0, 0, 7, 4);
        let buf = render_input_in("ab cd ef gh", 2, area);
        let text: String = buf
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect::<String>();
        assert!(text.contains("ab"), "{text}");
        assert!(text.contains("cd"), "{text}");
        assert!(!text.contains("ef"), "the viewport scrolled away: {text}");
        assert!(!text.contains("gh"), "the viewport scrolled away: {text}");
    }

    /// Lote 185: the words the ear is hearing are painted in the box, in the
    /// theme's grey, right where they will land. They used to live in the
    /// footer, under a «busy» tone, rewriting themselves out of sight.
    #[test]
    fn the_ear_in_flight_paints_its_words_in_the_box_in_grey() {
        let mut app = App::default();
        app.cursor_blink_on = true;
        app.terminal_focused = true;
        app.dictation_event(crate::dictation::DictationEvent::Transcribing);
        app.dictation_event(crate::dictation::DictationEvent::Text {
            text: "el parcial".to_string(),
            partial: true,
        });

        let theme = Theme::default();
        let area = Rect::new(0, 0, 40, 5);
        let backend = TestBackend::new(area.width, area.height);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|f| render_input_area(f, area, &mut app, &theme))
            .unwrap();
        let buf = terminal.backend().buffer().clone();

        // Inner row 0, two cells in for the prompt, then the caret's own cell
        // (an empty box has nothing else), then the grey words.
        let row = area.y + 1;
        let start = area.x + 1 + 3;
        let painted: String = (start..start + 10)
            .map(|x| buf.cell((x, row)).unwrap().symbol().to_string())
            .collect();
        assert_eq!(painted, "el parcial", "the words are in the box");
        assert_eq!(
            buf.cell((start, row)).unwrap().fg,
            theme.fg_dim,
            "in the grey the theme gives what is not text yet"
        );

        // And the box's own text is still the person's: nothing was inserted.
        assert_eq!(app.active_session().unwrap().input, "");
    }

    /// Lote 185: a click on the composer's words puts the caret where it landed,
    /// the way every other text box on every other surface does. Until now the
    /// pointer had nothing to say to the box at all.
    #[test]
    fn a_click_on_the_words_puts_the_caret_there() {
        let mut app = App::default();
        app.cursor_blink_on = true;
        app.terminal_focused = true;
        {
            let session = app.active_session_mut().expect("default session");
            session.input = "hola mundo".to_string();
            session.input_cursor = 0;
        }

        let theme = Theme::default();
        let area = Rect::new(0, 0, 40, 5);
        let backend = TestBackend::new(area.width, area.height);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|f| render_input_area(f, area, &mut app, &theme))
            .unwrap();

        // The fifth cell of the text is the space before «mundo»: the caret
        // lands in front of it, in the middle of the line.
        app.handle_click(area.x + 1 + 2 + 5, area.y + 1);
        assert_eq!(
            app.active_session().unwrap().input_cursor,
            5,
            "the caret is where the click landed"
        );

        // Past the last word the caret is at the end, and a click before it puts
        // it back at the start.
        app.handle_click(area.x + 1 + 2 + 30, area.y + 1);
        assert_eq!(app.active_session().unwrap().input_cursor, 10);
        app.handle_click(area.x + 1, area.y + 1);
        assert_eq!(app.active_session().unwrap().input_cursor, 0);
    }
}
