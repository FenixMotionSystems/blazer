use std::borrow::Cow;

use crate::tui::theme::Theme;
use crate::tui::App;
use blazer_common::{ToolExecution, ToolStatus, ToolType};
use ratatui::{
    style::{Modifier, Style},
    Frame,
};

/// The gutter the transcript draws before every line of a message. Longest
/// first: `▌ ⚙ ` also starts with `▌ `, and stripping the short one would leave
/// the ⚙ behind as if it were content.
const MARGIN_PREFIXES: &[&str] = &[
    "▌ ⚙ ",
    "▌ 🔍 ",
    "  │ ",
    "▌ ",
    "▌",
    "▶ ",
    "▼ ",
    "• ",
    "✓ ",
    "✗ ",
    "✕ ",
    "⏳ ",
    "🛑 ",
];

/// A gutter glyph with no exact prefix above, for a margin added later.
fn is_gutter_glyph(c: char) -> bool {
    matches!(
        c,
        '▌' | '│'
            | '┃'
            | '▶'
            | '▼'
            | '●'
            | '◐'
            | '▲'
            | '○'
            | '◆'
            | '⊙'
            | '⚙'
            | '⚡'
            | '✂'
            | '✏'
            | '✱'
            | '🔍'
            | '🔀'
            | '🔎'
            | '📄'
            | '📂'
            | '📋'
            | '🗂'
            | '🧰'
            | '🧪'
            | '⏳'
            | '🛑'
            | 'ℹ'
            | '⚠'
            | '🚀'
            | '🐍'
            | '🔧'
    )
}

/// A character that draws the frame around content: the gutter, the cell
/// separators of a table, the code fence. Never part of what the agent said, so
/// it never reaches the clipboard.
fn is_frame_char(c: char) -> bool {
    matches!(
        c,
        '▌' | '│'
            | '┃'
            | '║'
            | '┆'
            | '┊'
            | '╎'
            | '╏'
            | '▕'
            | '▏'
            | '─'
            | '━'
            | '═'
            | '╍'
            | '╴'
            | '╶'
            | '╸'
            | '╺'
            | '┌'
            | '┐'
            | '└'
            | '┘'
            | '├'
            | '┤'
            | '┬'
            | '┴'
            | '┼'
            | '╭'
            | '╮'
            | '╯'
            | '╰'
    )
}

/// Drop the gutter a line was drawn with, so the rest is the content.
///
/// Only the margin goes, never the indentation after it: a code line is drawn as
/// `▌ ` plus the line verbatim, and its leading spaces are the difference between
/// a command that runs and one that does not.
fn strip_margin(line: &str) -> Cow<'_, str> {
    for margin in MARGIN_PREFIXES {
        if let Some(rest) = line.strip_prefix(*margin) {
            return Cow::Borrowed(rest);
        }
    }
    // No known margin: strip a run of gutter glyphs plus the single space every
    // margin in the renderer puts after its last glyph.
    let run = line.chars().take_while(|c| is_gutter_glyph(*c)).count();
    if run == 0 {
        return Cow::Borrowed(line);
    }
    let mut rest: String = line.chars().skip(run).collect();
    if rest.starts_with(' ') {
        rest.remove(0);
    }
    Cow::Owned(rest)
}

/// True for a line that is nothing but frame: a horizontal rule, a table border,
/// a bare gutter, or the `── sh ─────` fence that opens a code block. The
/// clipboard gets the code, not the frame drawn around it.
fn is_drawing_only(line: &str) -> bool {
    if line.chars().all(|c| c == ' ' || is_frame_char(c)) {
        return true;
    }
    // A fence is frame around one short label. Anything longer is a sentence that
    // happens to contain a rule character, and stays.
    line.contains('─')
        && line
            .chars()
            .filter(|c| !is_frame_char(*c) && *c != ' ')
            .count()
            <= 16
}

