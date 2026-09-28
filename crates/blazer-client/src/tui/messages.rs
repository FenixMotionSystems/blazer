use crate::tui::theme::{lerp_rgb, Theme};
use ratatui::{
    style::{Modifier, Style},
    text::{Line, Span},
};
use std::path::Path;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// Shared text formatting helpers for the TUI transcript and input widgets.
///
/// This intentionally lives outside `mod.rs` so we can keep growing it toward a
/// richer renderer without burying layout
/// logic inside the event loop.
///
/// TODO(blazer): finish emoji-perfect cursor/selection handling by moving the
/// input editor and mouse selection math from scalar values to grapheme cells.
/// TODO(blazer): grow this module into the home for richer markdown formatting,
/// code fences, tables and snapshot-tested transcript rendering.

#[derive(Clone, Debug, Default)]
pub struct TextPreview {
    pub visible_text: String,
    pub shown_lines: usize,
    pub total_lines: usize,
}

impl TextPreview {
    pub fn hidden_lines(&self) -> usize {
        self.total_lines.saturating_sub(self.shown_lines)
    }
}

pub fn display_width(text: &str) -> usize {
    UnicodeWidthStr::width(text)
}

pub fn line_display_width(line: &Line) -> usize {
    line.spans
        .iter()
        .map(|span| display_width(span.content.as_ref()))
        .sum()
}

pub fn visual_height_of(line: &Line, width: usize) -> u16 {
    if width == 0 {
        return 1;
    }

    let len = line_display_width(line);
    if len == 0 {
        1
    } else {
        len.div_ceil(width).max(1) as u16
    }
}

/// Which visual line a caret at `cursor_char_idx` belongs to.
///
/// `wrap_char_ranges` trims the whitespace it breaks on, so the space is in no
/// range at all: `ab cd ef` at width 3 gives (0,2), (3,5), (6,8), and a caret at
/// index 2 belongs to none of them. Callers used to answer "the last line",
/// which sent ↑/↓ — and the viewport — somewhere else entirely.
///
/// The caret belongs to the line that ENDS at or after it: index 2 sits right
/// after `ab` in the unwrapped text, and a trailing space is never drawn at the
/// end of a wrapped line, so the caret was already there. Handing it to the
/// *next* line instead would put it under `cd`, a visible jump for no gain.
pub fn line_for_cursor(ranges: &[(usize, usize)], cursor_char_idx: usize) -> usize {
    if let Some(line) = ranges
        .iter()
        .position(|&(start, end)| cursor_char_idx >= start && cursor_char_idx < end)
    {
        return line;
    }
    ranges
        .iter()
        .position(|&(start, _)| start > cursor_char_idx)
        .unwrap_or(ranges.len())
        .saturating_sub(1)
}

/// The wrapped lines plus the caret's line, with the line repaired when the
/// caret stands on a space the wrap dropped.
///
/// Navigation only needs [`line_for_cursor`]: the column it wants is clamped to
/// the line's end anyway. The renderer needs this one, because a dropped space
/// that belongs to no line is a caret it cannot draw at all. A run of several
/// dropped spaces grows that line one column past the wrap width; the caret
/// staying put is worth more than the wrap staying exact.
pub fn wrap_char_ranges_with_cursor(
    chars: &[char],
    width: usize,
    cursor_char_idx: usize,
) -> (Vec<(usize, usize)>, usize) {
    let mut ranges = wrap_char_ranges(chars, width);
    let line = line_for_cursor(&ranges, cursor_char_idx);
    let (start, end) = ranges[line];
    if cursor_char_idx < start || cursor_char_idx >= end {
        ranges[line].1 = end.max(cursor_char_idx + 1);
    }
    (ranges, line)
}

pub fn wrap_char_ranges(chars: &[char], width: usize) -> Vec<(usize, usize)> {
    if chars.is_empty() {
        return vec![(0, 0)];
    }
    if width == 0 {
        return vec![(0, chars.len())];
    }

    let mut out = Vec::new();
    let mut start = 0usize;

    while start < chars.len() {
        if !out.is_empty() {
            // Skip spaces only — newlines must NOT be stripped; they start a new visual line
            while start < chars.len() && chars[start] == ' ' {
                start += 1;
            }
            if start >= chars.len() {
                break;
            }
        }

        let mut current_width = 0usize;
        let mut end = start;
        let mut last_break = None;

        while end < chars.len() {
            let ch = chars[end];
            // Hard newline: include it in the range, then force a line break
            if ch == '\n' {
                end += 1;
                break;
            }
            let char_width = UnicodeWidthChar::width(ch).unwrap_or(0);
            let next_width = current_width + char_width;
            if end > start && next_width > width {
                break;
            }

            current_width = next_width;
            if ch.is_whitespace() && end > start {
                last_break = Some(end);
            }
            end += 1;
        }

        if end >= chars.len() {
            out.push((start, chars.len()));
            break;
        }

        // If the range ended due to a hard newline, emit without soft-wrap trimming
        if end > start && chars[end - 1] == '\n' {
            out.push((start, end));
            start = end;
            continue;
        }

        if let Some(break_idx) = last_break {
            let mut trimmed = break_idx;
            while trimmed > start && chars[trimmed - 1].is_whitespace() {
                trimmed -= 1;
            }
            out.push((start, trimmed.max(start + 1)));
            start = break_idx + 1;
        } else {
            let hard_end = end.max(start + 1);
            out.push((start, hard_end));
            start = hard_end;
        }
    }

    if out.is_empty() {
        vec![(0, chars.len())]
    } else {
        out
    }
}

pub fn wrap_plain_text(text: &str, width: usize) -> Vec<String> {
    if width == 0 {
        return vec![String::new()];
    }

    let mut out = Vec::new();
    for raw_line in text.split('\n') {
        if raw_line.is_empty() {
            out.push(String::new());
            continue;
        }

        out.extend(wrap_single_line(raw_line, width));
    }

    if out.is_empty() {
        vec![String::new()]
    } else {
        out
    }
}

pub fn preview_text_block(text: &str, max_lines: usize) -> TextPreview {
    let total_lines = text.lines().count();
    if max_lines == 0 || total_lines == 0 {
        return TextPreview {
            visible_text: String::new(),
            shown_lines: 0,
            total_lines,
        };
    }

    let visible_lines = text.lines().take(max_lines).collect::<Vec<_>>();
    TextPreview {
        visible_text: visible_lines.join("\n"),
        shown_lines: visible_lines.len(),
        total_lines,
    }
}

pub fn looks_like_markdown_path(path: &str) -> bool {
    Path::new(path)
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| matches!(ext.to_ascii_lowercase().as_str(), "md" | "mdx" | "markdown"))
        .unwrap_or(false)
}

pub fn truncate_display_text(text: &str, max_width: usize) -> String {
    if max_width == 0 {
        return String::new();
    }
    if display_width(text) <= max_width {
        return text.to_string();
    }

    let ellipsis = "…";
    let ellipsis_width = display_width(ellipsis);
    if ellipsis_width >= max_width {
        return ellipsis.to_string();
    }

    let mut out = String::new();
    let mut used = 0usize;
    for grapheme in text.graphemes(true) {
        let grapheme_width = display_width(grapheme);
        if used + grapheme_width + ellipsis_width > max_width {
            break;
        }
        out.push_str(grapheme);
        used += grapheme_width;
    }
    out.push_str(ellipsis);
    out
}