/// Strip terminal decorative characters from selected text before clipboard copy.
/// Removes line-drawing chars, border prefixes, emoji icons, TUI metadata lines
/// (timestamps, Thinking... indicators, tool activity lines) so the clipboard
/// receives clean readable content instead of raw screen capture.
///
/// What the user selected on screen is the drawing of the message, not the
/// message: a gutter, a code fence, a table frame. A `curl` copied with those on
/// it no longer runs once pasted, which is why the frame goes and the content —
/// indentation included — is what is left.
pub(crate) fn clean_terminal_text(text: &str) -> String {
    // Patterns for lines that are purely TUI metadata and should be dropped.
    // We use simple string matching to avoid a regex dependency here.

    let is_metadata_line = |line: &str| -> bool {
        let t = line.trim();

        // "Blazer  HH:MM" or "Blazer  H:MM" — timestamp header
        if t.starts_with("Blazer") {
            let rest = t.trim_start_matches("Blazer").trim();
            // rest should look like "03:59" or "3:59"
            if rest.len() <= 5
                && rest.contains(':')
                && rest.chars().all(|c| c.is_ascii_digit() || c == ':')
            {
                return true;
            }
        }

        // "▶ Thinking..." or "▼ Thinking..."
        if t.starts_with('▶') || t.starts_with('▼') {
            let rest = t
                .trim_start_matches(|c: char| matches!(c, '▶' | '▼'))
                .trim();
            if rest.starts_with("Thinking") {
                return true;
            }
        }

        // "Actividad de herramientas:" section header
        if t == "Actividad de herramientas:" || t == "Tool activity:" {
            return true;
        }

        // Bullet tool-activity lines: "• toolname (ok)" / "• toolname (error)"
        if t.starts_with('•') {
            let rest = t.trim_start_matches('•').trim();
            if rest.ends_with("(ok)") || rest.ends_with("(error)") || rest.ends_with("(running)") {
                return true;
            }
        }

        // Tool call progress lines with ✓  [diff] or ✗ suffix:
        // "📝  edit_file test-playground/hello.rs  ✓  [diff]"
        // These start with an emoji followed by a known tool name pattern.
        let tool_names = [
            "edit_file",
            "notebook_edit",
            "read_file",
            "write_file",
            "bash",
            "grep",
            "glob",
            "list_dir",
            "search",
            "tool_search",
            "host_capabilities",
            "move_file",
            "copy_file",
            "web_fetch",
            "web_search",
            "youtube_search",
            "youtube_inspect",
            "youtube_frames",
            "storage_read",
            "storage_write",
            "contacts_read",
            "contacts_write",
            "github_read",
            "github_write",
            "figma_inspect",
            "figma_export",
            "mail_read",
            "mail_write",
        ];
        // Check if it starts with a non-ASCII char (likely emoji) followed by a tool name
        let first_char = t.chars().next();
        if let Some(fc) = first_char {
            if !fc.is_ascii() {
                let rest = t
                    .trim_start_matches(|c: char| !c.is_ascii() || c == ' ')
                    .trim();
                if tool_names.iter().any(|name| rest.starts_with(name)) {
                    return true;
                }
            }
        }

        false
    };

    let cleaned: Vec<String> = text
        .lines()
        .filter_map(|line| {
            let line = strip_margin(line.trim_end());
            // Checked on both spellings: some of these markers are drawn behind
            // the gutter ("◆ Blazer 22:54"), others in front of it.
            if is_metadata_line(&line) || is_metadata_line(line.as_ref()) {
                return None;
            }
            if line.is_empty() {
                return Some(String::new()); // preserve blank lines temporarily
            }
            if is_drawing_only(&line) {
                return None;
            }
            // The separators between table cells are frame, not data. The
            // indentation after the margin is content and stays untouched.
            let content: String = line
                .chars()
                .filter(|c| !is_frame_char(*c))
                .collect::<String>()
                .trim_end()
                .to_string();
            Some(content)
        })
        .collect();

    // Collapse 3+ consecutive blank lines into at most 2
    let mut result = Vec::with_capacity(cleaned.len());
    let mut consecutive_blanks: usize = 0;
    for line in cleaned {
        if line.is_empty() {
            consecutive_blanks += 1;
            if consecutive_blanks <= 2 {
                result.push(String::new());
            }
        } else {
            consecutive_blanks = 0;
            result.push(line);
        }
    }

    // Trim leading/trailing blank lines
    while result.first().is_some_and(|l: &String| l.is_empty()) {
        result.remove(0);
    }
    while result.last().is_some_and(|l: &String| l.is_empty()) {
        result.pop();
    }

    result.join("\n")
}

pub fn apply_selection_highlight(frame: &mut Frame, app: &mut App, theme: &Theme) {
    let (anchor, focus) = match (app.selection_anchor.clone(), app.selection_focus.clone()) {
        (Some(anchor), Some(focus)) => (anchor, focus),
        _ => {
            app.selection_text.clear();
            return;
        }
    };

    if anchor == focus {
        app.selection_text.clear();
        return;
    }

    // P10d — drop the selection when the user has switched sessions.
    // The endpoints still reference the old session_id; nothing in the
    // current transcript would correspond to them, so painting would
    // highlight the wrong text.
    let active = app.active_session_id.clone().unwrap_or_default();
    if anchor.session_id != active || focus.session_id != active {
        app.clear_selection();
        return;
    }

    let selectable = match app.selectable_chat_area {
        Some(area) if area.width > 0 && area.height > 0 => area,
        _ => {
            app.selection_text.clear();
            return;
        }
    };

    // P10a — translate content-space endpoints to screen-space rows
    // using the current scroll_offset. Lines that scrolled off the
    // viewport (or never came into it) are silently skipped: the
    // selection still "exists" in content-space, but no highlight is
    // painted for cells that aren't on screen. The copy pipeline
    // still uses the visible-buffer extraction today, so the
    // selection_text just won't include those rows; the user can
    // drag back into the viewport to refresh.
    // P12a — resolved offset: the raw value may be the usize::MAX
    // pinned-at-bottom sentinel (the render resolves it locally and
    // never writes it back), which would saturate every endpoint.
    let scroll_offset = app.resolved_scroll_offset();
    let anchor_screen_row = anchor
        .content_line
        .saturating_sub(scroll_offset)
        .saturating_add(selectable.y as usize) as u16;
    let focus_screen_row = focus
        .content_line
        .saturating_sub(scroll_offset)
        .saturating_add(selectable.y as usize) as u16;
    let max_row = selectable
        .y
        .saturating_add(selectable.height)
        .saturating_sub(1);
    let max_col = selectable
        .x
        .saturating_add(selectable.width)
        .saturating_sub(1);

    let anchor_col = (selectable.x + anchor.col).min(max_col);
    let focus_col = (selectable.x + focus.col).min(max_col);
    let anchor = (anchor_col, anchor_screen_row.clamp(selectable.y, max_row));
    let focus = (focus_col, focus_screen_row.clamp(selectable.y, max_row));

    let (start, end) = if (anchor.1, anchor.0) <= (focus.1, focus.0) {
        (anchor, focus)
    } else {
        (focus, anchor)
    };

    // Both endpoints are off-screen above (start.1 < selectable.y):
    // nothing visible to highlight, but the selection is still alive.
    if end.1 < selectable.y || start.1 > max_row {
        app.selection_text.clear();
        return;
    }

    let mut text = String::new();
    let buffer = frame.buffer_mut();
    // Clip the visible row range to the viewport.
    let vis_start = start.1.max(selectable.y);
    let vis_end = end.1.min(max_row);
    for row in vis_start..=vis_end {
        let col_from = if row == start.1 {
            start.0
        } else {
            selectable.x
        };
        let col_to = if row == end.1 { end.0 } else { max_col };

        for col in col_from..=col_to {
            let cell = &mut buffer[(col, row)];
            let sym = cell.symbol().to_string();
            text.push_str(if sym.is_empty() || sym == "\0" {
                " "
            } else {
                &sym
            });
            cell.set_style(
                Style::default()
                    .fg(theme.bg)
                    .bg(theme.selection)
                    .add_modifier(Modifier::BOLD),
            );
        }

        if row < end.1 {
            while text.ends_with(' ') {
                text.pop();
            }
            text.push('\n');
        }
    }

    while text.chars().last().is_some_and(char::is_whitespace) {
        text.pop();
    }
    app.selection_text = clean_terminal_text(&text);
}