pub fn render_markdown_prefixed(
    text: &str,
    width: usize,
    prefix: &str,
    prefix_style: Style,
    base_style: Style,
    theme: &Theme,
) -> Vec<Line<'static>> {
    if width == 0 {
        return vec![Line::from("")];
    }

    let mut lines = Vec::new();
    let mut in_code_block = false;
    let raw_lines = text.split('\n').collect::<Vec<_>>();
    let mut index = 0usize;

    while index < raw_lines.len() {
        let raw_line = raw_lines[index];
        let trimmed = raw_line.trim_start();
        let indent = raw_line.len().saturating_sub(trimmed.len());
        let indent_text = " ".repeat(indent);

        if trimmed.starts_with("```") {
            in_code_block = !in_code_block;
            let lang = trimmed.trim_start_matches('`').trim();
            let label = if lang.is_empty() {
                "code".to_string()
            } else {
                lang.to_string()
            };
            let fence = if in_code_block {
                format!("── {} ─────────────────────", label)
            } else {
                "──────────────────────────────".to_string()
            };
            push_wrapped_chunks(
                &mut lines,
                prefix,
                prefix_style,
                vec![StyledChunk::new(fence, base_style.fg(theme.fg_dim))],
                width,
            );
            index += 1;
            continue;
        }

        if !in_code_block
            && index + 1 < raw_lines.len()
            && looks_like_table_row(raw_line)
            && is_table_separator(raw_lines[index + 1])
        {
            let header = parse_table_cells(raw_line);
            let mut rows = Vec::new();
            index += 2;
            while index < raw_lines.len() && looks_like_table_row(raw_lines[index]) {
                rows.push(parse_table_cells(raw_lines[index]));
                index += 1;
            }
            push_table_block(&mut lines, prefix, prefix_style, width, theme, header, rows);
            continue;
        }

        if raw_line.is_empty() {
            lines.push(prefixed_line(
                prefix,
                prefix_style,
                vec![Span::raw(String::new())],
            ));
            index += 1;
            continue;
        }

        if in_code_block {
            push_wrapped_chunks(
                &mut lines,
                prefix,
                prefix_style,
                vec![StyledChunk::new(
                    raw_line.to_string(),
                    base_style.fg(theme.info),
                )],
                width,
            );
            index += 1;
            continue;
        }

        if is_horizontal_rule(trimmed) {
            push_wrapped_chunks(
                &mut lines,
                prefix,
                prefix_style,
                vec![StyledChunk::new(
                    "─".repeat(width.saturating_sub(display_width(prefix)).max(8).min(48)),
                    base_style.fg(theme.fg_dim),
                )],
                width,
            );
            index += 1;
            continue;
        }

        let chunks = if let Some(rest) = trimmed.strip_prefix("###### ") {
            // H6 — fg_dim faded towards bg, no bold
            parse_inline_chunks(
                &format!("{}{}", indent_text, rest),
                base_style.fg(lerp_rgb(theme.fg_dim, theme.bg, 0.65)),
                theme,
            )
        } else if let Some(rest) = trimmed.strip_prefix("##### ") {
            // H5 — fg_dim slightly faded towards bg, bold
            parse_inline_chunks(
                &format!("{}{}", indent_text, rest),
                base_style
                    .fg(lerp_rgb(theme.fg_dim, theme.bg, 0.45))
                    .add_modifier(Modifier::BOLD),
                theme,
            )
        } else if let Some(rest) = trimmed.strip_prefix("#### ") {
            // H4 — fg_dim barely faded towards bg, bold
            parse_inline_chunks(
                &format!("{}{}", indent_text, rest),
                base_style
                    .fg(lerp_rgb(theme.fg_dim, theme.bg, 0.25))
                    .add_modifier(Modifier::BOLD),
                theme,
            )
        } else if let Some(rest) = trimmed.strip_prefix("### ") {
            // H3 — fg_dim, bold
            parse_inline_chunks(
                &format!("{}{}", indent_text, rest),
                base_style.fg(theme.fg_dim).add_modifier(Modifier::BOLD),
                theme,
            )
        } else if let Some(rest) = trimmed.strip_prefix("## ") {
            // H2 — accent color, bold
            parse_inline_chunks(
                &format!("{}{}", indent_text, rest),
                base_style.fg(theme.accent).add_modifier(Modifier::BOLD),
                theme,
            )
        } else if let Some(rest) = trimmed.strip_prefix("# ") {
            // H1 — primary color, bold + underline
            parse_inline_chunks(
                &format!("{}{}", indent_text, rest),
                base_style
                    .fg(theme.primary)
                    .add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
                theme,
            )
        } else if let Some(rest) = trimmed.strip_prefix("> ") {
            let mut chunks = vec![StyledChunk::new(
                format!("{}│ ", indent_text),
                base_style.fg(theme.fg_dim),
            )];
            chunks.extend(parse_inline_chunks(
                rest,
                base_style.fg(theme.fg_dim),
                theme,
            ));
            chunks
        } else if let Some((done, rest)) = parse_task_bullet(trimmed) {
            let marker = if done { "✓ " } else { "○ " };
            let marker_style = if done {
                base_style.fg(theme.success).add_modifier(Modifier::BOLD)
            } else {
                base_style.fg(theme.fg_dim).add_modifier(Modifier::BOLD)
            };
            let content_style = if done {
                base_style
                    .fg(theme.fg_dim)
                    .add_modifier(Modifier::CROSSED_OUT)
            } else {
                base_style
            };
            let mut chunks = vec![StyledChunk::new(
                format!("{}{}", indent_text, marker),
                marker_style,
            )];
            chunks.extend(parse_inline_chunks(rest, content_style, theme));
            chunks
        } else if let Some(rest) = parse_unordered_bullet(trimmed) {
            let mut chunks = vec![StyledChunk::new(
                format!("{}• ", indent_text),
                base_style.fg(theme.accent).add_modifier(Modifier::BOLD),
            )];
            chunks.extend(parse_inline_chunks(rest, base_style, theme));
            chunks
        } else if let Some((marker, rest)) = parse_ordered_bullet(trimmed) {
            let mut chunks = vec![StyledChunk::new(
                format!("{}{} ", indent_text, marker),
                base_style.fg(theme.secondary).add_modifier(Modifier::BOLD),
            )];
            chunks.extend(parse_inline_chunks(rest, base_style, theme));
            chunks
        } else {
            parse_inline_chunks(raw_line, base_style, theme)
        };

        push_wrapped_chunks(&mut lines, prefix, prefix_style, chunks, width);
        index += 1;
    }

    if lines.is_empty() {
        vec![prefixed_line(
            prefix,
            prefix_style,
            vec![Span::raw(String::new())],
        )]
    } else {
        lines
    }
}