/// The skill a `skill_read` call just loaded, when that call should read as a
/// NOTE rather than as an ordinary tool row.
///
/// A skill load reached the transcript as `📖 skill_read` with an empty
/// summary — `format_tool_args_summary` knows nothing about a `name`
/// argument — so the reader saw the agent acquire instructions without seeing
/// whose. That was the complaint: "no sé de qué skill viene".
///
/// Nothing new crosses the wire; the name is already in the call's arguments.
/// `None` means "render the normal tool row", and it is deliberately returned
/// for three states:
///
///   * `Error` / `Rejected` — "Skill cargada" beside a cross is a lie, and a
///     load that did not happen is exactly what the generic row shows well.
///   * `AwaitingApproval` — `skill_read` is not universally auto-approved (Ask
///     and AcceptEdits both gate it, see
///     `agent/mod.rs::allows_tool_without_host_approval_pure`), and the
///     approval affordances hang off the tool row.
pub fn skill_load_name(tool: &ToolExecution) -> Option<&str> {
    // Match through `ToolType` rather than on the literal string: it already
    // accepts both the wire name and the variant spelling a provider may echo.
    if ToolType::from_name(&tool.tool_name) != Some(ToolType::SkillRead) {
        return None;
    }
    if matches!(
        tool.status,
        ToolStatus::Error { .. } | ToolStatus::Rejected | ToolStatus::AwaitingApproval
    ) {
        return None;
    }
    tool.args
        .get("name")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|name| !name.is_empty())
}

/// Whether a tool call is the agent asking the person something.
pub fn is_question_tool(tool_name: &str) -> bool {
    ToolType::from_name(tool_name) == Some(ToolType::AskUser)
}

/// One answered `ask_user` question, read back from the call itself: what was
/// asked, the choices offered, and what the person answered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AnsweredQuestion {
    pub question: String,
    pub options: Vec<String>,
    pub answer: String,
    /// Which of `options` the answer picked (zero-based). Several for a
    /// question that takes several answers; empty for a typed one.
    pub picked: Vec<usize>,
}

/// An answered `ask_user` as transcript rows: one entry per question of the
/// call — one to four (decision 10.3) — so a reopened session shows the whole
/// form, with the answers, exactly as the turn asked it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuestionCard {
    pub questions: Vec<AnsweredQuestion>,
}

/// How a tool call is drawn in the transcript.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ToolRow {
    /// The ordinary tool row.
    Normal,
    /// Nothing: a question that is still open. The prompt box already shows it.
    Hidden,
    /// An answered question, drawn as the question and its answer.
    Question(QuestionCard),
}

/// Decide how `tool` is drawn.
///
/// The card is drawn from the call, not from a message made on the side: the
/// call is what a session file keeps, so a live turn and a reopened session
/// are one picture. A question that did not end in an answer (failed, cancelled,
/// no interactive host, an output in a shape this build does not know) keeps
/// the ordinary row, because that row is where a failure is seen.
pub fn tool_row(tool: &ToolExecution) -> ToolRow {
    if !is_question_tool(&tool.tool_name) {
        return ToolRow::Normal;
    }
    let Some(result) = &tool.result else {
        return match tool.status {
            ToolStatus::Pending | ToolStatus::Running { .. } | ToolStatus::AwaitingApproval => {
                ToolRow::Hidden
            }
            _ => ToolRow::Normal,
        };
    };
    if !result.success || matches!(tool.status, ToolStatus::Error { .. } | ToolStatus::Rejected) {
        return ToolRow::Normal;
    }
    let Ok(request) = blazer_core::tools::parse_ask_user_request(&tool.args) else {
        return ToolRow::Normal;
    };
    if !request.questions.is_empty() {
        // The multi-question form records every question and its answer in
        // one block; the card is read from that block, and the options it
        // marks come from the call.
        let Some(records) = blazer_core::tools::parse_ask_user_answers(&result.output) else {
            return ToolRow::Normal;
        };
        let questions = request
            .questions
            .iter()
            .zip(records)
            .map(|(question, record)| AnsweredQuestion {
                question: record.question,
                options: question.labels(),
                answer: record.answer,
                picked: record.selected,
            })
            .collect::<Vec<_>>();
        return if questions.is_empty() {
            ToolRow::Normal
        } else {
            ToolRow::Question(QuestionCard { questions })
        };
    }
    match blazer_core::tools::parse_ask_user_answer(&request.question, &result.output) {
        Some((answer, selected)) => ToolRow::Question(QuestionCard {
            questions: vec![AnsweredQuestion {
                question: request.question,
                options: request.options,
                answer,
                picked: selected.into_iter().collect(),
            }],
        }),
        None => ToolRow::Normal,
    }
}

/// A message with nothing to draw: no text, no visible reasoning, and only
/// calls that are drawn as nothing (an open question that its turn left
/// behind, say). Without this it would still take a "Blazer" header and a
/// separator.
pub fn message_draws_nothing(msg: &blazer_common::ChatMessage, show_thinking: bool) -> bool {
    // Every role: a row with no text, no thinking, no tool card and no picture
    // has nothing to draw, and drawing only its «System»/«You» header promises
    // something that is not there. Seen as a «System» row with nothing under it
    // right after «Generación cancelada por el usuario» (03-12). The guards on
    // the way in cover the ones written from now on; this one covers a
    // transcript that already carries one.
    msg.content.trim().is_empty()
        && !(show_thinking
            && msg
                .thinking
                .as_deref()
                .is_some_and(|t| !t.trim().is_empty()))
        && msg.attachments.is_empty()
        && (msg.tools.is_empty()
            || msg.tools.iter().all(|t| tool_row(t) == ToolRow::Hidden))
}

/// What a tool call will do, in one line, for the tool's row in the chat and
/// for the approval prompts: the sentence the model wrote for the person (its
/// `description` argument) first, then the specifics in the dim half. A call
/// that came without one gets a phrase made from its arguments for the tools
/// where the bare name says nothing (a paid generation above all).
pub fn tool_card_summary(tool_name: &str, args: &serde_json::Value) -> String {
    let (lead, rest) = tool_card_parts(tool_name, args);
    match (lead, rest.is_empty()) {
        (Some(lead), true) => lead,
        (Some(lead), false) if args.get("command").is_some() => format!("{lead} — {rest}"),
        (Some(lead), false) => format!("{lead} · {rest}"),
        (None, _) => rest,
    }
}

/// The same line in two halves, so the chat row can paint them apart: the
/// sentence for the person (bright, it is what they read) and the specifics
/// (dim: the command, the path, the query).
pub fn tool_card_parts(tool_name: &str, args: &serde_json::Value) -> (Option<String>, String) {
    let described = args
        .get("description")
        .and_then(|v| v.as_str())
        .map(|d| d.lines().next().unwrap_or("").trim())
        .filter(|d| !d.is_empty());
    if let Some(cmd) = args.get("command").and_then(|v| v.as_str()) {
        return (described.map(str::to_string), cmd.to_string());
    }
    let specifics = format_tool_args_summary(args);
    let generated =
        generation_phrase(tool_name, args).or_else(|| model_search_phrase(tool_name, args));
    match (described, generated) {
        (Some(d), Some(g)) => (Some(d.to_string()), g),
        (Some(d), None) if specifics.is_empty() || specifics == d => {
            (Some(d.to_string()), String::new())
        }
        (Some(d), None) => (Some(d.to_string()), specifics),
        (None, Some(g)) => (None, g),
        (None, None) => (None, specifics),
    }
}

/// "muse → assets/hero.png · «a phoenix logo…»": what a generation call names.
fn generation_phrase(tool_name: &str, args: &serde_json::Value) -> Option<String> {
    if !matches!(tool_name, "generate_image" | "generate_video") {
        return None;
    }
    let model = args.get("model").and_then(|v| v.as_str()).unwrap_or("bolt");
    let path = args
        .get("output_path")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let prompt: String = args
        .get("prompt")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .chars()
        .take(60)
        .collect();
    let mut out = format!("{model}");
    if !path.is_empty() {
        out.push_str(&format!(" → {path}"));
    }
    if !prompt.is_empty() {
        out.push_str(&format!(" · «{prompt}»"));
    }
    Some(out)
}

/// "video · i2v · «lipsync»": what a catalog search names — the kind, the
/// operation when it narrows the search, and the words asked for.
fn model_search_phrase(tool_name: &str, args: &serde_json::Value) -> Option<String> {
    if tool_name != "find_generation_models" {
        return None;
    }
    let kind = args.get("kind").and_then(|v| v.as_str()).unwrap_or("");
    let operation = args
        .get("operation")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let query = args.get("query").and_then(|v| v.as_str()).unwrap_or("");
    let mut out = kind.to_string();
    if !operation.is_empty() {
        out.push_str(&format!(" · {operation}"));
    }
    if !query.is_empty() {
        out.push_str(&format!(" · «{query}»"));
    }
    (!out.is_empty()).then_some(out)
}