fn wrap_single_line(line: &str, width: usize) -> Vec<String> {
    let graphemes = line.graphemes(true).collect::<Vec<_>>();
    if graphemes.is_empty() {
        return vec![String::new()];
    }

    let mut out = Vec::new();
    let mut start = 0usize;

    while start < graphemes.len() {
        if !out.is_empty() {
            while start < graphemes.len() && graphemes[start].trim().is_empty() {
                start += 1;
            }
            if start >= graphemes.len() {
                break;
            }
        }

        let mut current_width = 0usize;
        let mut end = start;
        let mut last_break = None;

        while end < graphemes.len() {
            let grapheme = graphemes[end];
            let grapheme_width = display_width(grapheme);
            let next_width = current_width + grapheme_width;
            if end > start && next_width > width {
                break;
            }

            current_width = next_width;
            if grapheme.trim().is_empty() && end > start {
                last_break = Some(end);
            }
            end += 1;
        }

        if end >= graphemes.len() {
            out.push(graphemes[start..].concat());
            break;
        }

        if let Some(break_idx) = last_break {
            let mut trimmed = break_idx;
            while trimmed > start && graphemes[trimmed - 1].trim().is_empty() {
                trimmed -= 1;
            }
            out.push(graphemes[start..trimmed.max(start + 1)].concat());
            start = break_idx + 1;
        } else {
            let hard_end = end.max(start + 1);
            out.push(graphemes[start..hard_end].concat());
            start = hard_end;
        }
    }

    if out.is_empty() {
        vec![String::new()]
    } else {
        out
    }
}

#[derive(Clone)]
struct StyledChunk {
    text: String,
    style: Style,
}

impl StyledChunk {
    fn new(text: impl Into<String>, style: Style) -> Self {
        Self {
            text: text.into(),
            style,
        }
    }
}

#[derive(Clone)]
struct StyledToken {
    text: String,
    style: Style,
    is_whitespace: bool,
}

fn prefixed_line(
    prefix: &str,
    prefix_style: Style,
    mut spans: Vec<Span<'static>>,
) -> Line<'static> {
    let mut line_spans = Vec::with_capacity(spans.len() + 1);
    line_spans.push(Span::styled(prefix.to_string(), prefix_style));
    line_spans.append(&mut spans);
    Line::from(line_spans)
}

fn push_wrapped_chunks(
    lines: &mut Vec<Line<'static>>,
    prefix: &str,
    prefix_style: Style,
    chunks: Vec<StyledChunk>,
    width: usize,
) {
    let prefix_width = display_width(prefix);
    let available = width.saturating_sub(prefix_width).max(1);
    let wrapped = wrap_styled_chunks(chunks, available);
    if wrapped.is_empty() {
        lines.push(prefixed_line(
            prefix,
            prefix_style,
            vec![Span::raw(String::new())],
        ));
        return;
    }

    for line_chunks in wrapped {
        lines.push(prefixed_line(
            prefix,
            prefix_style,
            styled_chunks_to_spans(line_chunks),
        ));
    }
}

fn finalize_wrapped_line(chunks: &mut Vec<StyledChunk>) -> Vec<StyledChunk> {
    while matches!(chunks.last(), Some(last) if last.text.trim().is_empty()) {
        chunks.pop();
    }

    if chunks.is_empty() {
        return vec![StyledChunk::new(String::new(), Style::default())];
    }

    let mut merged: Vec<StyledChunk> = Vec::new();
    for chunk in chunks.drain(..) {
        if let Some(last) = merged.last_mut() {
            if last.style == chunk.style {
                last.text.push_str(&chunk.text);
                continue;
            }
        }
        merged.push(chunk);
    }

    merged
}

fn styled_chunks_to_spans(chunks: Vec<StyledChunk>) -> Vec<Span<'static>> {
    chunks
        .into_iter()
        .map(|chunk| Span::styled(chunk.text, chunk.style))
        .collect::<Vec<_>>()
}

fn wrap_styled_chunks(chunks: Vec<StyledChunk>, available: usize) -> Vec<Vec<StyledChunk>> {
    if chunks.is_empty() {
        return vec![vec![StyledChunk::new(String::new(), Style::default())]];
    }

    let tokens = tokenize_chunks(chunks);
    if tokens.is_empty() {
        return vec![vec![StyledChunk::new(String::new(), Style::default())]];
    }

    let mut out: Vec<Vec<StyledChunk>> = Vec::new();
    let mut current: Vec<StyledChunk> = Vec::new();
    let mut current_width = 0usize;

    for token in tokens {
        if token.text.is_empty() {
            continue;
        }

        if token.is_whitespace {
            if current.is_empty() {
                continue;
            }
            let token_width = display_width(&token.text);
            if current_width + token_width > available {
                out.push(finalize_wrapped_line(&mut current));
                current_width = 0;
            } else {
                current.push(StyledChunk::new(token.text, token.style));
                current_width += token_width;
            }
            continue;
        }

        let token_width = display_width(&token.text);
        if current.is_empty() && token_width <= available {
            current.push(StyledChunk::new(token.text, token.style));
            current_width = token_width;
            continue;
        }

        if !current.is_empty() && current_width + token_width <= available {
            current.push(StyledChunk::new(token.text, token.style));
            current_width += token_width;
            continue;
        }

        if !current.is_empty() {
            out.push(finalize_wrapped_line(&mut current));
            current_width = 0;
        }

        if token_width <= available {
            current.push(StyledChunk::new(token.text, token.style));
            current_width = token_width;
            continue;
        }

        let mut segment = String::new();
        let mut segment_width = 0usize;
        for grapheme in token.text.graphemes(true) {
            let grapheme_width = display_width(grapheme);
            if !segment.is_empty() && segment_width + grapheme_width > available {
                out.push(vec![StyledChunk::new(
                    std::mem::take(&mut segment),
                    token.style,
                )]);
                segment_width = 0;
            }
            segment.push_str(grapheme);
            segment_width += grapheme_width;
        }
        if !segment.is_empty() {
            current.push(StyledChunk::new(segment, token.style));
            current_width = segment_width;
        }
    }

    if current.is_empty() {
        if out.is_empty() {
            out.push(vec![StyledChunk::new(String::new(), Style::default())]);
        }
    } else {
        out.push(finalize_wrapped_line(&mut current));
    }

    out
}

fn tokenize_chunks(chunks: Vec<StyledChunk>) -> Vec<StyledToken> {
    let mut tokens = Vec::new();
    for chunk in chunks {
        for piece in chunk.text.split_word_bounds() {
            if piece.is_empty() {
                continue;
            }
            tokens.push(StyledToken {
                text: piece.to_string(),
                style: chunk.style,
                is_whitespace: piece.trim().is_empty(),
            });
        }
    }
    tokens
}

fn parse_inline_chunks(text: &str, base_style: Style, theme: &Theme) -> Vec<StyledChunk> {
    let mut chunks = Vec::new();
    let mut remaining = text;

    while !remaining.is_empty() {
        let bold_italic_pos = remaining.find("***");
        let bold_pos = remaining.find("**");
        let code_pos = remaining.find('`');
        let italic_pos = find_single_asterisk(remaining);
        let strike_pos = remaining.find("~~");
        let link_pos = remaining
            .find('[')
            .and_then(|idx| parse_markdown_link(&remaining[idx..]).map(|_| idx));

        match pick_inline_marker(
            bold_italic_pos,
            bold_pos,
            code_pos,
            italic_pos,
            strike_pos,
            link_pos,
        ) {
            None => {
                chunks.push(StyledChunk::new(remaining, base_style));
                break;
            }
            Some((idx, InlineMarker::BoldItalic)) => {
                if idx > 0 {
                    chunks.push(StyledChunk::new(&remaining[..idx], base_style));
                }
                let after = &remaining[idx + 3..];
                if let Some(end) = after.find("***") {
                    chunks.push(StyledChunk::new(
                        &after[..end],
                        base_style.add_modifier(Modifier::BOLD | Modifier::ITALIC),
                    ));
                    remaining = &after[end + 3..];
                } else {
                    chunks.push(StyledChunk::new(&remaining[idx..], base_style));
                    break;
                }
            }
            Some((idx, InlineMarker::Bold)) => {
                if idx > 0 {
                    chunks.push(StyledChunk::new(&remaining[..idx], base_style));
                }
                let after = &remaining[idx + 2..];
                if let Some(end) = after.find("**") {
                    chunks.push(StyledChunk::new(
                        &after[..end],
                        base_style.add_modifier(Modifier::BOLD),
                    ));
                    remaining = &after[end + 2..];
                } else {
                    chunks.push(StyledChunk::new(&remaining[idx..], base_style));
                    break;
                }
            }
            Some((idx, InlineMarker::Code)) => {
                if idx > 0 {
                    chunks.push(StyledChunk::new(&remaining[..idx], base_style));
                }
                let after = &remaining[idx + 1..];
                if let Some(end) = after.find('`') {
                    chunks.push(StyledChunk::new(
                        &after[..end],
                        base_style.fg(theme.warning).add_modifier(Modifier::BOLD),
                    ));
                    remaining = &after[end + 1..];
                } else {
                    chunks.push(StyledChunk::new(&remaining[idx..], base_style));
                    break;
                }
            }
            Some((idx, InlineMarker::Italic)) => {
                if idx > 0 {
                    chunks.push(StyledChunk::new(&remaining[..idx], base_style));
                }
                let after = &remaining[idx + 1..];
                if let Some(end) = find_single_asterisk(after) {
                    chunks.push(StyledChunk::new(
                        &after[..end],
                        base_style.add_modifier(Modifier::ITALIC),
                    ));
                    remaining = &after[end + 1..];
                } else {
                    chunks.push(StyledChunk::new(&remaining[idx..], base_style));
                    break;
                }
            }
            Some((idx, InlineMarker::Strike)) => {
                if idx > 0 {
                    chunks.push(StyledChunk::new(&remaining[..idx], base_style));
                }
                let after = &remaining[idx + 2..];
                if let Some(end) = after.find("~~") {
                    chunks.push(StyledChunk::new(
                        &after[..end],
                        base_style
                            .fg(theme.fg_dim)
                            .add_modifier(Modifier::CROSSED_OUT),
                    ));
                    remaining = &after[end + 2..];
                } else {
                    chunks.push(StyledChunk::new(&remaining[idx..], base_style));
                    break;
                }
            }
            Some((idx, InlineMarker::Link)) => {
                if idx > 0 {
                    chunks.push(StyledChunk::new(&remaining[..idx], base_style));
                }
                let after = &remaining[idx..];
                if let Some((consumed, label, url)) = parse_markdown_link(after) {
                    let show_url = !url.is_empty() && url != label;
                    chunks.push(StyledChunk::new(
                        label,
                        base_style
                            .fg(theme.primary)
                            .add_modifier(Modifier::UNDERLINED | Modifier::BOLD),
                    ));
                    if show_url {
                        chunks.push(StyledChunk::new(
                            format!(" ({url})"),
                            base_style.fg(theme.fg_dim),
                        ));
                    }
                    remaining = &after[consumed..];
                } else {
                    chunks.push(StyledChunk::new("[", base_style));
                    remaining = &after[1..];
                }
            }
        }
    }

    if chunks.is_empty() {
        vec![StyledChunk::new(String::new(), base_style)]
    } else {
        chunks
    }
}