/// A message to another agent says what it says on its own row, cut short;
/// the card opens to the whole text.
fn with_message_snippet(row: String, args: &serde_json::Value) -> String {
    match args.get("message").and_then(|v| v.as_str()) {
        Some(message) if !message.trim().is_empty() => format!(
            "{row} · «{}»",
            crate::tui::swarm_message_card::message_snippet(message, 70)
        ),
        _ => row,
    }
}

/// What a message to another session says, for the card that asks whether it
/// may be sent: its first lines, and how many lines stay out. Whoever answers
/// has to read it, so it is never only a snippet, but a long one must leave
/// room for the answers.
pub fn message_preview(text: &str) -> (Vec<String>, usize) {
    const LINES: usize = 8;
    const CHARS: usize = 600;
    let all: Vec<&str> = text
        .lines()
        .map(str::trim_end)
        .filter(|line| !line.trim().is_empty())
        .collect();
    let mut room = CHARS;
    let mut shown = Vec::new();
    for line in all.iter().take(LINES) {
        let long = line.chars().count();
        if long > room {
            let mut cut: String = line.chars().take(room).collect();
            cut.push('…');
            shown.push(cut);
            break;
        }
        room -= long;
        shown.push(line.to_string());
    }
    let left = all.len() - shown.len();
    (shown, left)
}