enum InlineMarker {
    BoldItalic,
    Bold,
    Code,
    Italic,
    Strike,
    Link,
}

fn pick_inline_marker(
    bold_italic_pos: Option<usize>,
    bold_pos: Option<usize>,
    code_pos: Option<usize>,
    italic_pos: Option<usize>,
    strike_pos: Option<usize>,
    link_pos: Option<usize>,
) -> Option<(usize, InlineMarker)> {
    let mut candidates = Vec::new();
    if let Some(idx) = bold_italic_pos {
        candidates.push((idx, InlineMarker::BoldItalic));
    }
    if let Some(idx) = bold_pos {
        candidates.push((idx, InlineMarker::Bold));
    }
    if let Some(idx) = code_pos {
        candidates.push((idx, InlineMarker::Code));
    }
    if let Some(idx) = italic_pos {
        candidates.push((idx, InlineMarker::Italic));
    }
    if let Some(idx) = strike_pos {
        candidates.push((idx, InlineMarker::Strike));
    }
    if let Some(idx) = link_pos {
        candidates.push((idx, InlineMarker::Link));
    }
    candidates.into_iter().min_by_key(|(idx, _)| *idx)
}

fn parse_unordered_bullet(text: &str) -> Option<&str> {
    text.strip_prefix("- ").or_else(|| text.strip_prefix("* "))
}

fn parse_task_bullet(text: &str) -> Option<(bool, &str)> {
    for marker in ["- [ ] ", "* [ ] "] {
        if let Some(rest) = text.strip_prefix(marker) {
            return Some((false, rest));
        }
    }
    for marker in ["- [x] ", "- [X] ", "* [x] ", "* [X] "] {
        if let Some(rest) = text.strip_prefix(marker) {
            return Some((true, rest));
        }
    }
    None
}

fn parse_ordered_bullet(text: &str) -> Option<(String, &str)> {
    let mut chars = text.char_indices();
    let mut end = 0usize;
    while let Some((idx, ch)) = chars.next() {
        if ch.is_ascii_digit() {
            end = idx + ch.len_utf8();
            continue;
        }
        if ch == '.' && end > 0 {
            if let Some(rest) = text[end + 1..].strip_prefix(' ') {
                return Some((text[..=idx].to_string(), rest));
            }
        }
        break;
    }
    None
}

fn is_horizontal_rule(text: &str) -> bool {
    let trimmed = text.trim();
    trimmed.len() >= 3 && trimmed.chars().all(|ch| ch == '-' || ch == '_')
}

fn find_single_asterisk(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    for (idx, ch) in text.char_indices() {
        if ch != '*' {
            continue;
        }
        let prev_is_star = idx > 0 && bytes.get(idx - 1) == Some(&b'*');
        let next_is_star = bytes.get(idx + 1) == Some(&b'*');
        if !prev_is_star && !next_is_star {
            return Some(idx);
        }
    }
    None
}

fn parse_markdown_link(text: &str) -> Option<(usize, String, String)> {
    let after_open = text.strip_prefix('[')?;
    let close_label = after_open.find("](")?;
    let label = after_open.get(..close_label)?.to_string();
    let url_start = close_label + 2;
    let close_url = after_open.get(url_start..)?.find(')')?;
    let url = after_open
        .get(url_start..url_start + close_url)?
        .trim()
        .to_string();
    Some((url_start + close_url + 2, label, url))
}

fn looks_like_table_row(text: &str) -> bool {
    let trimmed = text.trim();
    !trimmed.is_empty() && trimmed.contains('|') && trimmed.matches('|').count() >= 2
}

fn is_table_separator(text: &str) -> bool {
    let trimmed = text.trim().trim_matches('|');
    if trimmed.is_empty() {
        return false;
    }

    trimmed.split('|').all(|cell| {
        let cell = cell.trim();
        !cell.is_empty()
            && cell.contains('-')
            && cell.chars().all(|ch| matches!(ch, '-' | ':' | ' '))
    })
}

fn parse_table_cells(line: &str) -> Vec<String> {
    let trimmed = line.trim();
    let without_edges = trimmed
        .strip_prefix('|')
        .unwrap_or(trimmed)
        .strip_suffix('|')
        .unwrap_or(trimmed);
    without_edges
        .split('|')
        .map(|cell| cell.trim().to_string())
        .collect()
}

fn push_table_block(
    lines: &mut Vec<Line<'static>>,
    prefix: &str,
    prefix_style: Style,
    width: usize,
    theme: &Theme,
    header: Vec<String>,
    rows: Vec<Vec<String>>,
) {
    if header.is_empty() {
        return;
    }

    let column_count = header.len();
    let available = width
        .saturating_sub(display_width(prefix))
        .max(column_count);
    let separator_budget = column_count.saturating_sub(1) * 3;
    let per_column = available.saturating_sub(separator_budget).max(column_count) / column_count;
    let target_width = per_column.max(4);

    let mut widths = vec![target_width; column_count];
    for (idx, value) in header.iter().enumerate() {
        widths[idx] = widths[idx].min(display_width(value).max(4));
    }
    for row in &rows {
        for (idx, value) in row.iter().enumerate().take(column_count) {
            widths[idx] = widths[idx].max(display_width(value).min(target_width).max(4));
        }
    }

    let border_style = Style::default().fg(theme.bg_alt);
    let header_style = Style::default()
        .fg(theme.secondary)
        .add_modifier(Modifier::BOLD);
    let cell_style = Style::default().fg(theme.fg);

    lines.push(prefixed_line(
        prefix,
        prefix_style,
        vec![Span::styled(
            make_table_border(&widths, '┌', '┬', '┐'),
            border_style,
        )],
    ));
    lines.push(prefixed_line(
        prefix,
        prefix_style,
        build_table_line(&header, &widths, header_style, border_style, theme, 0),
    ));
    lines.push(prefixed_line(
        prefix,
        prefix_style,
        vec![Span::styled(
            make_table_border(&widths, '├', '┼', '┤'),
            border_style,
        )],
    ));
    for row in rows {
        let row_height = table_row_height(&row, &widths, cell_style, theme);
        for visual_row in 0..row_height {
            lines.push(prefixed_line(
                prefix,
                prefix_style,
                build_table_line(&row, &widths, cell_style, border_style, theme, visual_row),
            ));
        }
    }
    lines.push(prefixed_line(
        prefix,
        prefix_style,
        vec![Span::styled(
            make_table_border(&widths, '└', '┴', '┘'),
            border_style,
        )],
    ));
}

fn table_row_height(row: &[String], widths: &[usize], cell_style: Style, theme: &Theme) -> usize {
    widths
        .iter()
        .enumerate()
        .map(|(idx, width)| {
            let value = row.get(idx).map(String::as_str).unwrap_or("");
            wrap_styled_chunks(parse_inline_chunks(value, cell_style, theme), *width)
                .len()
                .max(1)
        })
        .max()
        .unwrap_or(1)
}

fn build_table_line(
    row: &[String],
    widths: &[usize],
    cell_style: Style,
    border_style: Style,
    theme: &Theme,
    visual_row: usize,
) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    spans.push(Span::styled("│ ", border_style));
    for (idx, width) in widths.iter().enumerate() {
        let value = row.get(idx).map(String::as_str).unwrap_or("");
        let wrapped = wrap_styled_chunks(parse_inline_chunks(value, cell_style, theme), *width);
        let mut cell_chunks = wrapped
            .get(visual_row)
            .cloned()
            .unwrap_or_else(|| vec![StyledChunk::new(String::new(), cell_style)]);
        let used_width = cell_chunks
            .iter()
            .map(|chunk| display_width(&chunk.text))
            .sum::<usize>();
        let padding = width.saturating_sub(used_width);
        if padding > 0 {
            cell_chunks.push(StyledChunk::new(" ".repeat(padding), cell_style));
        }
        spans.extend(styled_chunks_to_spans(cell_chunks));
        if idx + 1 == widths.len() {
            spans.push(Span::styled(" │", border_style));
        } else {
            spans.push(Span::styled(" │ ", border_style));
        }
    }
    spans
}