pub fn format_tool_args_summary(args: &serde_json::Value) -> String {
    // `send_message`: who reads it, and how it starts.
    if let (Some(to), Some(text)) = (
        args.get("to").and_then(|v| v.as_str()),
        args.get("text").and_then(|v| v.as_str()),
    ) {
        let start = crate::tui::swarm_message_card::message_snippet(text, 70);
        return if start.is_empty() {
            format!("→ {to}")
        } else {
            format!("→ {to} · «{start}»")
        };
    }
    // Code mode: the row says how much code it is and where it starts, never
    // the whole script — the person reads the calls it makes, one row each,
    // and the code itself is not what they are being asked about.
    if let Some(code) = args.get("code").and_then(|v| v.as_str()) {
        let lines = code.lines().count().max(1);
        let first = code
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .unwrap_or("")
            .chars()
            .take(56)
            .collect::<String>();
        return if first.is_empty() {
            format!("{lines} lines of JavaScript")
        } else {
            format!("{lines} lines of JavaScript · {first}…")
        };
    }
    if let Some(cmd) = args.get("command").and_then(|v| v.as_str()) {
        match args.get("description").and_then(|v| v.as_str()) {
            Some(description) if !description.is_empty() => {
                format!("{} — {}", description, cmd)
            }
            _ => cmd.to_string(),
        }
    } else if let Some(query) = args.get("query").and_then(|v| v.as_str()) {
        let path = args.get("path").and_then(|v| v.as_str()).unwrap_or("");
        if path.is_empty() {
            query.to_string()
        } else {
            format!("\"{}\" in {}", query, path)
        }
    } else if let Some(cell) = args
        .get("cell_id")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|cell| !cell.is_empty())
    {
        // A notebook cell: the row and the card say which one, not just the
        // file (lote 228). `cell_id` is this tool's own argument name.
        match args.get("path").and_then(|v| v.as_str()) {
            Some(path) if !path.is_empty() => format!("{path} · cell {cell}"),
            _ => format!("cell {cell}"),
        }
    } else if let Some(path) = args.get("path").and_then(|v| v.as_str()) {
        path.to_string()
    } else if let Some(url) = args.get("url").and_then(|v| v.as_str()) {
        url.to_string()
    } else if let (Some(sender_id), Some(target_session_id)) = (
        args.get("sender_id").and_then(|v| v.as_str()),
        args.get("target_session_id").and_then(|v| v.as_str()),
    ) {
        let sender: String = sender_id.chars().take(8).collect();
        let target: String = target_session_id.chars().take(8).collect();
        // The `description` is the card's lead sentence (`tool_card_parts`),
        // so repeating it here printed it twice on the same row.
        let sender = args
            .get("sender_name")
            .and_then(|v| v.as_str())
            .filter(|n| !n.is_empty())
            .map(blazer_core::subagent_name::display_name)
            .unwrap_or(sender);
        with_message_snippet(format!("{} → {}", sender, target), args)
    } else if let Some(session_id) = args.get("session_id").and_then(|v| v.as_str()) {
        let short_id: String = session_id.chars().take(8).collect();
        // Who answered, when the panel had a name for it.
        let named = match args
            .get("agent_name")
            .and_then(|v| v.as_str())
            .filter(|n| !n.is_empty())
        {
            Some(name) => format!(
                "{} · {}",
                blazer_core::subagent_name::display_name(name),
                short_id
            ),
            None => short_id,
        };
        with_message_snippet(named, args)
    } else if let Some(members) = args.get("members").and_then(|v| v.as_array()) {
        // swarm_spawn batch: surface the team size plus the first objective.
        let first = members
            .first()
            .and_then(|m| m.get("objective"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if members.len() > 1 {
            format!("{} agents · {}…", members.len(), first)
        } else {
            first.to_string()
        }
    } else if let Some(task) = args
        .get("task")
        .or_else(|| args.get("objective"))
        .and_then(|v| v.as_str())
    {
        // sub_agent (`task`/`type`) and swarm_spawn (`objective`/`agent_type`):
        // surface what the parent asked, prefixed with the agent kind when present.
        let kind = args
            .get("type")
            .or_else(|| args.get("agent_type"))
            .and_then(|v| v.as_str());
        match kind {
            Some(k) => format!("{} · {}", k, task),
            None => task.to_string(),
        }
    } else if let Some(title) = args.get("title").and_then(|v| v.as_str()) {
        // plan_write and other title-bearing tools: the title is the summary.
        title.to_string()
    } else {
        String::new()
    }
}

#[cfg(test)]
mod copy_cleaning_tests {
    use super::clean_terminal_text;

    /// The rows the transcript really puts on screen, decoration included: the
    /// `▌ ` gutter on every line, the `── sh ────` fence around a code block and
    /// the box drawing of a table. Copying these verbatim put a `curl` command
    /// in the clipboard that failed the moment it was pasted.
    const CODE_BLOCK: &str = "\
▌ Hola, así se ve:

▌ ── sh ─────────────────────
▌ curl -sS https://api.example.com/v1/x \\
▌   -H 'Accept: application/json' \\
▌   | jq '.items | length'
▌ ──────────────────────────────";

    const TABLE: &str = "\
▌ ┌────────┬─────────┐
▌ │ col    │ valor   │
▌ ├────────┼─────────┤
▌ │ a      │ 1       │
▌ └────────┴─────────┘";

    #[test]
    fn a_copied_code_block_keeps_its_indentation_and_loses_its_frame() {
        let copied = clean_terminal_text(CODE_BLOCK);
        assert!(!copied.contains('▌'), "the gutter is drawing: {copied:?}");
        assert!(!copied.contains('─'), "the fence is drawing: {copied:?}");
        // The continuation lines keep the two spaces that make the command work
        // when pasted — the part a `trim()` used to eat.
        assert!(
            copied.contains("  -H 'Accept: application/json' \\"),
            "indentation lost: {copied:?}"
        );
        assert!(
            copied.contains("  | jq '.items | length'"),
            "indentation lost: {copied:?}"
        );
        // …and the command itself is intact, backslashes included.
        assert!(
            copied.contains("curl -sS https://api.example.com/v1/x \\"),
            "{copied:?}"
        );
    }

    #[test]
    fn a_copied_table_arrives_without_its_borders() {
        let copied = clean_terminal_text(TABLE);
        let frames = ['▌', '│', '┌', '┐', '└', '┘', '├', '┤', '┬', '┴', '┼', '─'];
        for frame in frames {
            assert!(
                !copied.contains(frame),
                "{frame:?} is part of the table frame, not of the data: {copied:?}"
            );
        }
        for cell in ["col", "valor", "a", "1"] {
            assert!(copied.contains(cell), "{cell} missing: {copied:?}");
        }
    }

    #[test]
    fn ordinary_prose_is_copied_verbatim_without_the_gutter() {
        let copied = clean_terminal_text("▌ Hola, esto es una respuesta normal.\n▌ Segunda línea");
        assert_eq!(
            copied, "Hola, esto es una respuesta normal.\nSegunda línea",
            "a plain sentence must survive the copy untouched"
        );
    }

    #[test]
    fn a_bare_gutter_and_a_rule_are_not_content() {
        let copied = clean_terminal_text("▌ \n▌ ──────────────────────────\n▌ texto");
        assert_eq!(copied, "texto");
    }

    #[test]
    fn a_selection_that_starts_mid_line_keeps_what_it_covers() {
        // The first row of a selection has no gutter: the drag started past it.
        let copied = clean_terminal_text("kubectl get pods \\");
        assert_eq!(copied, "kubectl get pods \\");
    }

    #[test]
    fn the_tool_activity_header_is_still_recognised_as_metadata() {
        // The header text in the locale no longer carries a trailing "\n-" for
        // the copy cleaner to trip over: the marker is added by the code now,
        // and the header line itself must still be dropped from a copy.
        let copied = clean_terminal_text(
            "▌ Actividad de herramientas:\n▌ • edit_file (ok)\n▌ • read_file (ok)\n▌ texto final",
        );
        assert_eq!(copied, "texto final");
    }
}

#[cfg(test)]
mod tool_args_summary_tests {
    use super::*;

    // Bug: workspace_exec/bash calls that carry a human-readable `description`
    // alongside `command` never surfaced it — the summary line showed only the
    // raw command, so e.g. "git clone https://... some/very/long/path" hid
    // any explanation of *why*, while the description sat unused in the args.
    #[test]
    fn command_with_description_shows_description_and_command() {
        let args = serde_json::json!({
            "command": "git clone https://example.com/repo.git",
            "description": "Clonando el repo para investigarlo"
        });
        assert_eq!(
            format_tool_args_summary(&args),
            "Clonando el repo para investigarlo — git clone https://example.com/repo.git"
        );
    }

    #[test]
    fn command_without_description_still_shows_bare_command() {
        let args = serde_json::json!({ "command": "ls -la" });
        assert_eq!(format_tool_args_summary(&args), "ls -la");
    }

    /// Lote 228 — the row and the approval card of a notebook cell name the
    /// notebook AND the cell: the file alone does not say what is about to
    /// change in it.
    #[test]
    fn a_notebook_cell_names_the_file_and_the_cell() {
        let args = serde_json::json!({
            "path": "ensayo.ipynb",
            "cell_id": "entrena",
            "new_source": "train(model, epochs=5)",
        });
        assert_eq!(
            format_tool_args_summary(&args),
            "ensayo.ipynb · cell entrena"
        );
    }

    /// Lote 246 — the catalog search row names the kind, the operation and
    /// the words asked for, like the generation row names its model.
    #[test]
    fn a_catalog_search_row_names_the_kind_the_operation_and_the_query() {
        let args = serde_json::json!({
            "kind": "video",
            "operation": "i2v",
            "query": "lipsync",
        });
        let (lead, rest) = tool_card_parts("find_generation_models", &args);
        assert_eq!(lead, None);
        assert_eq!(rest, "video · i2v · «lipsync»");

        let args = serde_json::json!({ "kind": "image", "query": "upscaler" });
        let (_, rest) = tool_card_parts("find_generation_models", &args);
        assert_eq!(rest, "image · «upscaler»");

        // Another tool's args are not touched.
        let args = serde_json::json!({ "kind": "image", "query": "upscaler" });
        let (_, rest) = tool_card_parts("web_search", &args);
        assert_eq!(rest, "upscaler");
    }
}

#[cfg(test)]
mod skill_load_note_tests {
    use super::*;

    fn call(name: &str, args: serde_json::Value, status: ToolStatus) -> ToolExecution {
        ToolExecution {
            id: "t1".to_string(),
            tool_name: name.to_string(),
            args,
            status,
            result: None,
        }
    }

    fn done() -> ToolStatus {
        ToolStatus::Success { duration_ms: 3 }
    }

    #[test]
    fn names_the_skill_a_finished_load_read() {
        let tool = call(
            "skill_read",
            serde_json::json!({ "name": "diagram-design" }),
            done(),
        );
        assert_eq!(skill_load_name(&tool), Some("diagram-design"));
    }

    #[test]
    fn names_it_while_the_load_is_still_running() {
        let tool = call(
            "skill_read",
            serde_json::json!({ "name": "diagram-design" }),
            ToolStatus::Running {
                percent: 0,
                elapsed_ms: 12,
            },
        );
        assert_eq!(skill_load_name(&tool), Some("diagram-design"));
    }

    #[test]
    fn accepts_the_variant_spelling_a_provider_may_echo() {
        let tool = call(
            "SkillRead",
            serde_json::json!({ "name": "writing-plans" }),
            done(),
        );
        assert_eq!(skill_load_name(&tool), Some("writing-plans"));
    }

    // A note carries no status glyph and no approval affordances, so every
    // state that still needs one keeps the ordinary tool row.
    #[test]
    fn a_load_that_did_not_happen_is_not_a_note() {
        for status in [
            ToolStatus::Error {
                message: "skill 'nope' not found".to_string(),
            },
            ToolStatus::Rejected,
            ToolStatus::AwaitingApproval,
        ] {
            let tool = call("skill_read", serde_json::json!({ "name": "nope" }), status);
            assert_eq!(skill_load_name(&tool), None);
        }
    }

    #[test]
    fn other_skill_tools_are_not_skill_loads() {
        for name in ["read_file", "skill_index", "skill_write", "skill_refine"] {
            let tool = call(name, serde_json::json!({ "name": "x" }), done());
            assert_eq!(skill_load_name(&tool), None, "{name} must not be a note");
        }
    }

    #[test]
    fn a_call_with_no_usable_name_yields_no_note() {
        assert_eq!(
            skill_load_name(&call("skill_read", serde_json::json!({}), done())),
            None
        );
        assert_eq!(
            skill_load_name(&call(
                "skill_read",
                serde_json::json!({ "name": "   " }),
                done()
            )),
            None
        );
        assert_eq!(
            skill_load_name(&call(
                "skill_read",
                serde_json::json!({ "name": 42 }),
                done()
            )),
            None
        );
    }

    #[test]
    fn the_scope_argument_does_not_change_the_name_shown() {
        let tool = call(
            "skill_read",
            serde_json::json!({ "name": "blazer-swarm", "scope": "global" }),
            done(),
        );
        assert_eq!(skill_load_name(&tool), Some("blazer-swarm"));
    }
}

#[cfg(test)]
mod tool_card_summary_tests {
    use super::tool_card_summary;
    use serde_json::json;

    #[test]
    fn the_models_own_sentence_comes_first() {
        let line = tool_card_summary(
            "grep",
            &json!({"query": "TODO", "path": "src", "description": "Find leftover TODOs"}),
        );
        assert!(line.starts_with("Find leftover TODOs"), "{line}");
        assert!(line.contains("TODO"), "the specifics follow: {line}");
    }

    #[test]
    fn bash_keeps_its_description_dash_command_shape() {
        let line = tool_card_summary(
            "bash",
            &json!({"command": "ls -la", "description": "List files"}),
        );
        assert_eq!(line, "List files — ls -la");
    }

    #[test]
    fn a_generation_with_no_sentence_still_says_what_it_will_do() {
        let line = tool_card_summary(
            "generate_image",
            &json!({"prompt": "a phoenix logo", "output_path": "assets/hero.png", "model": "muse"}),
        );
        assert!(
            line.contains("muse")
                && line.contains("assets/hero.png")
                && line.contains("a phoenix logo"),
            "{line}"
        );
    }

    #[test]
    fn a_generation_with_a_sentence_shows_it_and_where_the_file_goes() {
        let line = tool_card_summary(
            "generate_image",
            &json!({"prompt": "p", "output_path": "o.png", "model": "ember", "description": "Logo for Fénix Deck"}),
        );
        assert!(
            line.starts_with("Logo for Fénix Deck · ember → o.png"),
            "{line}"
        );
    }

    /// 16-12-2026: the row of `send_message` was its name alone, so nobody
    /// could tell which session it wrote to.
    #[test]
    fn a_message_to_another_session_says_to_whom_and_how_it_starts() {
        assert_eq!(
            tool_card_summary(
                "send_message",
                &json!({"to": "casa/fix-build", "text": "traigo un parche\ny otra cosa"}),
            ),
            "→ casa/fix-build · «traigo un parche…»"
        );
    }

    #[test]
    fn a_call_with_nothing_to_say_stays_empty_rather_than_inventing_words() {
        assert_eq!(tool_card_summary("todo_read", &json!({})), "");
    }

    #[test]
    fn the_sentence_and_the_specifics_come_apart_for_painting() {
        assert_eq!(
            super::tool_card_parts(
                "bash",
                &json!({"command": "ls -la", "description": "List files"})
            ),
            (Some("List files".to_string()), "ls -la".to_string())
        );
        assert_eq!(
            super::tool_card_parts("bash", &json!({"command": "ls"})),
            (None, "ls".to_string())
        );
    }
}

#[cfg(test)]
mod session_row_summary_tests {
    use super::*;

    const ID: &str = "1a2b3c4d-0000-4000-8000-000000000000";

    // The row read "Async sub-agent result · 1a2b3c4d · Async sub-agent result":
    // `tool_card_parts` led with the description and the id summary appended it
    // again.
    #[test]
    fn a_sub_agent_result_row_says_its_description_once() {
        let args = serde_json::json!({
            "session_id": ID,
            "description": "Resultado de un sub-agente asíncrono",
            "status": "success",
        });
        assert_eq!(
            tool_card_summary("sub_agent_result", &args),
            "Resultado de un sub-agente asíncrono · 1a2b3c4d"
        );
    }

    #[test]
    fn a_sub_agent_result_row_names_the_agent_when_it_has_a_name() {
        let args = serde_json::json!({
            "session_id": ID,
            "description": "Resultado de un sub-agente asíncrono",
            "agent_name": "Fenix",
        });
        assert_eq!(
            tool_card_summary("sub_agent_result", &args),
            "Resultado de un sub-agente asíncrono · Fenix · 1a2b3c4d"
        );
    }

    #[test]
    fn a_swarm_message_row_says_its_description_once() {
        let args = serde_json::json!({
            "sender_id": "aaaaaaaa-1",
            "target_session_id": "bbbbbbbb-2",
            "description": "Pasa el informe",
        });
        let summary = tool_card_summary("swarm_message", &args);
        assert_eq!(summary.matches("Pasa el informe").count(), 1, "{summary}");
    }

    /// Decision 10.3: a call asked three questions and the session kept the
    /// call. Reopening it now shows every question with its answer, not the
    /// plain tool row a build from before the form would have drawn.
    #[test]
    fn a_finished_call_with_three_questions_reads_back_with_every_answer() {
        let args = serde_json::json!({
            "questions": [
                { "header": "Diseño", "question": "¿Qué maqueta?",
                  "options": [{ "label": "Una" }, { "label": "Dos" }] },
                { "header": "Rama", "question": "¿Dónde?",
                  "options": [{ "label": "main" }, { "label": "rama" }] },
                { "header": "Extras", "question": "¿Qué más?", "multiple": true,
                  "options": [{ "label": "pruebas" }, { "label": "docs" }] }
            ]
        });
        let request = blazer_core::tools::parse_ask_user_request(&args).expect("the call parses");
        let record = blazer_core::tools::render_ask_user_answers(
            &request,
            &[
                blazer_common::ask::AskAnswer {
                    question: 0,
                    selected: vec![1],
                    text: "Dos".into(),
                },
                blazer_common::ask::AskAnswer {
                    question: 1,
                    selected: vec![],
                    text: "la de siempre".into(),
                },
                blazer_common::ask::AskAnswer {
                    question: 2,
                    selected: vec![0, 1],
                    text: "pruebas, docs".into(),
                },
            ],
        );
        let tool = ToolExecution {
            id: "t1".into(),
            tool_name: "ask_user".into(),
            args,
            status: ToolStatus::Success { duration_ms: 3 },
            result: Some(blazer_common::protocol::ToolExecutionResult {
                success: true,
                output: record,
                error: None,
                metadata: Default::default(),
            }),
        };

        match tool_row(&tool) {
            ToolRow::Question(card) => {
                assert_eq!(card.questions.len(), 3);
                assert_eq!(card.questions[0].question, "¿Qué maqueta?");
                assert_eq!(card.questions[0].picked, vec![1]);
                assert_eq!(card.questions[1].answer, "la de siempre");
                assert!(card.questions[1].picked.is_empty());
                assert_eq!(card.questions[2].picked, vec![0, 1]);
            }
            other => panic!("the whole form must be drawn, got {other:?}"),
        }
    }
}