fn make_table_border(widths: &[usize], left: char, join: char, right: char) -> String {
    let mut out = String::new();
    out.push(left);
    for (idx, width) in widths.iter().enumerate() {
        out.push_str(&"─".repeat(width + 2));
        if idx + 1 == widths.len() {
            out.push(right);
        } else {
            out.push(join);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::style::Color;

    fn theme() -> Theme {
        Theme::default()
    }

    fn plain_text(line: &Line<'_>) -> String {
        line.spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect::<String>()
    }

    #[test]
    fn task_list_renders_checkbox_markers() {
        let theme = theme();
        let lines = render_markdown_prefixed(
            "- [x] terminado\n- [ ] pendiente",
            80,
            "",
            Style::default(),
            Style::default().fg(Color::White),
            &theme,
        );

        assert_eq!(plain_text(&lines[0]), "✓ terminado");
        assert_eq!(plain_text(&lines[1]), "○ pendiente");
    }

    #[test]
    fn strikethrough_is_rendered_with_crossed_out_modifier() {
        let theme = theme();
        let lines = render_markdown_prefixed(
            "texto ~~tachado~~ final",
            80,
            "",
            Style::default(),
            Style::default().fg(Color::White),
            &theme,
        );

        let crossed_out_span = lines[0]
            .spans
            .iter()
            .find(|span| span.content.as_ref() == "tachado")
            .expect("missing crossed-out span");
        assert!(crossed_out_span
            .style
            .add_modifier
            .contains(Modifier::CROSSED_OUT));
    }

    #[test]
    fn bold_italic_is_rendered_with_both_modifiers() {
        let theme = theme();
        let lines = render_markdown_prefixed(
            "texto ***mixto*** final",
            80,
            "",
            Style::default(),
            Style::default().fg(Color::White),
            &theme,
        );

        let mixed_span = lines[0]
            .spans
            .iter()
            .find(|span| span.content.as_ref() == "mixto")
            .expect("missing bold+italic span");
        assert!(mixed_span.style.add_modifier.contains(Modifier::BOLD));
        assert!(mixed_span.style.add_modifier.contains(Modifier::ITALIC));
    }

    #[test]
    fn markdown_links_render_label_and_url() {
        let theme = theme();
        let lines = render_markdown_prefixed(
            "ver [README](https://example.com/readme)",
            120,
            "",
            Style::default(),
            Style::default().fg(Color::White),
            &theme,
        );

        assert_eq!(
            plain_text(&lines[0]),
            "ver README (https://example.com/readme)"
        );
    }

    #[test]
    fn markdown_tables_render_box_drawing_preview() {
        let theme = theme();
        let lines = render_markdown_prefixed(
            "| col | valor |\n| --- | --- |\n| a | 1 |",
            120,
            "",
            Style::default(),
            Style::default().fg(Color::White),
            &theme,
        );

        assert!(plain_text(&lines[0]).starts_with('┌'));
        assert!(plain_text(&lines[1]).contains("col"));
        assert!(plain_text(&lines[3]).contains("a"));
        assert!(plain_text(&lines[4]).starts_with('└'));
    }

    #[test]
    fn markdown_tables_wrap_and_render_inline_bold_in_cells() {
        let theme = theme();
        let lines = render_markdown_prefixed(
            "| col | valor |\n| --- | --- |\n| **Server** | texto muy largo para que se parta en varias líneas dentro de la celda |",
            44,
            "",
            Style::default(),
            Style::default().fg(Color::White),
            &theme,
        );

        let rendered = lines.iter().map(plain_text).collect::<Vec<_>>();
        assert!(
            rendered.len() > 5,
            "table should wrap across multiple visual lines"
        );
        assert!(rendered.iter().any(|line| line.contains("Server")));
        let bold_span = lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .find(|span| span.content.as_ref().contains("Server"))
            .expect("missing bold table cell");
        assert!(bold_span.style.add_modifier.contains(Modifier::BOLD));
    }

    #[test]
    fn a_caret_on_a_dropped_space_keeps_the_line_that_ends_there() {
        // The gap this exists for: the space at index 2 is trimmed away by the
        // wrap, so it is in no range and both callers used to fall back to the
        // last line — ↑/↓ teleported and the viewport scrolled off the caret.
        let chars: Vec<char> = "ab cd ef".chars().collect();
        assert_eq!(
            wrap_char_ranges(&chars, 3),
            vec![(0, 2), (3, 5), (6, 8)],
            "the wrap itself still drops the space"
        );

        let (ranges, line) = wrap_char_ranges_with_cursor(&chars, 3, 2);
        assert_eq!(line, 0, "the caret belongs to the line ending at its index");
        assert_eq!(ranges, vec![(0, 3), (3, 5), (6, 8)]);
        // The repaired line is contiguous with the next one and still ascending.
        assert!(ranges.windows(2).all(|pair| pair[0].1 <= pair[1].0));

        // A caret that is on a line is untouched.
        let (ranges, line) = wrap_char_ranges_with_cursor(&chars, 3, 4);
        assert_eq!((ranges, line), (vec![(0, 2), (3, 5), (6, 8)], 1));
        let (ranges, line) = wrap_char_ranges_with_cursor(&chars, 3, 0);
        assert_eq!((ranges, line), (vec![(0, 2), (3, 5), (6, 8)], 0));

        // A run of dropped spaces: the caret in the middle of it goes to the
        // same line, and the line grows just enough to draw the caret.
        let chars: Vec<char> = "ab   cd".chars().collect();
        let (ranges, line) = wrap_char_ranges_with_cursor(&chars, 3, 3);
        assert_eq!(line, 0);
        assert_eq!(ranges, vec![(0, 4), (5, 7)]);
        assert!(ranges[0].1 <= ranges[1].0, "{ranges:?}");
    }
}
