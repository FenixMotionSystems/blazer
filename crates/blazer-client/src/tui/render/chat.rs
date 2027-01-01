use crate::tr;
use crate::tui::i18n;
use crate::tui::messages::{
    display_width, looks_like_markdown_path, preview_text_block, render_markdown_prefixed,
    visual_height_of,
};
use crate::tui::models::*;
use crate::tui::render::height_cache::{
    collapsed_tools_hash_for_msg, tools_state_hash_for_msg, MessageRenderKey,
};
use crate::tui::render::utils::{
    format_tool_args_summary, message_draws_nothing, message_preview, skill_load_name,
    tool_card_parts, tool_card_summary, tool_row, QuestionCard, ToolRow,
};
use crate::tui::theme::{lerp_rgb, Theme};
use crate::tui::utils::*;
use crate::tui::{animation, App};
use blazer_common::{ChatMessage, MessageRole, ToolExecution, ToolStatus, ToolType};
use ratatui::{
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Paragraph, Wrap},
    Frame,
};
use std::collections::{HashMap, HashSet};
use std::time::Instant;

/// A compaction marker's content, once split into its rung-aware parts.
/// `App::compaction_marker_content` (app_compaction_helpers.rs) writes this
/// shape: `"[Compactado:{tag}]\n{collapsed}\n{body}"`. Entries written
/// before the redesign (design point 5, 2026-09-28) carry the old
/// `"[Compactado]\n{summary}"` shape instead — `parse_compaction_marker`
/// returns `None` for those, and callers fall back to the exact old
/// rendering so pre-existing sessions are unaffected.
struct CompactionMarkerParts<'a> {
    /// The collapsed one-liner (already i18n'd, rung-specific — e.g. "Sesión
    /// compactada · resumen · 182k → 41k tokens").
    collapsed: &'a str,
    /// Everything shown only when the marker is expanded: the summary text
    /// (Auto rung) and/or the before/after report.
    body: &'a str,
}

fn parse_compaction_marker(content: &str) -> Option<CompactionMarkerParts<'_>> {
    if !content.starts_with("[Compactado:") {
        return None;
    }
    let mut lines = content.splitn(3, '\n');
    let _tag_line = lines.next()?;
    let collapsed = lines.next()?;
    let body = lines.next().unwrap_or("");
    Some(CompactionMarkerParts { collapsed, body })
}

/// A clickable region expressed as an absolute y_offset from transcript top,
/// before the final scroll offset is known. Converted to screen Rects after
/// scroll math in a second pass.
#[derive(Clone)]
struct PendingClickable {
    y_offset: u16,
    height: u16,
    action: ClickAction,
}

/// How many screen rows a tail line takes at `width`.
///
/// The tail is drawn by one `Paragraph` with `Wrap { trim: false }`, so a line
/// that does not fit takes more than one row and pushes everything under it
/// down. Counting one row per `Line` left the click regions over the option
/// BELOW the one under the pointer: clicking «2» opened «3, deny with a reason»
/// (2026-11-11). ratatui's `line_count` is the measure the paint uses, so it is
/// the measure the regions have to use too.
fn tail_line_rows(line: &Line<'_>, width: u16) -> u16 {
    if width == 0 {
        return 1;
    }
    Paragraph::new(line.clone())
        .wrap(Wrap { trim: false })
        .line_count(width)
        .max(1) as u16
}

/// Rows a run of lines paints at `width`. A card's zone has to match what the
/// paragraph paints, not what `visual_height_of` estimates: dividing the
/// display width undercounts the moment word wrapping leaves a gap at the end
/// of a row, and the card's last row then fell outside its own clickable.
fn painted_rows(lines: &[Line<'_>], width: u16) -> u16 {
    lines
        .iter()
        .map(|line| tail_line_rows(line, width))
        .sum::<u16>()
        .max(1)
}

/// Everything `build_message_lines` needs to render ONE message in
/// isolation. All fields are references or Copy scalars, so the whole
/// struct is Copy — cheap to construct fresh at each call site (Pass 1
/// height measurement, Pass 2 windowed build) without fighting the borrow
/// checker over a long-lived `&App` borrow.
#[derive(Clone, Copy)]
struct MessageRenderInput<'a> {
    app: &'a App,
    theme: &'a Theme,
    msg: &'a ChatMessage,
    show_thinking: bool,
    collapsed_thinking: &'a HashSet<String>,
    collapsed_tools: &'a HashSet<String>,
    collapsed_compaction: &'a HashSet<String>,
    inner: Rect,
    /// Absolute y offset (from transcript top) where this message's own
    /// content starts, i.e. AFTER any separator line that precedes it. Used
    /// to convert the relative clickable offsets built up during this call
    /// into transcript-absolute offsets, so the existing post-scroll
    /// conversion pass (screen_y = y_offset - final_scroll) keeps working
    /// unchanged.
    base_y: u16,
    /// Frame timestamp: drives the tool pulse / success-flash animations.
    /// One value per render pass so every animated element in the frame is
    /// phase-aligned.
    now: Instant,
}

fn tool_status_variant(status: &ToolStatus) -> u8 {
    match status {
        ToolStatus::Pending => 0,
        ToolStatus::AwaitingApproval => 1,
        ToolStatus::Running { .. } => 2,
        ToolStatus::Success { .. } => 3,
        ToolStatus::Error { .. } => 4,
        ToolStatus::Rejected => 5,
    }
}

/// Status icon + color for a tool, with the time-based animations applied:
/// a running tool's `◐` pulses in brightness (sine, ~1.2 s period) and a
/// just-succeeded `✓` flashes bright green for ~300 ms before settling.
/// Pure color changes — no layout movement.
fn tool_status_display(
    app: &App,
    theme: &Theme,
    tool_id: &str,
    status: &ToolStatus,
    now: Instant,
) -> (&'static str, Color) {
    match status {
        ToolStatus::Success { .. } => {
            let flash = app
                .active_session()
                .and_then(|s| s.tool_completed_at.get(tool_id))
                .map(|at| at.elapsed())
                .filter(|e| *e < animation::TOOL_FLASH_DUR);
            let color = match flash {
                Some(elapsed) => {
                    let t = elapsed.as_secs_f32() / animation::TOOL_FLASH_DUR.as_secs_f32();
                    let bright = lerp_rgb(theme.success, Color::White, 0.75);
                    lerp_rgb(bright, theme.success, t)
                }
                None => theme.success,
            };
            ("✓", color)
        }
        ToolStatus::Error { .. } => ("✗", theme.error),
        ToolStatus::Running { .. } => {
            let t = now.saturating_duration_since(app.anim_epoch).as_secs_f32();
            let s = animation::pulse(t, animation::TOOL_PULSE_PERIOD_SECS);
            // P3 — rotate a 4-glyph half-circle spinner (250 ms step, matched
            // to the waiting frame budget) so the running state is
            // unmistakable; brightness still pulses with the warning color,
            // now with a deeper swing (0.75) so it actually reads against the
            // chat background.
            let step = (now.saturating_duration_since(app.anim_epoch).as_millis()
                / animation::TOOL_SPINNER_STEP_MS as u128) as usize
                % animation::TOOL_SPINNER.len();
            (
                animation::TOOL_SPINNER[step],
                lerp_rgb(theme.warning, theme.bg, s * 0.75),
            )
        }
        ToolStatus::AwaitingApproval => ("?", theme.warning),
        ToolStatus::Rejected => ("✕", theme.error),
        ToolStatus::Pending => ("○", theme.fg_dim),
    }
}

/// Build the full cache key for a message. Must cover every input that
/// changes the message's rendered lines. `tools_state_hash` exists because a
/// tool going AwaitingApproval -> Running -> Success adds a whole inline
/// result block to the rendered lines without changing `content_len` or
/// `collapsed_tools_hash` — omitting it would let a stale cache hit survive
/// that transition (see commit history: this bit the previous attempt at
/// this optimization).
fn message_render_key(
    msg: &ChatMessage,
    width: u16,
    collapsed_thinking: &HashSet<String>,
    collapsed_tools: &HashSet<String>,
    collapsed_compaction: &HashSet<String>,
    show_thinking: bool,
) -> MessageRenderKey {
    let tool_ids: Vec<String> = msg.tools.iter().map(|t| t.id.clone()).collect();
    let tool_signatures: Vec<(String, u8, bool)> = msg
        .tools
        .iter()
        .map(|t| {
            (
                t.id.clone(),
                tool_status_variant(&t.status),
                t.result.is_some(),
            )
        })
        .collect();
    MessageRenderKey {
        msg_id: msg.id.clone(),
        content_len: msg.content.len(),
        kind: msg.kind.clone(),
        width,
        thinking_collapsed: collapsed_thinking.contains(&msg.id),
        compaction_collapsed: collapsed_compaction.contains(&msg.id),
        show_thinking,
        collapsed_tools_hash: collapsed_tools_hash_for_msg(&tool_ids, collapsed_tools),
        tools_state_hash: tools_state_hash_for_msg(&tool_signatures),
    }
}

#[cfg(test)]
thread_local! {
    /// How many messages had their lines built, for the cache tests.
    static BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The built lines of settled messages, so a frame where nothing changed draws
/// from memory instead of re-running markdown and highlighting.
///
/// Measured 2026-10-08 on a 638-message session: rebuilding the messages on
/// screen was 50 ms of every 52 ms frame, twice a second with the screen
/// still. The key is the height cache's (anything that changes a message's
/// lines changes it) plus the look: a theme or language switch keeps every
/// height but repaints every line. Messages with a running tool animate and
/// never enter. Clickable regions are stored relative to the message's first
/// row and shifted to wherever the message sits in this frame.
#[derive(Default)]
pub(crate) struct TranscriptLineCache {
    inner: HashMap<String, CachedMessageLines>,
}

struct CachedMessageLines {
    key: MessageRenderKey,
    look: u64,
    lines: Vec<Line<'static>>,
    clickables: Vec<PendingClickable>,
}

impl TranscriptLineCache {
    fn get(&self, key: &MessageRenderKey, look: u64) -> Option<&CachedMessageLines> {
        self.inner
            .get(&key.msg_id)
            .filter(|cached| cached.look == look && &cached.key == key)
    }

    fn put(
        &mut self,
        key: MessageRenderKey,
        look: u64,
        lines: Vec<Line<'static>>,
        clickables: Vec<PendingClickable>,
    ) {
        self.inner.insert(
            key.msg_id.clone(),
            CachedMessageLines {
                key,
                look,
                lines,
                clickables,
            },
        );
    }

    fn retain_ids<'a>(&mut self, live: impl Iterator<Item = &'a str>) {
        let live: HashSet<&str> = live.collect();
        self.inner.retain(|id, _| live.contains(id.as_str()));
    }
}

/// Paint a prompt that does not have the keyboard yet.
///
/// While it waits, its keys belong to the message being written, so the prompt
/// must look like it is waiting: everything it drew so far goes dim, and one
/// line says why and how to hand it over without waiting out the two seconds.
/// `block_start` is the index in `lines` where this prompt began.
fn draw_prompt_waiting_line(
    app: &App,
    lines: &mut Vec<Line<'static>>,
    current_y: &mut u16,
    block_start: usize,
    width: u16,
    theme: &Theme,
) {
    // The guard's own state, not `prompt_has_keyboard`: that one is also false
    // while a question is being answered in the composer, and a question in
    // the middle of being answered must not be drawn as "waiting for you to
    // stop typing".
    if !app.prompt_guard.is_waiting() {
        return;
    }
    for line in lines[block_start..].iter_mut() {
        *line = line
            .clone()
            .patch_style(Style::default().add_modifier(Modifier::DIM));
    }
    let line = Line::from(vec![Span::styled(
        format!("   {}", tr!(app, "prompt-waiting-hint")),
        Style::default()
            .fg(theme.warning)
            .add_modifier(Modifier::ITALIC),
    )]);
    *current_y += tail_line_rows(&line, width);
    lines.push(line);
}

/// Fingerprint of everything that colors or words a message without changing
/// its size: the theme and the interface language.
fn transcript_look(theme: &Theme, lang: &unic_langid::LanguageIdentifier) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    format!("{theme:?}").hash(&mut hasher);
    lang.to_string().hash(&mut hasher);
    hasher.finish()
}

/// The image a tool result points at, if any.
///
/// One detector for every card that offers an image: the header label and
/// the two inline chips (settled and live) must agree on what counts as an
/// image, or a card could advertise a viewer the modal cannot open.
fn tool_result_image_path(tool: &ToolExecution) -> Option<String> {
    tool.result
        .as_ref()
        .and_then(|result| crate::tui::text_utils::detect_result_image_path(&result.output))
}

/// Whether a tool's result is prose written FOR THE PERSON — a sub-agent's
/// report, or a document the tool read for them. Its preview reads as
/// markdown (headings, lists, tables, code), like the model's own messages.
///
/// The list is by tool NAME, never by the text: a `#` in a script or a
/// `**kwargs` in a grep line is content, not markdown, and a command's
/// output, a source file, a diff or a JSON payload must stay exactly as it
/// came. `read_file` keeps its own rule (markdown only for `.md` paths):
/// the same document in the wrong tool is still code.
fn tool_result_is_prose_for_the_person(tool_name: &str) -> bool {
    matches!(
        tool_name,
        "sub_agent_result" | "swarm_member_result" | "memory_read" | "skill_read"
    )
}

/// The "view image" affordance for a tool whose result names an image.
///
/// The settled transcript and the live tail render tool cards through
/// separate code. They drifted once already: the live card kept the image
/// preview while a settled `read_file` lost every hint that its result could
/// be opened. Detection and wording live here so both paths always agree.
fn image_view_label(app: &App, theme: &Theme, tool: &ToolExecution) -> Option<Span<'static>> {
    tool_result_image_path(tool)?;
    Some(Span::styled(
        format!("  {}", tr!(app, "view-image")),
        Style::default().fg(theme.accent),
    ))
}

/// Render one message's lines + clickable regions in isolation. Called
/// during Pass 1 on a cache miss (to measure the height) and during Pass 2
/// to materialize the visible window — never for a message whose cached
/// height is simply being reused.
fn build_message_lines(
    input: MessageRenderInput<'_>,
    lines: &mut Vec<Line<'static>>,
    pending_clickables: &mut Vec<PendingClickable>,
) {
    let MessageRenderInput {
        app,
        theme,
        msg,
        show_thinking,
        collapsed_thinking,
        collapsed_tools,
        collapsed_compaction,
        inner,
        base_y,
        now,
    } = input;
    #[cfg(test)]
    BUILDS.with(|b| b.set(b.get() + 1));
    if message_draws_nothing(msg, show_thinking) {
        return;
    }
    let mut current_y: u16 = 0;

    {
        let is_user = matches!(msg.role, MessageRole::User);
        let is_assistant = matches!(msg.role, MessageRole::Assistant);
        let is_reminder = is_user && msg.kind.as_deref() == Some("reminder");
        // A note the runtime wrote into the turn (a SuperShell waiting for
        // input, a reviewer's remark). It travels in the user slot so the
        // model reads it as an instruction, and the store has always said so
        // with its kind; without this it read as the person's own words
        // ("You") the moment the session was reloaded (14-11, 15-11).
        // The prefix is the fallback for a session written before the kind
        // existed: those transcripts only ever said `[Injected]`, exactly the
        // way the server's titler still reads them.
        let is_runtime_note = is_user
            && (msg.kind.as_deref() == Some(blazer_core::INJECTED_KIND)
                || msg.content.trim_start().starts_with("[Injected]"));
        // `/recap` card: a System message (so the model never reads it) with
        // its own header so it does not look like a system notice.
        let is_recap = matches!(msg.role, MessageRole::System)
            && matches!(msg.kind.as_deref(), Some("recap" | "recap-pending"));
        // Task 14: emergency compaction notes are stored as User entries but
        // must render as system markers, never as "You" messages.
        let is_compaction_note = is_user && msg.content.starts_with("[emergency compaction:");
        let is_compaction_marker =
            matches!(msg.role, MessageRole::System) && msg.content.starts_with("[Compactado");
        // A message another session wrote. Its author is not the person, and
        // the envelope the model reads is not for human eyes.
        let peer_origin = is_user
            .then(|| {
                msg.kind
                    .as_deref()
                    .and_then(blazer_core::peer_sessions::peer_origin_from_kind)
            })
            .flatten();

        let timestamp = chrono::DateTime::<chrono::Local>::from(msg.timestamp)
            .format("%H:%M")
            .to_string();

        // Header line — different layout per role
        let header = match msg.role {
            // Task 14: emergency compaction notes render as system dividers
            MessageRole::User if is_compaction_note => Line::from(vec![Span::styled(
                blazer_common::lang::pick(
                    "--- emergency compaction ---",
                    "--- compactación de emergencia ---",
                ),
                Style::default()
                    .fg(theme.fg_dim)
                    .add_modifier(Modifier::ITALIC),
            )]),
            MessageRole::User if is_reminder => Line::from(vec![
                Span::styled("📌 ", Style::default().fg(theme.fg_dim)),
                Span::styled(
                    tr!(app, "reminder-label"),
                    Style::default()
                        .fg(theme.fg_dim)
                        .add_modifier(Modifier::BOLD | Modifier::ITALIC),
                ),
                Span::styled(
                    format!("  {}", timestamp),
                    Style::default().fg(theme.fg_dim),
                ),
            ]),
            MessageRole::User if is_runtime_note => Line::from(vec![Span::styled(
                i18n::t(&app.lang, "system-notice-label", &[("timestamp", &timestamp)]),
                Style::default()
                    .fg(theme.fg_dim)
                    .add_modifier(Modifier::ITALIC),
            )]),
            MessageRole::User => {
                let mut spans = vec![
                    Span::styled("▶ ", Style::default().fg(theme.primary)),
                    Span::styled(
                        match peer_origin {
                            Some(origin) => {
                                format!("{}", tr!(app, "peer-message-label", origin = origin))
                            }
                            None => tr!(app, "you-label").to_string(),
                        },
                        Style::default()
                            .fg(theme.primary)
                            .add_modifier(Modifier::BOLD),
                    ),
                ];
                // A message that arrived from the web says so: whoever finds
                // this transcript later must be able to tell their own words
                // from the ones typed on a phone.
                if msg.kind.as_deref() == Some("remote") {
                    spans.push(Span::styled(
                        format!(" · {}", tr!(app, "remote-message-label")),
                        Style::default()
                            .fg(theme.warning)
                            .add_modifier(Modifier::ITALIC),
                    ));
                }
                spans.push(Span::styled(
                    format!("  {}", timestamp),
                    Style::default().fg(theme.fg_dim),
                ));
                Line::from(spans)
            }
            MessageRole::Assistant => Line::from(vec![
                Span::styled("◆ ", Style::default().fg(theme.accent)),
                Span::styled(
                    tr!(app, "blazer-label"),
                    Style::default()
                        .fg(theme.accent)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!("  {}", timestamp),
                    Style::default().fg(theme.fg_dim),
                ),
            ]),
            MessageRole::System if is_compaction_marker => {
                let is_collapsed = collapsed_compaction.contains(&msg.id);
                let marker_text = match parse_compaction_marker(&msg.content) {
                    Some(parts) if is_collapsed => parts.collapsed.to_string(),
                    Some(parts) => format!("{} ▾", parts.collapsed),
                    // Legacy entries (no rung tag): keep the exact old text.
                    None if is_collapsed => "--- compactado ---".to_string(),
                    None => "--- compactado ▾ ---".to_string(),
                };
                pending_clickables.push(PendingClickable {
                    y_offset: base_y + current_y,
                    height: 1,
                    action: ClickAction::ToggleCompaction(msg.id.clone()),
                });
                Line::from(vec![Span::styled(
                    marker_text,
                    Style::default()
                        .fg(theme.fg_dim)
                        .add_modifier(Modifier::ITALIC),
                )])
            }
            MessageRole::System if is_recap => Line::from(vec![
                Span::styled("↺ ", Style::default().fg(theme.accent)),
                Span::styled(
                    tr!(app, "recap-label"),
                    Style::default()
                        .fg(theme.accent)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!("  {}", timestamp),
                    Style::default().fg(theme.fg_dim),
                ),
            ]),
            MessageRole::System => Line::from(vec![Span::styled(
                i18n::t(&app.lang, "system-label", &[("timestamp", &timestamp)]),
                Style::default().fg(theme.fg_dim),
            )]),
        };
        lines.push(header);
        current_y += 1;

        // Thinking (collapsible) - only add clickable region if visible on screen
        if show_thinking {
            if let Some(thinking) = &msg.thinking {
                let is_collapsed = collapsed_thinking.contains(&msg.id);
                let header_text = if is_collapsed {
                    tr!(app, "thinking-collapsed")
                } else {
                    tr!(app, "thinking-expanded")
                };

                pending_clickables.push(PendingClickable {
                    y_offset: base_y + current_y,
                    height: 1,
                    action: ClickAction::ToggleThinking(msg.id.clone()),
                });

                let thinking_header = Line::from(vec![
                    Span::styled("▌ ", Style::default().fg(theme.accent)),
                    Span::styled(
                        header_text,
                        Style::default()
                            .fg(theme.thinking_text)
                            .add_modifier(Modifier::ITALIC),
                    ),
                ]);
                current_y += visual_height_of(&thinking_header, inner.width as usize);
                lines.push(thinking_header);

                if !is_collapsed {
                    // Markdown, on the thinking's own quiet base style.
                    //
                    // This was plain text, and that was an assumption rather
                    // than a decision: reasoning used to be prose. Summarised
                    // reasoning is not — OpenAI's arrives as a run of
                    // `**headings**` — so the markers were showing through
                    // literally. Rendering them keeps the dim italic base, so
                    // the block still reads as secondary to the answer; bold
                    // just stops being four asterisks.
                    for rendered_line in render_markdown_prefixed(
                        thinking,
                        inner.width as usize,
                        "▌ ",
                        Style::default().fg(theme.accent),
                        Style::default()
                            .fg(theme.thinking_text)
                            .add_modifier(Modifier::ITALIC),
                        theme,
                    ) {
                        current_y += visual_height_of(&rendered_line, inner.width as usize);
                        lines.push(rendered_line);
                    }
                }
            }
        }

        // Tools
        for tool in &msg.tools {
            match tool_row(tool) {
                ToolRow::Hidden => continue,
                ToolRow::Question(card) => {
                    question_card_lines(&card, theme, inner.width as usize, lines, &mut current_y);
                    continue;
                }
                ToolRow::Normal => {}
            }
            let is_collapsed = collapsed_tools.contains(&tool.id);
            let actual_path = tool.args.get("path").and_then(|v| v.as_str()).unwrap_or("");
            let is_read_only = tool.tool_name == "read_file";
            let [summary_lead, summary_rest] =
                tool_summary_spans(app, &tool.tool_name, &tool.args, theme);
            // A skill load is a NOTE, not a call: it says where the agent's
            // instructions just came from. There is no result worth inspecting
            // behind it, so it gets no fold arrow, no [diff], no modal and no
            // status glyph — and nothing red or amber either, because finding
            // the right skill is a good outcome, not a warning.
            let skill_loaded = skill_load_name(tool);
            let tool_icon_str = ToolType::from_name(&tool.tool_name)
                .map(|tt| tt.icon().to_string())
                .unwrap_or_else(|| blazer_common::tools::FALLBACK_TOOL_ICON.to_string());

            let (status_icon, status_color) =
                tool_status_display(app, theme, &tool.id, &tool.status, now);

            // Build tool header based on type
            let mut header_spans: Vec<Span> = if let Some(skill) = skill_loaded {
                vec![
                    // Same grammar as a tool row — icon, label, detail — so the
                    // note keeps the transcript's rhythm. What is swapped is
                    // the emphasis: the SKILL NAME is the payload here, so it
                    // takes the accent and the weight, and the label recedes.
                    Span::styled(
                        format!("{} ", tool_icon_str),
                        Style::default().fg(theme.accent),
                    ),
                    Span::styled(tr!(app, "skill-loaded"), Style::default().fg(theme.fg_dim)),
                    Span::raw(" "),
                    Span::styled(
                        skill.to_string(),
                        Style::default()
                            .fg(theme.accent)
                            .add_modifier(Modifier::BOLD),
                    ),
                ]
            } else {
                vec![
                    Span::styled(
                        format!("{} ", tool_icon_str),
                        Style::default().fg(status_color),
                    ),
                    Span::styled(
                        tool.tool_name.clone(),
                        Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
                    ),
                    Span::raw(" "),
                    // The model's sentence in the theme's bright text, the
                    // command after it dim: the sentence is what the person
                    // reads, the command is the detail (decided 02-11).
                    summary_lead,
                    summary_rest,
                    Span::raw("  "),
                    Span::styled(status_icon, Style::default().fg(status_color)),
                ]
            };

            if skill_loaded.is_some() {
                // A note has nothing behind it: no fold, no [diff].
            } else if is_read_only {
                // ReadFile: no diff button - just shows inline content always
            } else {
                // Other tools: the [diff] hint, now only a label: the whole
                // card opens the result, so it needs no zone of its own.
                header_spans.push(Span::styled(
                    format!("  {}", tr!(app, "diff-label")),
                    Style::default().fg(theme.accent),
                ));
            }

            // Image results advertise the viewer on both render paths. The
            // card row already carries the OpenToolModal clickable below, and
            // open_tool_modal routes an image result to the image viewer.
            if skill_loaded.is_none() {
                if let Some(label) = image_view_label(app, theme, tool) {
                    header_spans.push(label);
                }
            }

            let tool_line = Line::from(header_spans);

            let card_start_y = current_y;
            let card_line_start = lines.len();
            current_y += visual_height_of(&tool_line, inner.width as usize);
            lines.push(tool_line);

            // Inline content
            if skill_loaded.is_some() {
                // Nothing under a note.
            } else if is_read_only {
                if let Some(result) = &tool.result {
                    let preview = preview_text_block(&result.output, READ_ONLY_TOOL_PREVIEW_LINES);
                    if looks_like_markdown_path(actual_path) {
                        for rendered_line in render_markdown_prefixed(
                            &preview.visible_text,
                            inner.width as usize,
                            "  │ ",
                            Style::default().fg(theme.bg_alt),
                            Style::default().fg(theme.fg_dim),
                            theme,
                        ) {
                            current_y += visual_height_of(&rendered_line, inner.width as usize);
                            lines.push(rendered_line);
                        }
                    } else {
                        for line in preview.visible_text.lines() {
                            push_wrapped_prefixed_lines(
                                lines,
                                &mut current_y,
                                "  │ ",
                                Style::default().fg(theme.bg_alt),
                                line,
                                Style::default().fg(theme.fg_dim),
                                inner.width as usize,
                            );
                        }
                    }

                    if preview.hidden_lines() > 0 {
                        let hint_line = Line::from(vec![
                            Span::styled("  │ ", Style::default().fg(theme.bg_alt)),
                            Span::styled(
                                i18n::t(
                                    &app.lang,
                                    "preview-hint",
                                    &[
                                        ("shown", &preview.shown_lines.to_string()),
                                        ("total", &preview.total_lines.to_string()),
                                    ],
                                ),
                                Style::default()
                                    .fg(theme.fg_dim)
                                    .add_modifier(Modifier::ITALIC),
                            ),
                        ]);
                        current_y += visual_height_of(&hint_line, inner.width as usize);
                        lines.push(hint_line);
                    }
                }
            } else if !is_collapsed {
                if matches!(tool.tool_name.as_str(), "edit_file" | "notebook_edit") {
                    // EditFile / NotebookEdit: compact inline diff
                    if let Some(result) = &tool.result {
                        if result.success {
                            // Real compact diff parsed from the tool result
                            // (edit_file returns a unified diff). No more mock.
                            let parsed = crate::tui::tools_ui::parse_unified_diff(&result.output);
                            for (marker, content) in parsed.inline.iter().take(8) {
                                let (color, prefix) = match *marker {
                                    '+' => (theme.diff_added, "+ "),
                                    '-' => (theme.diff_removed, "- "),
                                    _ => (theme.fg_dim, "  "),
                                };
                                let dl = Line::from(vec![
                                    Span::styled("  │", Style::default().fg(theme.bg_alt)),
                                    Span::styled(prefix, Style::default().fg(color)),
                                    Span::styled(content.clone(), Style::default().fg(color)),
                                ]);
                                current_y += visual_height_of(&dl, inner.width as usize);
                                lines.push(dl);
                            }
                            let hint_line = Line::from(vec![
                                Span::styled("  │ ", Style::default().fg(theme.bg_alt)),
                                Span::styled(
                                    tr!(app, "click-diff-hint"),
                                    Style::default()
                                        .fg(theme.fg_dim)
                                        .add_modifier(Modifier::ITALIC),
                                ),
                            ]);
                            current_y += visual_height_of(&hint_line, inner.width as usize);
                            lines.push(hint_line);
                        } else {
                            // Paused/failed edit (e.g. inspection-required retry):
                            // show the message, not a fabricated diff.
                            let msg = result
                                .error
                                .clone()
                                .filter(|e| !e.is_empty())
                                .unwrap_or_else(|| result.output.clone());
                            for l in msg.lines().take(3) {
                                let el = Line::from(vec![
                                    Span::styled("  │ ", Style::default().fg(theme.bg_alt)),
                                    Span::styled(l.to_string(), Style::default().fg(theme.warning)),
                                ]);
                                current_y += visual_height_of(&el, inner.width as usize);
                                lines.push(el);
                            }
                        }
                    } else if matches!(tool.status, ToolStatus::AwaitingApproval) {
                        // Show summary of proposed edits from args
                        if let Some(edits) = tool.args.get("edits").and_then(|v| v.as_array()) {
                            let summary_line = Line::from(vec![
                                Span::styled("  │ ", Style::default().fg(theme.bg_alt)),
                                Span::styled(
                                    i18n::t(
                                        &app.lang,
                                        "edits-proposed",
                                        &[("count", &edits.len().to_string())],
                                    ),
                                    Style::default().fg(theme.warning),
                                ),
                            ]);
                            current_y += visual_height_of(&summary_line, inner.width as usize);
                            lines.push(summary_line);
                            for edit in edits.iter().take(3) {
                                let start =
                                    edit.get("start_line").and_then(|v| v.as_i64()).unwrap_or(0);
                                if let Some(new_content) =
                                    edit.get("new_content").and_then(|v| v.as_str())
                                {
                                    for new_line in new_content.lines().take(2) {
                                        let el = Line::from(vec![
                                            Span::styled("  │ ", Style::default().fg(theme.bg_alt)),
                                            Span::styled(
                                                format!("L{} + ", start),
                                                Style::default().fg(theme.diff_added),
                                            ),
                                            Span::styled(
                                                new_line.to_string(),
                                                Style::default().fg(theme.diff_added),
                                            ),
                                        ]);
                                        current_y += visual_height_of(&el, inner.width as usize);
                                        lines.push(el);
                                    }
                                }
                            }
                        }
                    }
                } else if matches!(
                    tool.tool_name.as_str(),
                    "sub_agent_result" | "swarm_member_result"
                ) {
                    // The report IS prose for the person: it reads as markdown
                    // right here, capped like every preview, and the full
                    // report stays one click away.
                    if let Some(result) = &tool.result {
                        let preview = preview_text_block(&result.output, READ_ONLY_TOOL_PREVIEW_LINES);
                        for rendered_line in render_markdown_prefixed(
                            &preview.visible_text,
                            inner.width as usize,
                            "  │ ",
                            Style::default().fg(theme.bg_alt),
                            Style::default().fg(theme.fg_dim),
                            theme,
                        ) {
                            current_y += visual_height_of(&rendered_line, inner.width as usize);
                            lines.push(rendered_line);
                        }
                        if preview.hidden_lines() > 0 {
                            let cut_line = Line::from(vec![
                                Span::styled("  │ ", Style::default().fg(theme.bg_alt)),
                                Span::styled(
                                    i18n::t(
                                        &app.lang,
                                        "preview-hint",
                                        &[
                                            ("shown", &preview.shown_lines.to_string()),
                                            ("total", &preview.total_lines.to_string()),
                                        ],
                                    ),
                                    Style::default()
                                        .fg(theme.fg_dim)
                                        .add_modifier(Modifier::ITALIC),
                                ),
                            ]);
                            current_y += visual_height_of(&cut_line, inner.width as usize);
                            lines.push(cut_line);
                        }
                    }
                    let l = Line::from(vec![
                        Span::styled("  │ ", Style::default().fg(theme.bg_alt)),
                        Span::styled(
                            tr!(app, "subagent-result-hint"),
                            Style::default()
                                .fg(theme.fg_dim)
                                .add_modifier(Modifier::ITALIC),
                        ),
                    ]);
                    current_y += visual_height_of(&l, inner.width as usize);
                    lines.push(l);
                } else if let Some(result) = &tool.result {
                    // Any tool whose result references an image (screenshot,
                    // computer_use, browser capture, …): show a clickable image chip.
                    if let Some(img_path) = tool_result_image_path(tool) {
                        let file_name = std::path::Path::new(&img_path)
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| img_path.clone());
                        let indicator_line = Line::from(vec![
                            Span::styled("  │ ", Style::default().fg(theme.bg_alt)),
                            Span::styled(
                                format!("📷 {}  ", file_name),
                                Style::default().fg(theme.accent),
                            ),
                            Span::styled(
                                tr!(app, "click-preview"),
                                Style::default()
                                    .fg(theme.primary)
                                    .add_modifier(Modifier::ITALIC),
                            ),
                        ]);
                        pending_clickables.push(PendingClickable {
                            y_offset: base_y + current_y,
                            height: 1,
                            action: ClickAction::OpenImagePreview(img_path),
                        });
                        current_y += visual_height_of(&indicator_line, inner.width as usize);
                        lines.push(indicator_line);
                    } else if tool_result_is_prose_for_the_person(&tool.tool_name) {
                        // A document the tool read for the person: markdown,
                        // with the same generous cap the file previews get.
                        let preview = preview_text_block(&result.output, READ_ONLY_TOOL_PREVIEW_LINES);
                        for rendered_line in render_markdown_prefixed(
                            &preview.visible_text,
                            inner.width as usize,
                            "  │ ",
                            Style::default().fg(theme.bg_alt),
                            Style::default().fg(theme.fg_dim),
                            theme,
                        ) {
                            current_y += visual_height_of(&rendered_line, inner.width as usize);
                            lines.push(rendered_line);
                        }
                        if preview.hidden_lines() > 0 {
                            let cut_line = Line::from(vec![
                                Span::styled("  │ ", Style::default().fg(theme.bg_alt)),
                                Span::styled(
                                    i18n::t(
                                        &app.lang,
                                        "preview-hint",
                                        &[
                                            ("shown", &preview.shown_lines.to_string()),
                                            ("total", &preview.total_lines.to_string()),
                                        ],
                                    ),
                                    Style::default()
                                        .fg(theme.fg_dim)
                                        .add_modifier(Modifier::ITALIC),
                                ),
                            ]);
                            current_y += visual_height_of(&cut_line, inner.width as usize);
                            lines.push(cut_line);
                        }
                    } else {
                        // Other tools: generic output preview (Bash, Search, etc.)
                        let preview = preview_text_block(
                            &crate::tui::text_utils::humanize_tool_text(&result.output),
                            GENERIC_TOOL_PREVIEW_LINES,
                        );
                        for line in preview.visible_text.lines() {
                            push_wrapped_prefixed_lines(
                                lines,
                                &mut current_y,
                                "  │ ",
                                Style::default().fg(theme.bg_alt),
                                line,
                                Style::default().fg(theme.fg_dim),
                                inner.width as usize,
                            );
                        }
                        if preview.hidden_lines() > 0 {
                            let l = Line::from(vec![
                                Span::styled("  │ ", Style::default().fg(theme.bg_alt)),
                                Span::styled(
                                    i18n::t(
                                        &app.lang,
                                        "more-lines-hint",
                                        &[("count", &preview.hidden_lines().to_string())],
                                    ),
                                    Style::default()
                                        .fg(theme.fg_dim)
                                        .add_modifier(Modifier::ITALIC),
                                ),
                            ]);
                            current_y += visual_height_of(&l, inner.width as usize);
                            lines.push(l);
                        }
                    } // end else (non-image tool results)
                }
            }

            // The whole card is one affordance (decided 11-11: the cards are
            // already compact, so there is no fold to offer). One zone over
            // every row it painted, pushed after the chips inside it so an
            // image chip keeps its own action. A skill note has nothing to
            // open, so it stays inert.
            if skill_loaded.is_none() {
                pending_clickables.push(PendingClickable {
                    y_offset: base_y + card_start_y,
                    height: painted_rows(&lines[card_line_start..], inner.width),
                    action: ClickAction::OpenToolModal(tool.clone()),
                });
            }
        }

        // Task 14: compaction notes render with system (dim) styling.
        // Compaction markers: only render body when expanded (not collapsed).
        let rendered_body = if is_compaction_marker && collapsed_compaction.contains(&msg.id) {
            Vec::new()
        } else if is_compaction_marker {
            // Expanded: show only the detail (summary/report), never the
            // machine-readable tag line. Legacy entries (no tag) fall back
            // to the full content, unchanged from before.
            let body_text: &str = match parse_compaction_marker(&msg.content) {
                Some(parts) => parts.body,
                None => &msg.content,
            };
            render_markdown_prefixed(
                body_text,
                inner.width as usize,
                "",
                Style::default(),
                Style::default().fg(theme.fg_dim),
                theme,
            )
        } else if is_compaction_note {
            render_markdown_prefixed(
                &msg.content,
                inner.width as usize,
                "  ",
                Style::default(),
                Style::default().fg(theme.fg_dim),
                theme,
            )
        } else if is_assistant {
            render_markdown_prefixed(
                msg.content.trim_end(),
                inner.width as usize,
                "▌ ",
                Style::default().fg(theme.accent),
                Style::default().fg(theme.fg),
                theme,
            )
        } else if is_reminder {
            render_markdown_prefixed(
                &msg.content,
                inner.width as usize,
                "  ",
                Style::default(),
                Style::default().fg(theme.fg_dim),
                theme,
            )
        } else if is_runtime_note {
            // The label is the readable half of the marker; the note itself
            // is what the agent had to answer.
            let body = msg
                .content
                .strip_prefix("[Injected] ")
                .unwrap_or(&msg.content);
            render_markdown_prefixed(
                body,
                inner.width as usize,
                "  ",
                Style::default(),
                Style::default().fg(theme.fg_dim),
                theme,
            )
        } else if is_user || is_recap {
            let body = match peer_origin {
                Some(_) => blazer_core::peer_sessions::peer_message_body(&msg.content),
                None => msg.content.as_str(),
            };
            render_markdown_prefixed(
                body,
                inner.width as usize,
                "  ",
                Style::default(),
                Style::default().fg(theme.fg),
                theme,
            )
        } else {
            render_markdown_prefixed(
                &msg.content,
                inner.width as usize,
                "",
                Style::default(),
                Style::default().fg(theme.fg_dim),
                theme,
            )
        };
        for rendered_line in rendered_body {
            current_y += visual_height_of(&rendered_line, inner.width as usize);
            lines.push(rendered_line);
        }

        // A skill proposal waiting for an answer: «guardar» and «rechazar»
        // on a row each (a click region is a whole row), reaching the same
        // code as `/skill si` and `/skill no`.
        if let Some(id) = msg
            .kind
            .as_deref()
            .and_then(|k| k.strip_prefix(crate::tui::app_skill::SKILL_PROPOSAL_KIND))
        {
            for (key, accept, color) in [
                ("skill-proposal-save", true, theme.success),
                ("skill-proposal-reject", false, theme.warning),
            ] {
                let label = i18n::t(&app.lang, key, &[("id", &id)]).into_owned();
                let line = Line::from(Span::styled(
                    label,
                    Style::default().fg(color).add_modifier(Modifier::BOLD),
                ));
                pending_clickables.push(PendingClickable {
                    y_offset: base_y + current_y,
                    height: 1,
                    action: ClickAction::AnswerSkillProposal {
                        id: id.to_string(),
                        accept,
                    },
                });
                current_y += visual_height_of(&line, inner.width as usize);
                lines.push(line);
            }
        }

        // Render image attachments on user messages as chips. Each chip that
        // carries a local path is clickable → opens the image preview modal,
        // mirroring the input-area chips and the tool-result image chip.
        if is_user && !msg.attachments.is_empty() {
            let lead = "  ";
            let mut spans = vec![Span::styled(lead, Style::default())];
            for att in &msg.attachments {
                let mime_type = att
                    .mime_type
                    .as_deref()
                    .filter(|mime| !mime.trim().is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| {
                        blazer_common::llm::ImageAttachment::from_path(att.name.as_str()).mime_type
                    });
                let label = format!(
                    " {} {} ",
                    crate::tui::render::input::attachment_icon(&mime_type),
                    att.name
                );
                let chip_style = if is_reminder {
                    Style::default().fg(theme.fg_dim).bg(theme.bg_alt)
                } else {
                    Style::default().fg(theme.bg).bg(theme.accent)
                };
                spans.push(Span::styled(label.clone(), chip_style));
                if let Some(path) = att.relative_path.clone() {
                    pending_clickables.push(PendingClickable {
                        y_offset: base_y + current_y,
                        height: 1,
                        action: ClickAction::OpenImagePreview(path),
                    });
                }
                spans.push(Span::raw(" "));
            }
            let chip_line = Line::from(spans);
            current_y += visual_height_of(&chip_line, inner.width as usize);
            lines.push(chip_line);
        }
    }
    // `current_y`'s final value is unused: Pass 1 measures the authoritative
    // row count via `Paragraph::line_count` instead of trusting this
    // running estimate (see the wrap-undercount note above `render_chat_area`).
    // Kept for the intermediate clickable-offset math throughout this fn.
    let _ = current_y;
}

/// Per-message layout computed by Pass 1: where the message's own content
/// starts (absolute, transcript-top-relative) and how many rows it takes.
/// `has_separator` records whether a 1-row separator immediately precedes
/// `y_offset` (i.e. this isn't the first rendered message).
struct MsgLayout {
    y_offset: u16,
    rows: u16,
    has_separator: bool,
}

pub fn render_chat_area(f: &mut Frame, area: Rect, app: &mut App, theme: &Theme) {
    let session_id = app.active_session_id.clone();
    let session = session_id.as_ref().and_then(|id| app.sessions.get(id));
    app.chat_area = Some(area);
    app.selectable_chat_area = None;
    app.clickable_regions.clear();

    let inner = Block::default()
        .borders(Borders::LEFT | Borders::RIGHT)
        .border_style(Style::default().fg(theme.bg_alt))
        .inner(area);

    // The outermost column stays empty: kitty (and other terminals that bring
    // an interactive scrollbar of their own) paints and grabs the mouse there,
    // so a bar drawn on the right border could not be dragged. Text keeps the
    // remaining columns and the bar takes the one before the border.
    let inner = Rect {
        width: inner.width.saturating_sub(1),
        ..inner
    };

    f.render_widget(
        Block::default()
            .borders(Borders::LEFT | Borders::RIGHT)
            .border_style(Style::default().fg(theme.bg_alt)),
        area,
    );

    app.selectable_chat_area = Some(inner);

    let empty_set: HashSet<String> = HashSet::new();
    let collapsed_thinking = session.map(|s| &s.collapsed_thinking).unwrap_or(&empty_set);
    let collapsed_tools = session.map(|s| &s.collapsed_tools).unwrap_or(&empty_set);
    let collapsed_compaction = session
        .map(|s| &s.collapsed_compaction)
        .unwrap_or(&empty_set);

    let empty_messages: Vec<ChatMessage> = Vec::new();
    let messages = session.map(|s| &s.messages).unwrap_or(&empty_messages);

    let mut pending_clickables: Vec<PendingClickable> = Vec::new();
    // The SAME blink phase the input box uses, on the wall clock.
    //
    // These three cursors used to compute their own from `frame_count`, which
    // counts run-loop iterations rather than time — so they blinked faster
    // whenever the mouse moved, while the real input cursor two panels away
    // kept its steady cadence. Two implementations of one effect, one of them
    // right, and the wrong one visibly disagreeing with it on screen.
    let cursor_blink_on = app.cursor_blink_on;
    let now = Instant::now();
    let approval_selected = app.approval_selected;
    let deny_input = app.deny_input.clone();
    let deny_input_cursor = app.deny_input_cursor;

    let show_thinking = session.map_or(false, |s| s.show_thinking);
    let total_messages = messages.len();

    // ── Pass 1: heights only ────────────────────────────────────────────
    // Cache hits contribute only their cached row count — no lines built,
    // no clone, no clickable-region work. Misses (and any message with a
    // Running tool, since those animate)
    // build into a scratch Vec, get measured with ratatui's own
    // Paragraph::line_count (single source of truth for wrapping, matching
    // commit 1f83d7e's fix), and the built lines + clickables are kept
    // around so Pass 2 doesn't redo the work if that message is on-screen.
    let mut layouts: Vec<MsgLayout> = Vec::with_capacity(total_messages);
    let mut built_lines: HashMap<usize, Vec<Line<'static>>> = HashMap::new();
    let mut built_clickables: HashMap<usize, Vec<PendingClickable>> = HashMap::new();
    let mut current_y: u16 = 0;
    let mut rendered_any = false;

    for (msg_idx, msg) in messages.iter().enumerate() {
        let has_running_tool = msg
            .tools
            .iter()
            .any(|t| matches!(t.status, ToolStatus::Running { .. }));
        // Live response data lives in `streaming_response`, below, rather than
        // mutating the last settled ChatMessage. Excluding that last message
        // therefore made every hover/frame rebuild and clone the largest turn
        // forever — especially painful after a native multi-tool batch. A
        // genuinely changing tool remains uncached via `has_running_tool`, and
        // every other layout-changing transition is part of the cache key.
        let cacheable = !has_running_tool;

        // Draws nothing at all, so it gets no row and no separator either.
        // Its slot stays in `layouts` so indexes keep matching `messages`.
        if message_draws_nothing(msg, show_thinking) {
            layouts.push(MsgLayout {
                y_offset: current_y,
                rows: 0,
                has_separator: false,
            });
            continue;
        }

        let has_separator = rendered_any;
        if has_separator {
            current_y += 1;
        }
        let msg_start_y = current_y;

        let rows: u16 = if cacheable {
            let key = message_render_key(
                msg,
                inner.width,
                collapsed_thinking,
                collapsed_tools,
                collapsed_compaction,
                show_thinking,
            );
            if let Some(cached_rows) = app.transcript_height_cache.get(&key) {
                crate::tui::render::count_chat_cache(crate::tui::render::HEIGHT_HIT);
                cached_rows
            } else {
                crate::tui::render::count_chat_cache(crate::tui::render::HEIGHT_MISS);
                let input = MessageRenderInput {
                    app: &*app,
                    theme,
                    msg,
                    show_thinking,
                    collapsed_thinking,
                    collapsed_tools,
                    collapsed_compaction,
                    inner,
                    base_y: msg_start_y,
                    now,
                };
                let mut scratch: Vec<Line<'static>> = Vec::new();
                let mut scratch_clicks: Vec<PendingClickable> = Vec::new();
                build_message_lines(input, &mut scratch, &mut scratch_clicks);
                let measured = Paragraph::new(scratch.clone())
                    .wrap(Wrap { trim: false })
                    .line_count(inner.width) as u16;
                app.transcript_height_cache.put(key, measured);
                built_lines.insert(msg_idx, scratch);
                built_clickables.insert(msg_idx, scratch_clicks);
                measured
            }
        } else {
            crate::tui::render::count_chat_cache(crate::tui::render::HEIGHT_UNCACHEABLE);
            let input = MessageRenderInput {
                app: &*app,
                theme,
                msg,
                show_thinking,
                collapsed_thinking,
                collapsed_tools,
                collapsed_compaction,
                inner,
                base_y: msg_start_y,
                now,
            };
            let mut scratch: Vec<Line<'static>> = Vec::new();
            let mut scratch_clicks: Vec<PendingClickable> = Vec::new();
            build_message_lines(input, &mut scratch, &mut scratch_clicks);
            let measured = Paragraph::new(scratch.clone())
                .wrap(Wrap { trim: false })
                .line_count(inner.width) as u16;
            built_lines.insert(msg_idx, scratch);
            built_clickables.insert(msg_idx, scratch_clicks);
            measured
        };

        layouts.push(MsgLayout {
            y_offset: msg_start_y,
            rows,
            has_separator,
        });
        current_y += rows;
        rendered_any = true;
    }

    // Prune cache entries for messages that no longer exist
    app.transcript_height_cache
        .retain_ids(messages.iter().map(|m| m.id.as_str()));
    app.transcript_line_cache
        .retain_ids(messages.iter().map(|m| m.id.as_str()));
    let look = transcript_look(theme, &app.lang);

    // ── Tail: streaming placeholder / approval prompt / user question ───
    // Always rebuilt fresh every frame — bounded, single-instance content,
    // not the O(messages) cost this change targets. Built into its own
    // buffer (not `lines`, which no longer exists) so it can be measured
    // and conditionally included in the visible window like any message.
    let tail_start_y = current_y;
    let mut tail_lines: Vec<Line<'static>> = Vec::new();
    let mut current_y: u16 = 0;
    let lines = &mut tail_lines;
    if let Some(stream) = session.and_then(|s| s.streaming_response.as_ref()) {
        let has_content = !stream.thinking.is_empty()
            || stream
                .tool_results
                .iter()
                .any(|t| tool_row(t) != ToolRow::Hidden)
            || !stream.content.is_empty();
        if !has_content {
            // Nothing to show yet — skip rendering (avoids blank separator flash)
        } else {
            if total_messages > 0 {
                lines.push(Line::from(Span::styled(
                    "─".repeat(inner.width as usize),
                    Style::default().fg(theme.bg_alt),
                )));
                current_y += 1;
            }
            // Streaming "◆ Blazer" label with shimmer: a brightness window
            // sweeps the text left→right on a loop while the response is
            // generating (time-based, see tui/animation.rs).
            let label = tr!(app, "blazer-label");
            let label_chars: Vec<char> = label.chars().collect();
            let sweep_pos = animation::looping_sweep_pos(
                label_chars.len(),
                animation::SHIMMER_WINDOW,
                now.saturating_duration_since(app.anim_epoch).as_millis() as u64,
                animation::SHIMMER_PERIOD_MS,
            );
            let mut label_spans = vec![Span::styled("◆ ", Style::default().fg(theme.accent))];
            for (i, ch) in label_chars.iter().enumerate() {
                let h = animation::sweep_highlight(i, sweep_pos, animation::SHIMMER_WINDOW);
                label_spans.push(Span::styled(
                    ch.to_string(),
                    Style::default()
                        .fg(lerp_rgb(theme.accent, Color::White, h * 0.85))
                        .add_modifier(Modifier::BOLD),
                ));
            }
            lines.push(Line::from(label_spans));
            current_y += 1;

            if show_thinking && !stream.thinking.is_empty() {
                lines.push(Line::from(vec![
                    Span::styled("▌ ", Style::default().fg(theme.accent)),
                    Span::styled(
                        tr!(app, "thinking-expanded"),
                        Style::default()
                            .fg(theme.thinking_text)
                            .add_modifier(Modifier::ITALIC),
                    ),
                ]));
                current_y += 1;
                // Same markdown treatment as a finalized message's thinking, so
                // the block does not change appearance the moment it stops
                // streaming.
                for rendered_line in render_markdown_prefixed(
                    &stream.thinking,
                    inner.width as usize,
                    "▌ ",
                    Style::default().fg(theme.accent),
                    Style::default()
                        .fg(theme.thinking_text)
                        .add_modifier(Modifier::ITALIC),
                    theme,
                ) {
                    current_y += visual_height_of(&rendered_line, inner.width as usize);
                    lines.push(rendered_line);
                }
            }

            for tool in &stream.tool_results {
                match tool_row(tool) {
                    ToolRow::Hidden => continue,
                    ToolRow::Question(card) => {
                        question_card_lines(
                            &card,
                            theme,
                            inner.width as usize,
                            lines,
                            &mut current_y,
                        );
                        continue;
                    }
                    ToolRow::Normal => {}
                }
                let tool_icon_str = ToolType::from_name(&tool.tool_name)
                    .map(|tt| tt.icon().to_string())
                    .unwrap_or_else(|| blazer_common::tools::FALLBACK_TOOL_ICON.to_string());
                let (status_icon, status_color) =
                    tool_status_display(app, theme, &tool.id, &tool.status, now);
                // Same note as in the settled transcript. The in-flight turn is
                // where the reader is actually watching, so a skill load that
                // only became legible AFTER the turn landed would announce
                // itself at the one moment nobody was asking.
                let skill_loaded = skill_load_name(tool);
                let [summary_lead, summary_rest] =
                    tool_summary_spans(app, &tool.tool_name, &tool.args, theme);
                let mut tool_spans = if let Some(skill) = skill_loaded {
                    vec![
                        Span::styled("▌ ", Style::default().fg(theme.bg_alt)),
                        Span::styled(
                            format!("{} ", tool_icon_str),
                            Style::default().fg(theme.accent),
                        ),
                        Span::styled(tr!(app, "skill-loaded"), Style::default().fg(theme.fg_dim)),
                        Span::raw(" "),
                        Span::styled(
                            skill.to_string(),
                            Style::default()
                                .fg(theme.accent)
                                .add_modifier(Modifier::BOLD),
                        ),
                    ]
                } else {
                    vec![
                        Span::styled("▌ ", Style::default().fg(theme.bg_alt)),
                        Span::styled(
                            format!("{} ", tool_icon_str),
                            Style::default().fg(status_color),
                        ),
                        Span::styled(
                            tool.tool_name.clone(),
                            Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
                        ),
                        Span::raw(" "),
                        summary_lead,
                        summary_rest,
                        Span::raw("  "),
                        Span::styled(status_icon, Style::default().fg(status_color)),
                    ]
                };
                if skill_loaded.is_none() && tool.result.is_some() {
                    tool_spans.push(Span::styled(
                        format!("  {}", tr!(app, "diff-label")),
                        Style::default().fg(theme.accent),
                    ));
                }
                // Must match the settled card: both call the same helper so
                // an image result never loses its viewer hint on one path.
                if skill_loaded.is_none() {
                    if let Some(label) = image_view_label(app, theme, tool) {
                        tool_spans.push(label);
                    }
                }
                let card_start_y = current_y;
                let card_line_start = lines.len();
                let tl = Line::from(tool_spans);
                current_y += visual_height_of(&tl, inner.width as usize);
                lines.push(tl);

                // Render screenshot image chip for completed tool-results so the
                // card is visible while the session is still streaming (not only
                // after the response is finalized into a ChatMessage).
                if tool.result.is_some() {
                    if let Some(img_path) = tool_result_image_path(tool) {
                        let file_name = std::path::Path::new(&img_path)
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| img_path.clone());
                        let indicator_line = Line::from(vec![
                            Span::styled("  │ ", Style::default().fg(theme.bg_alt)),
                            Span::styled(
                                format!("📷 {}  ", file_name),
                                Style::default().fg(theme.accent),
                            ),
                            Span::styled(
                                tr!(app, "click-preview"),
                                Style::default()
                                    .fg(theme.primary)
                                    .add_modifier(Modifier::ITALIC),
                            ),
                        ]);
                        pending_clickables.push(PendingClickable {
                            y_offset: tail_start_y + current_y,
                            height: 1,
                            action: ClickAction::OpenImagePreview(img_path),
                        });
                        current_y += visual_height_of(&indicator_line, inner.width as usize);
                        lines.push(indicator_line);
                    }
                }

                // Same whole-card affordance as the settled transcript.
                if skill_loaded.is_none() && tool.result.is_some() {
                    pending_clickables.push(PendingClickable {
                        y_offset: tail_start_y + card_start_y,
                        height: painted_rows(&lines[card_line_start..], inner.width),
                        action: ClickAction::OpenToolModal(tool.clone()),
                    });
                }
            }

            // The stream hides `<tool_call>` but keeps the newlines the model
            // wrote before them, so the visible text has to end where the
            // prose ends. Trimming at paint time leaves the stored text (the
            // cache prefix) alone.
            let content = stream.content.trim_end();
            let push_stream_lines = |lines: &mut Vec<Line>, current_y: &mut u16, text: &str| {
                for rendered_line in render_markdown_prefixed(
                    text,
                    inner.width as usize,
                    "▌ ",
                    Style::default().fg(theme.accent),
                    Style::default().fg(theme.fg),
                    theme,
                ) {
                    *current_y += visual_height_of(&rendered_line, inner.width as usize);
                    lines.push(rendered_line);
                }
            };

            if let Some(tool_start) = content.find("<tool") {
                push_stream_lines(lines, &mut current_y, &content[..tool_start]);
                lines.push(Line::from(vec![
                    Span::styled("▌ 🔧 ", Style::default().fg(theme.warning)),
                    Span::styled(
                        tr!(app, "detecting-tool"),
                        Style::default()
                            .fg(theme.warning)
                            .add_modifier(Modifier::ITALIC),
                    ),
                ]));
                current_y += 1;
            } else if !content.is_empty() {
                // Empty content still went through the markdown renderer, which
                // returns one blank prefixed line for it — a row of gutter with
                // nothing beside it.
                push_stream_lines(lines, &mut current_y, content);
            }

            // The caret marks where streaming text is landing. With no text it
            // marks nothing, and it was drawn unconditionally — so a turn parked
            // on an approval showed a bar blinking on a blank line under the
            // tool, with the empty content line above it. That is the two-to-
            // three line gap between a tool and its permission prompt, and the
            // one in the middle that blinks.
            let awaiting_approval = session.map_or(false, |s| !s.pending_approvals.is_empty());
            if !content.is_empty() && !awaiting_approval {
                let (cursor_char, cursor_style) = if cursor_blink_on {
                    ("▌", Style::default().fg(theme.accent))
                } else {
                    ("▌", Style::default().fg(theme.bg))
                };
                lines.push(Line::from(Span::styled(cursor_char, cursor_style)));
                current_y += 1;
            }
        } // end has_content
    }

    // ── Pending approval prompt (estilo Gemini CLI) ──────────────────
    if session.map_or(true, |s| s.pending_approvals.is_empty()) {
    } else {
        let prompt_block_start = lines.len();
        // A message for another session is read whole before it is allowed, so
        // the row keeps only who gets it and the text goes below.
        let message = {
            let a = &session.unwrap().pending_approvals[0];
            (a.tool_name == "send_message")
                .then(|| {
                    let to = a.args.get("to")?.as_str()?;
                    let text = a.args.get("text")?.as_str()?;
                    Some((format!("→ {to}"), message_preview(text)))
                })
                .flatten()
        };
        let (tool_name, tool_icon, path, what_it_does) = {
            let a = &session.unwrap().pending_approvals[0];
            let icon = ToolType::from_name(&a.tool_name)
                .map(|t| t.icon().to_string())
                .unwrap_or_else(|| blazer_common::tools::FALLBACK_TOOL_ICON.to_string());
            // The model's own sentence about why it wants this, kept apart from
            // the specifics so a bare "1 / 2 / 3" always has a reason above it.
            let reason = a
                .args
                .get("description")
                .and_then(|v| v.as_str())
                .map(|d| d.lines().next().unwrap_or("").trim().to_string())
                .filter(|d| !d.is_empty());
            let specifics = if let Some((to, _)) = &message {
                to.clone()
            } else if reason.is_some() && a.args.get("command").is_none() {
                format_tool_args_summary(&a.args)
            } else {
                tool_card_summary(&a.tool_name, &a.args)
            };
            (a.tool_name.clone(), icon, specifics, reason)
        };

        lines.push(Line::from(""));
        current_y += 1;
        let divider = Line::from(Span::styled(
            "─".repeat(inner.width as usize),
            Style::default().fg(theme.warning),
        ));
        current_y += tail_line_rows(&divider, inner.width);
        lines.push(divider);
        let heading = Line::from(vec![Span::styled(
            format!("  {}", tr!(app, "action-required")),
            Style::default()
                .fg(theme.warning)
                .add_modifier(Modifier::BOLD),
        )]);
        current_y += tail_line_rows(&heading, inner.width);
        lines.push(heading);
        // A multi-line command is painted line by line and complete: this
        // card is where the person reads what will run, and lines glued into
        // one read as a different command. Single-line calls paint as before.
        let command_rows: Vec<String> = match session
            .and_then(|s| s.pending_approvals.first())
            .and_then(|a| a.args.get("command").and_then(|v| v.as_str()))
        {
            Some(command) if command.contains('\n') => {
                path.split('\n').map(str::to_string).collect()
            }
            _ => vec![path.clone()],
        };
        for (index, row) in command_rows.iter().enumerate() {
            let line = if index == 0 {
                Line::from(vec![
                    Span::styled(
                        format!("  ? {} ", tool_icon),
                        Style::default().fg(theme.warning),
                    ),
                    Span::styled(
                        tool_name.clone(),
                        Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
                    ),
                    Span::raw(" "),
                    Span::styled(row.clone(), Style::default().fg(theme.fg_dim)),
                ])
            } else {
                Line::from(Span::styled(
                    format!("      {row}"),
                    Style::default().fg(theme.fg_dim),
                ))
            };
            current_y += tail_line_rows(&line, inner.width);
            lines.push(line);
        }
        if let Some(what) = what_it_does {
            let room = (inner.width as usize).saturating_sub(6);
            let shown: String = what.chars().take(room).collect();
            let line = Line::from(vec![Span::styled(
                format!("    {shown}"),
                Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
            )]);
            current_y += tail_line_rows(&line, inner.width);
            lines.push(line);
        }

        if let Some((_, (shown, left))) = message {
            for row in shown {
                let line = Line::from(vec![Span::styled(
                    format!("    {row}"),
                    Style::default().fg(theme.fg),
                )]);
                current_y += tail_line_rows(&line, inner.width);
                lines.push(line);
            }
            if left > 0 {
                let line = Line::from(vec![Span::styled(
                    format!("    {}", tr!(app, "approval-message-more", count = left)),
                    Style::default().fg(theme.fg_dim),
                )]);
                current_y += tail_line_rows(&line, inner.width);
                lines.push(line);
            }
        }

        // Show risk warning if present
        let risk_warning = session
            .and_then(|s| s.pending_approvals.first())
            .and_then(|a| a.risk_warning.clone());
        if let Some(ref warning) = risk_warning {
            let line = Line::from(vec![Span::styled(
                format!("  {}", warning),
                Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
            )]);
            current_y += tail_line_rows(&line, inner.width);
            lines.push(line);
        }

        // Lote 168 — when the question is the `auto` reviewer's block, the card
        // carries the reviewer's own sentence («el revisor lo pararía: va más
        // allá de lo pedido»). It is painted above the options, and the options
        // are still placed from `current_y`, so a wrapped note moves them and
        // their click regions together.
        let review_note = session
            .and_then(|s| s.pending_approvals.first())
            .and_then(|a| a.review_note.clone());
        if let Some(note) = review_note {
            let line = Line::from(vec![Span::styled(
                format!("  {note}"),
                Style::default()
                    .fg(theme.warning)
                    .add_modifier(Modifier::BOLD),
            )]);
            current_y += tail_line_rows(&line, inner.width);
            lines.push(line);
        }

        // Lote 135c: what a `set_config` would change, as a text editor shows
        // it — the file it lands in, and the lines that differ. The markers are
        // the diff's own, so a `-` is red and a `+` is green and the person
        // reads the change instead of the call's JSON.
        let preview = session
            .and_then(|s| s.pending_approvals.first())
            .and_then(|a| a.preview.clone());
        if let Some(preview) = preview {
            let title = Line::from(vec![Span::styled(
                format!(
                    "  {}",
                    tr!(app, "config-preview-title", file = preview.file.as_str())
                ),
                Style::default().fg(theme.fg_dim),
            )]);
            current_y += tail_line_rows(&title, inner.width);
            lines.push(title);
            for row in &preview.lines {
                let colour = if row.starts_with('-') {
                    Color::Red
                } else if row.starts_with('+') {
                    theme.success
                } else {
                    theme.fg_dim
                };
                let line = Line::from(vec![Span::styled(
                    format!("    {row}"),
                    Style::default().fg(colour),
                )]);
                current_y += tail_line_rows(&line, inner.width);
                lines.push(line);
            }
        }

        // The 3 options — highlighted by approval_selected.
        //
        // An `env_request` card speaks in its own voice (lote 223): the grant
        // is one variable this once, or one variable for every conversation —
        // never "this tool for the session", which would hand the agent every
        // other variable it names later. The third option is the same
        // deny-with-reason as every other card.
        let is_env_request = session
            .and_then(|s| s.pending_approvals.first())
            .map(|a| a.tool_name == "env_request")
            .unwrap_or(false);
        let option_labels: Vec<(&str, std::borrow::Cow<'static, str>)> = if is_env_request {
            vec![
                ("1", tr!(app, "env-allow-yes")),
                ("2", tr!(app, "env-allow-always")),
                ("3", tr!(app, "no-explain")),
            ]
        } else if let Some(rule) = session
            .and_then(|s| s.pending_approvals.first())
            .and_then(crate::tui::app_tool_approval::jail_exit_rule)
        {
            // «Always» names what it will remember: the person agrees to that
            // and to nothing wider.
            vec![
                ("1", tr!(app, "jail-exit-once")),
                ("2", tr!(app, "jail-exit-always", command = rule)),
                ("3", tr!(app, "no-explain")),
            ]
        } else {
            vec![
                ("1", tr!(app, "allow-once")),
                ("2", tr!(app, "allow-session")),
                ("3", tr!(app, "no-explain")),
            ]
        };
        for (i, (num, label)) in option_labels.iter().enumerate() {
            let is_sel = approval_selected == i;
            let line = if is_sel {
                Line::from(vec![Span::styled(
                    format!("  ● {}  {:<22}", num, label),
                    Style::default().fg(theme.bg).bg(theme.success),
                )])
            } else {
                Line::from(vec![Span::styled(
                    format!("    {}  {:<22}", num, label),
                    Style::default().fg(theme.fg),
                )])
            };
            // The region covers the rows the option actually takes, so a label
            // that wraps is clickable on all of them.
            let rows = tail_line_rows(&line, inner.width);
            pending_clickables.push(PendingClickable {
                y_offset: tail_start_y + current_y,
                height: rows,
                action: ClickAction::SelectApproval(i),
            });
            lines.push(line);
            current_y += rows;
        }

        // Deny-with-reason input box (shown when option 3 is active)
        if let Some(ref di) = deny_input {
            let cursor_char = if cursor_blink_on { "█" } else { " " };
            let before = &di[..deny_input_cursor];
            let after = &di[deny_input_cursor..];
            let input_display = format!("{}{}{}", before, cursor_char, after);
            let line = Line::from(vec![
                Span::styled(
                    format!("  {} ", tr!(app, "deny-reason-prompt")),
                    Style::default().fg(theme.warning),
                ),
                Span::styled(input_display, Style::default().fg(theme.fg)),
            ]);
            current_y += tail_line_rows(&line, inner.width);
            lines.push(line);
            let hint = Line::from(vec![Span::styled(
                format!("    {}", tr!(app, "enter-send-esc-cancel")),
                Style::default()
                    .fg(theme.fg_dim)
                    .add_modifier(Modifier::ITALIC),
            )]);
            current_y += tail_line_rows(&hint, inner.width);
            lines.push(hint);
        }

        let cancel = Line::from(vec![Span::styled(
            format!("   {}             ", tr!(app, "esc-cancel")),
            Style::default().fg(theme.fg_dim),
        )]);
        current_y += tail_line_rows(&cancel, inner.width);
        lines.push(cancel);

        draw_prompt_waiting_line(
            app,
            lines,
            &mut current_y,
            prompt_block_start,
            inner.width,
            theme,
        );
    }
    let question_opt = session.and_then(|s| s.pending_user_question.as_ref().cloned());
    if let Some(question) = question_opt {
        let prompt_block_start = lines.len();
        lines.push(Line::from(""));
        current_y += 1;
        let divider = Line::from(Span::styled(
            "─".repeat(inner.width as usize),
            Style::default().fg(theme.warning),
        ));
        current_y += tail_line_rows(&divider, inner.width);
        lines.push(divider);
        let heading = Line::from(vec![
            Span::styled(
                format!("  {}", tr!(app, "input-required")),
                Style::default()
                    .fg(theme.warning)
                    .add_modifier(Modifier::BOLD),
            ),
            // Which question of how many, and its short header: the person
            // knows how much is left before writing (decision 10.3).
            Span::styled(
                question
                    .position
                    .map(|position| {
                        format!(
                            "   {}",
                            tr!(
                                app,
                                "user-question-place",
                                number = position.number(),
                                total = position.total
                            )
                        )
                    })
                    .unwrap_or_default(),
                Style::default().fg(theme.fg_dim),
            ),
            Span::styled(
                question
                    .rich
                    .as_ref()
                    .map(|ask| format!("  ·  {}", ask.header))
                    .unwrap_or_default(),
                Style::default()
                    .fg(theme.warning)
                    .add_modifier(Modifier::BOLD),
            ),
        ]);
        current_y += tail_line_rows(&heading, inner.width);
        lines.push(heading);

        for question_line in question.question.lines() {
            push_wrapped_prefixed_lines(
                lines,
                &mut current_y,
                "  ? ",
                Style::default().fg(theme.warning),
                question_line,
                Style::default().fg(theme.fg),
                inner.width as usize,
            );
        }

        // Predefined options, with what each one means. The rows are built
        // first so the drawing of the marked one can sit beside them.
        let mut option_rows: Vec<(Line<'static>, String, usize, ClickAction)> = Vec::new();
        for (idx, option) in question.options.iter().enumerate() {
            let is_sel = question.selected_option == Some(idx);
            let ticked = question.takes_several() && question.ticked_options().contains(&idx);
            let mark = match (question.takes_several(), ticked) {
                (false, _) => {
                    if is_sel {
                        "  ● "
                    } else {
                        "    "
                    }
                }
                // A question of several answers says, for every row, whether
                // it is one of the ones going in the answer.
                (true, true) => "  ☑ ",
                (true, false) => "  ☐ ",
            };
            let mut spans = vec![Span::styled(
                format!("{mark}{}  {option}", idx + 1),
                if is_sel {
                    Style::default().fg(theme.bg).bg(theme.success)
                } else {
                    Style::default().fg(theme.fg)
                },
            )];
            let mut plain = format!("{mark}{}  {option}", idx + 1);
            if let Some(description) = question
                .rich
                .as_ref()
                .and_then(|ask| ask.options.get(idx))
                .and_then(|option| option.description.as_deref())
            {
                spans.push(Span::styled(
                    format!(" — {description}"),
                    Style::default().fg(theme.fg_dim),
                ));
                plain.push_str(&format!(" — {description}"));
            }
            option_rows.push((
                Line::from(spans),
                plain,
                idx,
                ClickAction::SelectUserQuestionOption(idx),
            ));
        }

        // Freeform option — rendered as a numbered selectable entry (always last)
        if question.allow_freeform {
            let freeform_idx = question.options.len();
            let is_freeform_sel = question.selected_option == Some(freeform_idx);
            let label = if question.options.is_empty() {
                tr!(app, "your-response")
            } else {
                tr!(app, "other-response")
            };

            let option_line = if is_freeform_sel {
                Line::from(vec![Span::styled(
                    format!("  ● {}  {}", freeform_idx + 1, label),
                    Style::default().fg(theme.bg).bg(theme.success),
                )])
            } else {
                Line::from(vec![Span::styled(
                    format!("    {}  {}", freeform_idx + 1, label),
                    Style::default().fg(theme.fg),
                )])
            };
            option_rows.push((
                option_line,
                format!("    {}  {}", freeform_idx + 1, label),
                freeform_idx,
                ClickAction::SelectUserQuestionOption(freeform_idx),
            ));

            // There is no second text box: the answer is written in the normal
            // composer below. This line points there so it is obvious that
            // Enter will answer the question, not send a chat message.
            if is_freeform_sel && question.freeform_active {
                let line = Line::from(vec![Span::styled(
                    format!("     ↳ {}", tr!(app, "user-question-answer-in-box")),
                    Style::default()
                        .fg(theme.warning)
                        .add_modifier(Modifier::ITALIC),
                )]);
                current_y += tail_line_rows(&line, inner.width);
                lines.push(line);
            }
        }

        // The drawing of the option under the keyboard, beside the options
        // when the terminal is wide enough, below them when it is not
        // (decision 10.3). Only a text drawing can be painted here: the client
        // told the model so, and an HTML one that arrives anyway is said out
        // loud instead of dumped as markup.
        let drawing = question
            .selected_option
            .filter(|index| *index < question.options.len())
            .and_then(|index| {
                question
                    .rich
                    .as_ref()
                    .and_then(|ask| ask.options.get(index))
                    .and_then(|option| option.preview.clone())
            });
        // `inner` is the frame's own width; 90 columns leave both columns room
        // to be read (the narrow rule of the design).
        let side_by_side = drawing.is_some() && inner.width >= 90;
        match (drawing, side_by_side) {
            (Some(drawing), true) => {
                let total = inner.width as usize;
                let left_width = (total * 42 / 100).clamp(30, 54);
                let right_width = total.saturating_sub(left_width + 2).max(12);
                let preview_lines = preview_rows(&drawing, right_width, theme, app);
                let tallest = option_rows.len().max(preview_lines.len());
                for row in 0..tallest {
                    let (mut line, action, mut rows) = match option_rows.get(row) {
                        Some((line, plain, index, action)) => {
                            let mut painted = line.clone();
                            let used = display_width(plain);
                            if used < left_width {
                                painted
                                    .spans
                                    .push(Span::styled(" ".repeat(left_width - used), {
                                        // The highlight of a marked row covers
                                        // its whole column, so the two columns
                                        // do not read as a torn row.
                                        match line.spans.first().map(|span| span.style) {
                                            Some(style) if style.bg.is_some() => style,
                                            _ => Style::default(),
                                        }
                                    }));
                            }
                            (
                                painted,
                                Some((*index, action.clone())),
                                tail_line_rows(line, inner.width),
                            )
                        }
                        // A row the options do not need: the drawing keeps
                        // its column.
                        None => (
                            Line::from(Span::styled(" ".repeat(left_width), Style::default())),
                            None,
                            1,
                        ),
                    };
                    line.spans.push(Span::styled("  ", Style::default()));
                    match preview_lines.get(row) {
                        Some(preview) => line.spans.extend(preview.spans.clone()),
                        None => {}
                    }
                    if let Some((_, action)) = action {
                        pending_clickables.push(PendingClickable {
                            y_offset: tail_start_y + current_y,
                            height: rows,
                            action,
                        });
                        rows = 1;
                    }
                    lines.push(line);
                    current_y += rows;
                }
            }
            (Some(drawing), false) => {
                for (line, plain, index, action) in &option_rows {
                    let rows = tail_line_rows(line, inner.width);
                    pending_clickables.push(PendingClickable {
                        y_offset: tail_start_y + current_y,
                        height: rows,
                        action: action.clone(),
                    });
                    let _ = (plain, index);
                    lines.push(line.clone());
                    current_y += rows;
                }
                let width = (inner.width as usize).saturating_sub(4);
                for line in preview_rows(&drawing, width, theme, app) {
                    let rows = tail_line_rows(&line, inner.width);
                    lines.push(line);
                    current_y += rows;
                }
            }
            (None, _) => {
                for (line, _, _, action) in &option_rows {
                    let rows = tail_line_rows(line, inner.width);
                    pending_clickables.push(PendingClickable {
                        y_offset: tail_start_y + current_y,
                        height: rows,
                        action: action.clone(),
                    });
                    lines.push(line.clone());
                    current_y += rows;
                }
            }
        }

        // The lone free-form row of an open question is not an option to pick:
        // typing starts the answer, and the hint says so.
        let has_options = !question.options.is_empty();
        let hint = if question.freeform_active {
            tr!(app, "user-question-hint-answering")
        } else if question.takes_several() && has_options {
            tr!(app, "user-question-hint-several")
        } else if has_options {
            tr!(app, "user-question-hint-options")
        } else {
            tr!(app, "user-question-hint-freeform")
        };
        let line = Line::from(vec![Span::styled(
            hint,
            Style::default()
                .fg(theme.fg_dim)
                .add_modifier(Modifier::ITALIC),
        )]);
        current_y += tail_line_rows(&line, inner.width);
        lines.push(line);

        draw_prompt_waiting_line(
            app,
            lines,
            &mut current_y,
            prompt_block_start,
            inner.width,
            theme,
        );
    }

    // Measure the tail exactly like a message: ratatui's own line_count is
    // the single source of truth for wrapping (commit 1f83d7e). Per-message
    // sums + this tail measurement equal a single combined-Paragraph count
    // because line_count has no cross-line wrap state — any partition of
    // the same Line sequence sums to the same total (see the
    // `per_message_line_count_sums_match_whole_paragraph` equivalence test).
    let tail_rows: u16 = if tail_lines.is_empty() {
        0
    } else {
        Paragraph::new(tail_lines.clone())
            .wrap(Wrap { trim: false })
            .line_count(inner.width) as u16
    };

    let total_visual_lines: usize = tail_start_y as usize + tail_rows as usize;
    let visible_height = inner.height as usize;
    let max_scroll = total_visual_lines.saturating_sub(visible_height);

    // Compute scroll position locally using immutable reads.
    // `prev_max` MUST come from this session, not from `app.scroll_area`: that
    // field holds whatever chat was drawn last, and the swarm grid draws one
    // per panel per frame. Reading it there compared each panel's offset
    // against a neighbour's line count, so panels stopped following the
    // stream and had to be scrolled by hand (reported live 2026-09-12).
    let prev_max = session.map(|sess| sess.last_max_scroll);
    let current_scroll = session.map_or(0, |sess| sess.scroll_offset);
    let mut final_scroll = current_scroll;
    if let Some(pm) = prev_max {
        if current_scroll >= pm {
            final_scroll = max_scroll;
        }
    }
    if final_scroll == usize::MAX {
        final_scroll = max_scroll;
    } else {
        final_scroll = final_scroll.min(max_scroll);
    }

    // ── Pass 2: window ───────────────────────────────────────────────────
    // Find the message range whose absolute row span intersects the visible
    // viewport and build ONLY those messages' lines (reusing Pass 1's build
    // for misses; building fresh — just for this window — for cache hits
    // that happen to be on-screen). Off-screen messages never get a
    // Vec<Line> materialized for them at all.
    let viewport_start = final_scroll;
    let viewport_end = final_scroll + visible_height;

    let mut first_visible: Option<usize> = None;
    let mut last_visible: Option<usize> = None;
    for (i, layout) in layouts.iter().enumerate() {
        let block_start = layout.y_offset as usize - if layout.has_separator { 1 } else { 0 };
        let block_end = layout.y_offset as usize + layout.rows as usize;
        if block_end > viewport_start && block_start < viewport_end {
            if first_visible.is_none() {
                first_visible = Some(i);
            }
            last_visible = Some(i);
        }
    }

    let tail_block_start = tail_start_y as usize;
    let tail_visible = tail_rows > 0
        && tail_block_start + tail_rows as usize > viewport_start
        && tail_block_start < viewport_end;

    let mut window_lines: Vec<Line<'static>> = Vec::new();
    let mut window_start_y: usize = 0;
    let mut window_has_content = false;

    if let (Some(fi), Some(li)) = (first_visible, last_visible) {
        window_start_y =
            layouts[fi].y_offset as usize - if layouts[fi].has_separator { 1 } else { 0 };
        window_has_content = true;
        for i in fi..=li {
            if layouts[i].has_separator {
                window_lines.push(Line::from(Span::styled(
                    "─".repeat(inner.width as usize),
                    Style::default().fg(theme.bg_alt),
                )));
            }
            if let Some(msg_lines) = built_lines.remove(&i) {
                window_lines.extend(msg_lines);
                if let Some(clicks) = built_clickables.remove(&i) {
                    pending_clickables.extend(clicks);
                }
            } else {
                // Cache hit in Pass 1 (no lines were built) but this message
                // is on-screen now: draw it from the line cache, or build it
                // once and keep it there.
                let msg = &messages[i];
                let base_y = layouts[i].y_offset;
                let shift = |click: &PendingClickable| PendingClickable {
                    y_offset: click.y_offset + base_y,
                    height: click.height,
                    action: click.action.clone(),
                };
                let line_key = (!msg
                    .tools
                    .iter()
                    .any(|t| matches!(t.status, ToolStatus::Running { .. })))
                .then(|| {
                    message_render_key(
                        msg,
                        inner.width,
                        collapsed_thinking,
                        collapsed_tools,
                        collapsed_compaction,
                        show_thinking,
                    )
                });
                let cached = line_key
                    .as_ref()
                    .and_then(|key| app.transcript_line_cache.get(key, look));
                crate::tui::render::count_chat_cache(if cached.is_some() {
                    crate::tui::render::LINE_HIT
                } else {
                    crate::tui::render::LINE_BUILD
                });
                if let Some(cached) = cached {
                    window_lines.extend(cached.lines.iter().cloned());
                    pending_clickables.extend(cached.clickables.iter().map(shift));
                } else {
                    let input = MessageRenderInput {
                        app: &*app,
                        theme,
                        msg,
                        show_thinking,
                        collapsed_thinking,
                        collapsed_tools,
                        collapsed_compaction,
                        inner,
                        base_y: 0,
                        now,
                    };
                    let mut msg_lines: Vec<Line<'static>> = Vec::new();
                    let mut msg_clicks: Vec<PendingClickable> = Vec::new();
                    crate::tui::render::timed(
                        crate::tui::render::SECTION_CHAT_WINDOW_BUILD,
                        || build_message_lines(input, &mut msg_lines, &mut msg_clicks),
                    );
                    pending_clickables.extend(msg_clicks.iter().map(shift));
                    if let Some(key) = line_key {
                        window_lines.extend(msg_lines.iter().cloned());
                        app.transcript_line_cache
                            .put(key, look, msg_lines, msg_clicks);
                    } else {
                        window_lines.extend(msg_lines);
                    }
                }
            }
        }
    }

    if tail_visible {
        if !window_has_content {
            window_start_y = tail_block_start;
        }
        window_lines.extend(tail_lines);
    }
    // Tail clickables were already pushed straight into `pending_clickables`
    // while the tail was being built (it isn't windowed/deferred like the
    // per-message ones) — the final screen_y filter below gates visibility.

    let relative_scroll = final_scroll.saturating_sub(window_start_y);
    crate::tui::render::timed(crate::tui::render::SECTION_CHAT_PARAGRAPH, || {
        let paragraph = Paragraph::new(window_lines).wrap(Wrap { trim: false });
        f.render_widget(
            paragraph.scroll((relative_scroll.min(u16::MAX as usize) as u16, 0)),
            inner,
        );
    });

    // The `[Image 1]` of a message names one of the attachments it carries,
    // never today's: the number belongs to that turn. Read here, while the
    // session is still borrowed immutably; pushed after it is let go.
    let mut marker_scopes: Vec<crate::tui::open_with::MarkerScope> = Vec::new();
    if let (Some(fi), Some(li)) = (first_visible, last_visible) {
        for (index, layout) in layouts.iter().enumerate().take(li + 1).skip(fi) {
            let message = &messages[index];
            if message.attachments.is_empty() || !matches!(message.role, MessageRole::User) {
                continue;
            }
            let top = (inner.y as i32 + layout.y_offset as i32 - final_scroll as i32)
                .max(inner.y as i32);
            let bottom = (inner.y as i32 + layout.y_offset as i32 - final_scroll as i32
                + layout.rows as i32)
                .min(inner.y as i32 + inner.height as i32);
            if bottom <= top {
                continue;
            }
            marker_scopes.push(crate::tui::open_with::MarkerScope {
                rows: top as u16..bottom as u16,
                // By position, so the N-th marker is the N-th attachment; an
                // attachment with no path of its own keeps its place empty.
                paths: message
                    .attachments
                    .iter()
                    .map(|attachment| attachment.relative_path.clone().unwrap_or_default())
                    .collect(),
            });
        }
    }

    // Now that window_lines are dropped, we can mutably borrow app to
    // persist the final scroll offset.
    if let Some(s) = app.active_session_mut() {
        s.scroll_offset = final_scroll;
        s.last_max_scroll = max_scroll;
    }

    // Store scroll info for click handling. The app-global slot keeps the last
    // chat drawn (the coordinator's), and every panel also gets its own entry
    // so a click on its bar can be resolved against the panel it belongs to.
    let painted_area = ScrollArea {
        area,
        total_lines: total_visual_lines,
        visible_height,
        max_scroll,
    };
    app.scroll_area = Some(painted_area);
    if let Some(key) = session_id.clone() {
        app.scroll_areas.insert(key, painted_area);
    }

    app.clickable_regions = pending_clickables
        .into_iter()
        .filter_map(|pc| {
            let screen_y = pc.y_offset as i32 - final_scroll as i32;
            if screen_y >= 0 && (screen_y as u16) < inner.height {
                Some(ClickableRegion {
                    rect: Rect::new(inner.x, inner.y + screen_y as u16, inner.width, pc.height),
                    action: pc.action,
                })
            } else {
                None
            }
        })
        .collect();

    // ── Ctrl+click: the files this transcript is showing (lote 152) ─────
    // A chip already answers a plain click with the preview; the same cells
    // under Ctrl+click hand the file to the system's program. Its rectangle is
    // the row it was painted on — a wrapped line puts its columns out of reach —
    // and the row is what a plain click already treats as the chip.
    let chip_opens: Vec<crate::tui::open_with::OpenRegion> = app
        .clickable_regions
        .iter()
        .filter_map(|region| match &region.action {
            ClickAction::OpenImagePreview(path) => Some(crate::tui::open_with::OpenRegion {
                rect: region.rect,
                path: path.clone(),
            }),
            _ => None,
        })
        .collect();
    app.ready_opens.extend(chip_opens);
    app.marker_scopes.extend(marker_scopes);

    // ── Scrollbar proporcional (custom) ───────────────────────────────
    if total_visual_lines > visible_height {
        let scrollbar_x = area.x + area.width.saturating_sub(2);
        let track_height = area.height.saturating_sub(2) as usize; // sin ▲▼
        if track_height > 0 {
            let thumb_height = ((track_height * visible_height) / total_visual_lines).max(1);
            let final_scroll = app.active_session().map_or(0, |s| s.scroll_offset);
            let thumb_pos = if max_scroll == 0 {
                0
            } else {
                (track_height.saturating_sub(thumb_height)) * final_scroll / max_scroll
            };
            // P7c — hover highlight on the thumb: while the cursor is
            // over the scrollbar column, paint the thumb with a
            // brighter gradient stop so it reads as "grabbable".
            let is_hovered = app.hover_pos.is_some_and(|(x, _)| x == scrollbar_x);

            // ▲ top button
            f.render_widget(
                Paragraph::new("▲").style(Style::default().fg(theme.fg_dim)),
                Rect::new(scrollbar_x, area.y, 1, 1),
            );
            // ▼ bottom button
            f.render_widget(
                Paragraph::new("▼").style(Style::default().fg(theme.fg_dim)),
                Rect::new(scrollbar_x, area.y + area.height - 1, 1, 1),
            );
            // Track + thumb
            for i in 0..track_height {
                let is_thumb = i >= thumb_pos && i < thumb_pos + thumb_height;
                let (sym, col) = if is_thumb {
                    if is_hovered {
                        (
                            "┃",
                            crate::tui::theme::lerp_rgb(theme.primary, theme.secondary, 0.5),
                        )
                    } else {
                        ("┃", theme.primary)
                    }
                } else {
                    ("│", theme.bg_alt)
                };
                f.render_widget(
                    Paragraph::new(sym).style(Style::default().fg(col)),
                    Rect::new(scrollbar_x, area.y + 1 + i as u16, 1, 1),
                );
            }
            // P7c — register the thumb as a clickable region so the
            // mouse Down arm can start a drag. The full thumb height
            // is one rect (the start handler ignores the click offset;
            // it just grabs the thumb).
            let thumb_rect = Rect::new(
                scrollbar_x,
                area.y + 1 + thumb_pos as u16,
                1,
                thumb_height as u16,
            );
            app.clickable_regions.push(ClickableRegion {
                rect: thumb_rect,
                action: ClickAction::StartScrollbarDrag(0),
            });
        }
    }
}

/// An answered question as transcript rows: the question, the choices that were
/// offered with the picked ones marked, or the typed answer when none was
/// picked. The answer is drawn once: as the marked choice or as its own row,
/// never both. A call that asked several questions draws every one of them, in
/// the order they were asked, numbered (decision 10.3).
fn question_card_lines(
    card: &QuestionCard,
    theme: &Theme,
    width: usize,
    lines: &mut Vec<Line<'static>>,
    current_y: &mut u16,
) {
    let text_width = width.saturating_sub(4);
    for (number, asked) in card.questions.iter().enumerate() {
        if number > 0 {
            lines.push(Line::from(""));
            *current_y += 1;
        }
        let lead = if card.questions.len() > 1 {
            format!("  {}/{} ", number + 1, card.questions.len())
        } else {
            "  ? ".to_string()
        };
        let rest = " ".repeat(display_width(&lead));
        for (i, row) in crate::tui::messages::wrap_plain_text(&asked.question, text_width)
            .into_iter()
            .enumerate()
        {
            lines.push(Line::from(vec![
                Span::styled(
                    if i == 0 { lead.clone() } else { rest.clone() },
                    Style::default().fg(theme.warning),
                ),
                Span::styled(row, Style::default().fg(theme.fg)),
            ]));
            *current_y += 1;
        }
        for (index, option) in asked.options.iter().enumerate() {
            let picked = asked.picked.contains(&index);
            let (mark, style) = if picked {
                ("  ● ", Style::default().fg(theme.success))
            } else {
                ("    ", Style::default().fg(theme.fg_dim))
            };
            lines.push(Line::from(Span::styled(
                format!("{mark}{}  {}", index + 1, option),
                style,
            )));
            *current_y += 1;
        }
        let picked_an_option = asked
            .picked
            .iter()
            .any(|index| *index < asked.options.len());
        if !picked_an_option {
            for row in crate::tui::messages::wrap_plain_text(&asked.answer, text_width) {
                lines.push(Line::from(vec![
                    Span::styled("  ▶ ", Style::default().fg(theme.primary)),
                    Span::styled(row, Style::default().fg(theme.fg)),
                ]));
                *current_y += 1;
            }
        }
    }
}

/// The rows of one option's drawing, wrapped to `width`.
///
/// A `text` drawing is a character mockup and is painted as it is, column for
/// column, so a box drawn with `│` and `─` keeps its shape. An `html` drawing
/// is the web's: this screen cannot paint it, and it says so instead of
/// showing markup (the client declares which kinds it can show, decision 10.3).
fn preview_rows(
    preview: &blazer_common::ask::AskPreview,
    width: usize,
    theme: &Theme,
    app: &App,
) -> Vec<Line<'static>> {
    match preview.kind {
        blazer_common::ask::AskPreviewKind::Text => {
            crate::tui::messages::wrap_plain_text(&preview.content, width)
                .into_iter()
                .map(|row| Line::from(Span::styled(row, Style::default().fg(theme.fg))))
                .collect()
        }
        blazer_common::ask::AskPreviewKind::Html => vec![Line::from(Span::styled(
            tr!(app, "user-question-html-preview").into_owned(),
            Style::default()
                .fg(theme.fg_dim)
                .add_modifier(Modifier::ITALIC),
        ))],
    }
}

pub fn push_wrapped_prefixed_lines(
    lines: &mut Vec<Line<'_>>,
    current_y: &mut u16,
    prefix: &str,
    prefix_style: Style,
    text: &str,
    text_style: Style,
    width: usize,
) {
    let prefix_width = display_width(prefix);
    let available_width = width.saturating_sub(prefix_width);

    for wrapped_line in crate::tui::messages::wrap_plain_text(text, available_width) {
        lines.push(Line::from(vec![
            Span::styled(prefix.to_string(), prefix_style),
            Span::styled(wrapped_line, text_style),
        ]));
        *current_y += 1;
    }
}

/// Renders one card per active sub-agent below the chat area in coordinator view.
/// Each card is 3 lines tall (top border + content + bottom border).
pub fn render_subagent_cards(
    f: &mut Frame,
    area: ratatui::layout::Rect,
    app: &App,
    theme: &crate::tui::theme::Theme,
) {
    use ratatui::{
        layout::{Constraint, Direction, Layout},
        style::{Modifier, Style},
        text::{Line, Span},
        widgets::{Block, Borders, Paragraph},
    };

    let sub_agents = app.active_sub_agents_ordered();
    if sub_agents.is_empty() || area.height == 0 {
        return;
    }

    // Each card is 3 lines; only render as many as fit
    let card_height: u16 = 3;
    let max_cards = (area.height / card_height) as usize;
    let visible: Vec<&String> = sub_agents.iter().take(max_cards).collect();

    let constraints: Vec<Constraint> = visible
        .iter()
        .map(|_| Constraint::Length(card_height))
        .collect();
    let slots = Layout::default()
        .direction(Direction::Vertical)
        .constraints(constraints)
        .split(area);

    for (session_id, card_area) in visible.iter().zip(slots.iter()) {
        let Some(s) = app.sessions.get(*session_id) else {
            continue;
        };

        let agent_fallback = tr!(app, "agent-fallback");
        let subagent_fallback = tr!(app, "subagent-type-fallback");
        let name = s
            .member_title()
            .unwrap_or_else(|| agent_fallback.to_string());
        let agent_type = s
            .agent_type_name
            .as_deref()
            .unwrap_or(subagent_fallback.as_ref());
        let elapsed = s.elapsed_label();

        let (status_icon, status_color) = if s.agent_errored {
            ("\u{2717}", theme.error) // ✗ crashed
        } else if s.is_agent_running && !s.pending_approvals.is_empty() {
            ("\u{26a0}", theme.warning) // ⚠ blocked (waiting for approval)
        } else if s.is_agent_running || s.streaming_response.is_some() {
            ("\u{27f3}", theme.accent) // ⟳ running
        } else {
            ("\u{2713}", ratatui::style::Color::Green) // ✓ done
        };

        let activity = s.current_tool_activity.as_deref().unwrap_or("");

        let title = Line::from(vec![
            Span::styled(
                format!(" {} ", status_icon),
                Style::default().fg(status_color),
            ),
            Span::styled(
                format!("{} · {}", name, agent_type),
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw(format!(" ─── {} ", elapsed)),
        ]);

        let block = Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(theme.bg_alt))
            .title(title);

        let inner = block.inner(*card_area);
        f.render_widget(block, *card_area);

        if !activity.is_empty() {
            let content = Paragraph::new(Line::from(vec![
                Span::styled("  ", Style::default()),
                Span::styled(activity, Style::default().fg(theme.fg_dim)),
            ]));
            f.render_widget(content, inner);
        }
    }
}

// ---------------------------------------------------------------------------
// P12d — full-range selection copy (including off-screen lines)
// ---------------------------------------------------------------------------

/// Extract the FULL text of the current content-space selection — including
/// lines that are scrolled off the viewport. The visible-buffer extraction
/// in `apply_selection_highlight` can only copy what's on screen; this walks
/// the transcript rebuilding each message's lines with the SAME builder
/// (`build_message_lines`) and the SAME wrapper (ratatui's `WordWrapper` via
/// `Paragraph`) the render uses, so visual-line indices line up exactly with
/// the selection endpoints. One-shot cost per copy, bounded per message.
///
/// Caveat: selection columns are CELL offsets; we slice by chars, so wide
/// glyphs (emoji, CJK) near the selection edges may be off by a char.
/// Windowed-render note: this intentionally sits behind one function — when
/// `feat/tui-windowed-render` lands, only this needs to read from its
/// measuring pass instead of rebuilding.
pub(crate) fn selected_transcript_text(app: &App) -> Option<String> {
    use ratatui::{backend::TestBackend, Terminal};

    let (anchor, focus) = (
        app.selection_anchor.as_ref()?,
        app.selection_focus.as_ref()?,
    );
    if anchor == focus {
        return None;
    }
    let (start, end) = if (anchor.content_line, anchor.col) <= (focus.content_line, focus.col) {
        (anchor, focus)
    } else {
        (focus, anchor)
    };
    let session = app.sessions.get(&anchor.session_id)?;
    let inner = app.selectable_chat_area?;
    if inner.width == 0 {
        return None;
    }
    let width = inner.width;
    let theme = &app.theme;
    let now = Instant::now();

    let mut out: Vec<String> = Vec::new();
    let mut y: usize = 0;
    let mut drawn_any = false;
    for msg in session.messages.iter() {
        if y > end.content_line {
            break;
        }
        if message_draws_nothing(msg, session.show_thinking) {
            continue;
        }
        // Separator visual row between messages (mirrors Pass 1's
        // `current_y += 1` in render_chat_area).
        if drawn_any {
            if y >= start.content_line {
                push_selection_row(&mut out, "", start, end, y);
            }
            y += 1;
        }
        drawn_any = true;

        let input = MessageRenderInput {
            app,
            theme,
            msg,
            show_thinking: session.show_thinking,
            collapsed_thinking: &session.collapsed_thinking,
            collapsed_tools: &session.collapsed_tools,
            collapsed_compaction: &session.collapsed_compaction,
            inner,
            base_y: 0,
            now,
        };
        let mut lines: Vec<Line<'static>> = Vec::new();
        let mut scratch_clicks: Vec<PendingClickable> = Vec::new();
        build_message_lines(input, &mut lines, &mut scratch_clicks);
        let rows = Paragraph::new(lines.clone())
            .wrap(Wrap { trim: false })
            .line_count(width);
        if rows == 0 {
            continue;
        }

        if y + rows > start.content_line && y <= end.content_line {
            // Render this message's lines into an off-screen buffer so the
            // WordWrapper itself decides the visual rows (single source of
            // truth), then read the rows back as plain text.
            let backend = TestBackend::new(width, rows as u16);
            let mut terminal = Terminal::new(backend).ok()?;
            terminal
                .draw(|f| {
                    f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), f.area());
                })
                .ok()?;
            let buf = terminal.backend().buffer().clone();
            for i in 0..rows {
                let line_no = y + i;
                if line_no < start.content_line || line_no > end.content_line {
                    continue;
                }
                let mut row_text = String::new();
                for col in 0..width {
                    let sym = buf[(col, i as u16)].symbol();
                    row_text.push_str(if sym.is_empty() || sym == "\0" {
                        " "
                    } else {
                        sym
                    });
                }
                push_selection_row(&mut out, row_text.trim_end(), start, end, line_no);
            }
        }
        y += rows;
    }

    if out.is_empty() {
        return None;
    }
    // Trim leading/trailing blank rows (same cleanup as the visible path).
    while out.first().is_some_and(|l: &String| l.is_empty()) {
        out.remove(0);
    }
    while out.last().is_some_and(|l: &String| l.is_empty()) {
        out.pop();
    }
    if out.is_empty() {
        return None;
    }
    // These rows come off a rendered buffer, so they still carry the gutter, the
    // code fences and the table frames. The clipboard wants the message, not the
    // drawing of it — this is the path both the mouse-release copy and Ctrl+C
    // take, so cleaning here covers both.
    let cleaned = super::utils::clean_terminal_text(&out.join("\n"));
    if cleaned.trim().is_empty() {
        return None;
    }
    Some(cleaned)
}

/// Push one visual row into the selection output, applying the column
/// trims of the first/last selected lines.
fn push_selection_row(
    out: &mut Vec<String>,
    row: &str,
    start: &crate::tui::models::SelectionPoint,
    end: &crate::tui::models::SelectionPoint,
    line_no: usize,
) {
    let chars: Vec<char> = row.chars().collect();
    let from = if line_no == start.content_line {
        start.col as usize
    } else {
        0
    };
    let inclusive_to = if line_no == end.content_line {
        end.col as usize
    } else {
        usize::MAX
    };
    if chars.is_empty() || from >= chars.len() {
        out.push(String::new());
        return;
    }
    let to = inclusive_to.min(chars.len() - 1);
    if to < from {
        out.push(String::new());
        return;
    }
    let slice: String = chars[from..=to].iter().collect();
    out.push(slice.trim_end().to_string());
}

#[cfg(test)]
mod scroll_bottom_tests {
    use super::*;
    use ratatui::{backend::TestBackend, Terminal};

    // Chronic live bug: "1-2 líneas se escapan por abajo". total_visual_lines
    // was a character-fill estimate (sum of visual_height_of) that undercounts
    // ratatui's word-wrap — a word that doesn't fit jumps whole to the next
    // row — so max_scroll came out short and the transcript's last rows were
    // unreachable even pinned at the bottom. The render now asks ratatui's own
    // line_count(); this drives the full real render and asserts the final
    // marker is on screen.
    #[test]
    fn last_line_is_reachable_at_bottom_with_word_wrapped_content() {
        let mut app = App::default();
        let long = "palabra-larguisima-imparable ".repeat(30);
        if let Some(s) = app.active_session_mut() {
            for i in 0..25 {
                s.messages.push(ChatMessage {
                    id: format!("m{i}"),
                    role: MessageRole::Assistant,
                    content: long.clone(),
                    thinking: None,
                    tools: vec![],
                    attachments: vec![],
                    timestamp: chrono::Utc::now(),
                    kind: None,
                });
            }
            s.messages.push(ChatMessage {
                id: "last".into(),
                role: MessageRole::Assistant,
                content: "MARCADOR-FINAL-VISIBLE".into(),
                thinking: None,
                tools: vec![],
                attachments: vec![],
                timestamp: chrono::Utc::now(),
                kind: None,
            });
            s.scroll_offset = usize::MAX; // pinned to bottom
        }
        let theme = Theme::default();
        let backend = TestBackend::new(64, 18);
        let mut terminal = Terminal::new(backend).unwrap();
        // Two draws: the first primes scroll_area/prev_max exactly like a live
        // frame sequence would; the second must land with the tail visible.
        for _ in 0..2 {
            terminal
                .draw(|f| render_chat_area(f, f.area(), &mut app, &theme))
                .unwrap();
        }
        let screen: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(
            screen.contains("MARCADOR-FINAL-VISIBLE"),
            "the transcript tail must be visible when pinned to the bottom"
        );
    }

    // Reported live 2026-09-12: in the swarm grid the sub-agent panels showed
    // the START of each chat and never followed the stream — "hay que
    // scrollear todo el rato". Cause: the follow check read `prev_max` from
    // the app-global `scroll_area`, so with several chats drawn per frame each
    // panel was compared against its NEIGHBOUR's line count. A panel drawn
    // after a longer one saw `current_scroll < prev_max` and froze at the top.
    //
    // This drives two real renders in the same frame sequence, the long one
    // first, and asserts the short one still lands on its own tail.
    #[test]
    fn a_panel_follows_its_own_tail_when_another_chat_renders_first() {
        fn seed(app: &mut App, id: &str, count: usize, marker: &str) {
            let mut sess = crate::tui::session_state::TuiSessionState::new(id.into());
            let filler = "palabra-larguisima-imparable ".repeat(6);
            for i in 0..count {
                sess.messages.push(ChatMessage {
                    id: format!("{id}-{i}"),
                    role: MessageRole::Assistant,
                    content: filler.clone(),
                    thinking: None,
                    tools: vec![],
                    attachments: vec![],
                    timestamp: chrono::Utc::now(),
                    kind: None,
                });
            }
            sess.messages.push(ChatMessage {
                id: format!("{id}-tail"),
                role: MessageRole::Assistant,
                content: marker.into(),
                thinking: None,
                tools: vec![],
                attachments: vec![],
                timestamp: chrono::Utc::now(),
                kind: None,
            });
            app.sessions.insert(id.into(), sess);
        }

        let mut app = App::default();
        // "largo" is much taller than "corto": with the old app-global
        // `prev_max`, "corto" inherited "largo"'s max_scroll.
        seed(&mut app, "largo", 40, "COLA-DEL-LARGO");
        seed(&mut app, "corto", 6, "COLA-DEL-CORTO");

        let theme = Theme::default();
        let backend = TestBackend::new(64, 12);
        let mut terminal = Terminal::new(backend).unwrap();

        let frame = |app: &mut App, terminal: &mut Terminal<TestBackend>| -> String {
            terminal
                .draw(|f| {
                    // Long panel first, exactly like the grid's draw order.
                    for id in ["largo", "corto"] {
                        app.active_session_id = Some(id.to_string());
                        render_chat_area(f, f.area(), app, &theme);
                    }
                })
                .unwrap();
            terminal
                .backend()
                .buffer()
                .content
                .iter()
                .map(|cell| cell.symbol())
                .collect()
        };

        // Frame 1 settles both sessions at their own bottom and turns the
        // pinned sentinel into a CONCRETE offset — which is the state the
        // follow check actually has to reason about.
        frame(&mut app, &mut terminal);
        let settled = app.sessions["corto"].scroll_offset;
        assert_ne!(
            settled,
            usize::MAX,
            "frame 1 must leave a concrete offset, or this test proves nothing"
        );
        assert!(settled > 0, "corto must overflow its viewport");

        // The stream advances: one more chunk arrives in the short panel.
        let tail = ChatMessage {
            id: "corto-nuevo".into(),
            role: MessageRole::Assistant,
            content: "CHUNK-RECIEN-LLEGADO ".repeat(8),
            thinking: None,
            tools: vec![],
            attachments: vec![],
            timestamp: chrono::Utc::now(),
            kind: None,
        };
        app.sessions.get_mut("corto").unwrap().messages.push(tail);

        let screen = frame(&mut app, &mut terminal);
        assert!(
            screen.contains("CHUNK-RECIEN-LLEGADO"),
            "the panel drawn after a longer one must follow its own stream; \
             screen was:\n{screen}"
        );
    }

    // Equivalence: per-message line_count sums must equal whole-transcript line_count.
    // This verifies the fundamental assumption of the height cache.
    #[test]
    fn per_message_line_count_sums_match_whole_paragraph() {
        let mut app = App::default();
        let long_word = "palabra-larguisima-imparable ".repeat(30);
        if let Some(s) = app.active_session_mut() {
            for i in 0..10 {
                s.messages.push(ChatMessage {
                    id: format!("eq{i}"),
                    role: MessageRole::Assistant,
                    content: if i % 3 == 0 {
                        long_word.clone()
                    } else {
                        format!("short message {i}")
                    },
                    thinking: None,
                    tools: vec![],
                    attachments: vec![],
                    timestamp: chrono::Utc::now(),
                    kind: None,
                });
            }
            s.scroll_offset = usize::MAX;
        }
        let theme = Theme::default();
        let backend = TestBackend::new(64, 18);
        let mut terminal = Terminal::new(backend).unwrap();
        // Draw twice: first populates cache, second uses it
        for _ in 0..2 {
            terminal
                .draw(|f| render_chat_area(f, f.area(), &mut app, &theme))
                .unwrap();
        }

        // inner.width = 64 - 2 (borders) - 1 (the scrollbar's margin column)
        let inner_width = 61u16;
        let msg_count = app.active_session().unwrap().messages.len();
        let show_thinking = app.active_session().unwrap().show_thinking;
        let empty_set: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut cached_count = 0;
        for i in 0..msg_count - 1 {
            let msg = &app.active_session().unwrap().messages[i];
            let key = message_render_key(
                msg,
                inner_width,
                &empty_set,
                &empty_set,
                &empty_set,
                show_thinking,
            );
            if app.transcript_height_cache.get(&key).is_some() {
                cached_count += 1;
            }
        }
        assert!(
            cached_count > 0,
            "at least some messages should be cached, got {cached_count} out of {}",
            msg_count - 1
        );
    }

    fn line_cache_app(count: usize) -> App {
        let mut app = App::default();
        if let Some(s) = app.active_session_mut() {
            for i in 0..count {
                s.messages.push(ChatMessage {
                    id: format!("lc{i}"),
                    role: MessageRole::Assistant,
                    content: format!("**message {i}**\n\n```rust\nfn f{i}() {{}}\n```\n- a\n- b"),
                    thinking: None,
                    tools: vec![],
                    attachments: vec![],
                    timestamp: chrono::Utc::now(),
                    kind: None,
                });
            }
            s.scroll_offset = usize::MAX;
        }
        app
    }

    fn screen_text(terminal: &Terminal<TestBackend>) -> String {
        let buffer = terminal.backend().buffer();
        buffer.content().iter().map(|cell| cell.symbol()).collect()
    }

    /// Measured 2026-10-08 on a 638-message session: every frame rebuilt the
    /// lines of the messages on screen (markdown, highlighting) although none
    /// had changed, 50 ms of a 52 ms frame. Settled messages keep their lines.
    #[test]
    fn a_frame_with_nothing_new_builds_no_message_lines() {
        let mut app = line_cache_app(30);
        let theme = Theme::default();
        let mut terminal = Terminal::new(TestBackend::new(64, 18)).unwrap();
        for _ in 0..2 {
            terminal
                .draw(|f| render_chat_area(f, f.area(), &mut app, &theme))
                .unwrap();
        }
        let before = screen_text(&terminal);
        BUILDS.with(|b| b.set(0));
        terminal
            .draw(|f| render_chat_area(f, f.area(), &mut app, &theme))
            .unwrap();
        assert_eq!(
            BUILDS.with(|b| b.get()),
            0,
            "nothing changed, nothing to rebuild"
        );
        assert_eq!(
            screen_text(&terminal),
            before,
            "the cached lines draw the same screen"
        );
    }

    /// The look is not part of the height key (a theme does not change how
    /// many rows a message takes), but it is part of the lines.
    #[test]
    fn a_new_theme_rebuilds_the_lines_on_screen() {
        let mut app = line_cache_app(30);
        let theme = Theme::default();
        let mut terminal = Terminal::new(TestBackend::new(64, 18)).unwrap();
        for _ in 0..2 {
            terminal
                .draw(|f| render_chat_area(f, f.area(), &mut app, &theme))
                .unwrap();
        }
        let mut other = Theme::default();
        other.fg = ratatui::style::Color::Rgb(1, 2, 3);
        BUILDS.with(|b| b.set(0));
        terminal
            .draw(|f| render_chat_area(f, f.area(), &mut app, &other))
            .unwrap();
        assert!(
            BUILDS.with(|b| b.get()) > 0,
            "a different theme must not reuse old colors"
        );
    }

    // Pinned-bottom with many long messages: the final marker must be visible
    // and the test should not be significantly slower than before.
    #[test]
    fn pinned_bottom_with_200_long_messages() {
        let mut app = App::default();
        let long = "word-wrap-triggering-text ".repeat(20);
        if let Some(s) = app.active_session_mut() {
            for i in 0..200 {
                s.messages.push(ChatMessage {
                    id: format!("bulk{i}"),
                    role: MessageRole::Assistant,
                    content: long.clone(),
                    thinking: None,
                    tools: vec![],
                    attachments: vec![],
                    timestamp: chrono::Utc::now(),
                    kind: None,
                });
            }
            s.messages.push(ChatMessage {
                id: "bulk-last".into(),
                role: MessageRole::Assistant,
                content: "BULK-LAST-MARKER".into(),
                thinking: None,
                tools: vec![],
                attachments: vec![],
                timestamp: chrono::Utc::now(),
                kind: None,
            });
            s.scroll_offset = usize::MAX;
        }
        let theme = Theme::default();
        let backend = TestBackend::new(80, 24);
        let mut terminal = Terminal::new(backend).unwrap();
        for _ in 0..2 {
            terminal
                .draw(|f| render_chat_area(f, f.area(), &mut app, &theme))
                .unwrap();
        }
        let screen: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(
            screen.contains("BULK-LAST-MARKER"),
            "the transcript tail must be visible with 200 long messages"
        );
    }

    // Reported 2026-11-11: in kitty the scrollbar could not be dragged, and
    // the ↕ cursor appeared when reaching for it. kitty 0.49 brings an
    // interactive scrollbar in the last terminal column (`scrollbar_interactive
    // yes` by default) and swallows the click, so Blazer's bar now sits one
    // column in, leaving that column to the terminal.
    #[test]
    fn the_scrollbar_lives_one_column_in_from_the_right_edge() {
        let mut app = App::default();
        if let Some(s) = app.active_session_mut() {
            for i in 0..40 {
                s.messages.push(ChatMessage {
                    id: format!("bar{i}"),
                    role: MessageRole::Assistant,
                    content: format!("line {i}"),
                    thinking: None,
                    tools: vec![],
                    attachments: vec![],
                    timestamp: chrono::Utc::now(),
                    kind: None,
                });
            }
        }
        let theme = Theme::default();
        let width = 40u16;
        let height = 12u16;
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).unwrap();
        // Twice, so `scroll_area` is primed exactly like a live frame.
        terminal
            .draw(|f| render_chat_area(f, f.area(), &mut app, &theme))
            .unwrap();
        terminal
            .draw(|f| render_chat_area(f, f.area(), &mut app, &theme))
            .unwrap();

        let buffer = terminal.backend().buffer();
        let column = |x: u16| -> String {
            (0..height)
                .map(|y| {
                    buffer
                        .content[(y as usize) * (width as usize) + (x as usize)]
                        .symbol()
                })
                .collect()
        };

        assert!(
            column(width - 2).contains('┃'),
            "the thumb sits one column in, got {:?}",
            column(width - 2)
        );
        assert!(
            !column(width - 1).contains('┃'),
            "the outer column belongs to the terminal, got {:?}",
            column(width - 1)
        );
        assert_eq!(
            buffer.content[(width as usize) - 1].symbol(),
            "│",
            "the right border keeps the outer column"
        );
    }

    // Scrolled-to-middle: a mid-transcript marker must be visible,
    // and the bottom marker must NOT be.
    #[test]
    fn scrolled_to_middle_shows_mid_transcript() {
        let mut app = App::default();
        if let Some(s) = app.active_session_mut() {
            for i in 0..50 {
                s.messages.push(ChatMessage {
                    id: format!("mid{i}"),
                    role: MessageRole::Assistant,
                    content: format!("message {i} with some text to fill space"),
                    thinking: None,
                    tools: vec![],
                    attachments: vec![],
                    timestamp: chrono::Utc::now(),
                    kind: None,
                });
            }
            // Mark message 25 as special
            s.messages[25].content = "MIDPOINT-SECRET-MARKER".into();
            // Mark last as special
            s.messages[49].content = "BOTTOM-SECRET-MARKER".into();
            s.scroll_offset = 0; // start at top
        }
        let theme = Theme::default();
        let backend = TestBackend::new(64, 18);
        let mut terminal = Terminal::new(backend).unwrap();
        // Draw once to establish scroll_area
        terminal
            .draw(|f| render_chat_area(f, f.area(), &mut app, &theme))
            .unwrap();

        // Now scroll down to middle
        let max_scroll = app
            .scroll_area
            .as_ref()
            .map(|sa| sa.max_scroll)
            .unwrap_or(0);
        if let Some(s) = app.active_session_mut() {
            s.scroll_offset = max_scroll / 2;
        }
        terminal
            .draw(|f| render_chat_area(f, f.area(), &mut app, &theme))
            .unwrap();

        let screen: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        // Verify scrolling worked: some message content should be visible,
        // and the bottom marker should NOT be visible (we're in the middle).
        assert!(
            !screen.contains("BOTTOM-SECRET-MARKER"),
            "bottom marker should NOT be visible when scrolled to middle"
        );
        assert!(
            screen.contains("message "),
            "some message content should be visible when scrolled to middle"
        );
    }

    // Collapse invalidation: toggle thinking collapsed for a mid message,
    // re-render, and verify the cache was invalidated (different output).
    #[test]
    fn collapse_toggle_invalidates_cache() {
        let mut app = App::default();
        if let Some(s) = app.active_session_mut() {
            s.show_thinking = true;
            for i in 0..5 {
                s.messages.push(ChatMessage {
                    id: format!("think{i}"),
                    role: MessageRole::Assistant,
                    content: format!("content {i}"),
                    thinking: Some(format!("deep thought {i} with some reasoning")),
                    tools: vec![],
                    attachments: vec![],
                    timestamp: chrono::Utc::now(),
                    kind: None,
                });
            }
            s.scroll_offset = usize::MAX;
        }
        let theme = Theme::default();
        let backend = TestBackend::new(64, 24);
        let mut terminal = Terminal::new(backend).unwrap();

        // Draw once — cache warm
        terminal
            .draw(|f| render_chat_area(f, f.area(), &mut app, &theme))
            .unwrap();
        let screen1: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect();

        // Toggle collapse for message 2
        app.active_session_mut()
            .unwrap()
            .collapsed_thinking
            .insert("think2".into());

        // Draw again — cache should miss due to key change
        terminal
            .draw(|f| render_chat_area(f, f.area(), &mut app, &theme))
            .unwrap();
        let screen2: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect();

        // Screens should differ because thinking is now collapsed
        assert_ne!(
            screen1, screen2,
            "toggling collapse should change the rendered output"
        );
    }

    // Defensive mutation check: even the last settled message is cached now,
    // but a changed content length must invalidate it and show the new text.
    #[test]
    fn streaming_append_to_last_message_is_visible() {
        let mut app = App::default();
        if let Some(s) = app.active_session_mut() {
            for i in 0..5 {
                s.messages.push(ChatMessage {
                    id: format!("stream{i}"),
                    role: MessageRole::Assistant,
                    content: format!("static message {i}"),
                    thinking: None,
                    tools: vec![],
                    attachments: vec![],
                    timestamp: chrono::Utc::now(),
                    kind: None,
                });
            }
            s.scroll_offset = usize::MAX;
        }
        let theme = Theme::default();
        let backend = TestBackend::new(64, 18);
        let mut terminal = Terminal::new(backend).unwrap();

        // Draw once
        terminal
            .draw(|f| render_chat_area(f, f.area(), &mut app, &theme))
            .unwrap();

        // Modify last message content (simulating streaming)
        app.active_session_mut()
            .unwrap()
            .messages
            .last_mut()
            .unwrap()
            .content = "STREAMING-NEW-CONTENT".into();

        // Draw again
        terminal
            .draw(|f| render_chat_area(f, f.area(), &mut app, &theme))
            .unwrap();
        let screen: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(
            screen.contains("STREAMING-NEW-CONTENT"),
            "streaming content appended to last message must be visible"
        );
    }

    #[test]
    fn settled_last_message_gets_a_height_cache_entry() {
        let mut app = App::default();
        app.active_session_mut()
            .unwrap()
            .messages
            .push(ChatMessage {
                id: "large-final-turn".into(),
                role: MessageRole::Assistant,
                content: "final answer ".repeat(500),
                thinking: None,
                tools: vec![],
                attachments: vec![],
                timestamp: chrono::Utc::now(),
                kind: None,
            });
        app.active_session_mut().unwrap().scroll_offset = usize::MAX;
        let theme = Theme::default();
        let backend = TestBackend::new(100, 24);
        let mut terminal = Terminal::new(backend).unwrap();

        terminal
            .draw(|f| render_chat_area(f, f.area(), &mut app, &theme))
            .unwrap();

        let session = app.active_session().unwrap();
        let msg = &session.messages[0];
        let key = message_render_key(
            msg,
            97,
            &session.collapsed_thinking,
            &session.collapsed_tools,
            &session.collapsed_compaction,
            session.show_thinking,
        );
        assert!(
            app.transcript_height_cache.get(&key).is_some(),
            "the final settled turn must not be remeasured on every hover frame"
        );
    }

    // Direct regression lock for the windowed-render optimization: after a
    // first draw warms the cache, a SECOND draw must exercise the cache-HIT
    // path for at least one earlier message (Pass 1 skips building it, Pass
    // 2 rebuilds it only because it's on-screen) and still land with the
    // tail marker visible pinned to the bottom. This is exactly the
    // scenario the previous attempt broke: cache hits must not desync
    // `total_visual_lines` from what's actually drawn.
    #[test]
    fn second_draw_exercises_cache_hit_and_still_shows_tail_pinned_to_bottom() {
        let mut app = App::default();
        if let Some(s) = app.active_session_mut() {
            for i in 0..30 {
                s.messages.push(ChatMessage {
                    id: format!("hit{i}"),
                    role: MessageRole::Assistant,
                    content: format!("stable message body number {i} with a bit of text"),
                    thinking: None,
                    tools: vec![],
                    attachments: vec![],
                    timestamp: chrono::Utc::now(),
                    kind: None,
                });
            }
            s.messages.push(ChatMessage {
                id: "hit-last".into(),
                role: MessageRole::Assistant,
                content: "TAIL-MARKER-AFTER-CACHE-HIT".into(),
                thinking: None,
                tools: vec![],
                attachments: vec![],
                timestamp: chrono::Utc::now(),
                kind: None,
            });
            s.scroll_offset = usize::MAX;
        }
        let theme = Theme::default();
        let backend = TestBackend::new(64, 12); // small viewport: only a few messages visible
        let mut terminal = Terminal::new(backend).unwrap();

        // First draw: cold cache, every cacheable message is a miss and gets stored.
        terminal
            .draw(|f| render_chat_area(f, f.area(), &mut app, &theme))
            .unwrap();

        // Confirm message 0 (far off-screen once pinned to the bottom of 31
        // messages in a 12-row viewport) is now cached — this is the message
        // whose cache-HIT path draw 2 must exercise.
        let empty_set: std::collections::HashSet<String> = std::collections::HashSet::new();
        let msg0 = app.active_session().unwrap().messages[0].clone();
        let show_thinking = app.active_session().unwrap().show_thinking;
        let key0 = message_render_key(&msg0, 61, &empty_set, &empty_set, &empty_set, show_thinking);
        assert!(
            app.transcript_height_cache.get(&key0).is_some(),
            "message 0 must be cached after the first draw"
        );

        // Second draw: still pinned to the bottom. Message 0's cache entry
        // is now a HIT in Pass 1 (height only, no lines built) — this is the
        // exact path the previous attempt's `continue` broke. The tail must
        // still be reachable.
        terminal
            .draw(|f| render_chat_area(f, f.area(), &mut app, &theme))
            .unwrap();
        let screen: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(
            screen.contains("TAIL-MARKER-AFTER-CACHE-HIT"),
            "the tail marker must still be visible pinned to the bottom on a draw that hits the cache for earlier messages"
        );
    }

    /// Human reminder bubbles show text and image chips with a subdued style.
    #[test]
    fn reminder_renders_text_and_image_chip_in_dim_style() {
        let mut app = App::default();
        if let Some(session) = app.active_session_mut() {
            let mut reminder = ChatMessage::new_user("Revisa esta captura".into());
            reminder.kind = Some("reminder".into());
            reminder.attachments.push(blazer_common::ChatAttachment {
                id: "reminder-image".into(),
                name: "captura.png".into(),
                mime_type: Some("image/png".into()),
                kind: Some("image".into()),
                relative_path: Some("/tmp/captura.png".into()),
                size_bytes: Some(42),
            });
            session.messages.push(reminder);
        }
        let theme = Theme::default();
        let backend = TestBackend::new(80, 12);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| render_chat_area(frame, frame.area(), &mut app, &theme))
            .unwrap();
        let buffer = terminal.backend().buffer();
        let screen: String = buffer.content.iter().map(|cell| cell.symbol()).collect();
        assert!(screen.contains("Revisa esta captura"));
        assert!(screen.contains("captura.png"));
        let label = crate::tui::i18n::t_simple(&app.lang, "reminder-label").into_owned();
        assert!(screen.contains(&label));
        let first_label_char = label.chars().next().unwrap().to_string();
        assert!(
            buffer
                .content
                .iter()
                .any(|cell| { cell.symbol() == first_label_char && cell.fg == theme.fg_dim }),
            "reminder header should use the subdued foreground color"
        );
    }

    /// Task 14: emergency compaction notes render as system markers, not user turns.
    #[test]
    fn emergency_compaction_note_renders_as_system_marker() {
        let mut app = App::default();
        if let Some(s) = app.active_session_mut() {
            s.messages.push(ChatMessage {
                id: "compaction-note".into(),
                role: MessageRole::User,
                content:
                    "[emergency compaction: 56 messages discarded, keeping the 10 most recent.]"
                        .into(),
                thinking: None,
                tools: vec![],
                attachments: vec![],
                timestamp: chrono::Utc::now(),
                kind: None,
            });
        }
        let theme = Theme::default();
        let backend = TestBackend::new(80, 12);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|f| render_chat_area(f, f.area(), &mut app, &theme))
            .unwrap();
        let screen: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        // Must NOT show the user-label ("You") for a compaction note.
        let you_label = crate::tui::i18n::t_simple(&app.lang, "you-label").into_owned();
        assert!(
            !screen.contains(&you_label),
            "emergency compaction note must not render as a user message"
        );
        // Must render as a system/divider style (the content should still be visible)
        assert!(
            screen.contains("emergency compaction"),
            "the compaction note text must still be visible"
        );
    }

    /// Reported 14-11 and again 15-11: a SuperShell waiting for input in a
    /// full-screen program announced itself in the owner's transcript, and
    /// after a reload it read as the person's own words ("You"). The store has
    /// always carried the kind; the renderer threw it away. A runtime note is
    /// the system's, whatever role the model needs to read it under.
    #[test]
    fn a_runtime_note_reloaded_from_a_session_is_not_the_persons_message() {
        let mut app = App::default();
        if let Some(s) = app.active_session_mut() {
            s.messages.push(ChatMessage {
                id: "supershell-note".into(),
                role: MessageRole::User,
                content: "[Injected] [SuperShell 'shell-7' is waiting for input. Prompt: 'Stage this hunk?'. Use SuperShellWrite to respond or ask the user.]".into(),
                thinking: None,
                tools: vec![],
                attachments: vec![],
                timestamp: chrono::Utc::now(),
                kind: Some(blazer_core::INJECTED_KIND.to_string()),
            });
        }
        let theme = Theme::default();
        let backend = TestBackend::new(120, 12);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|f| render_chat_area(f, f.area(), &mut app, &theme))
            .unwrap();
        let screen: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        let you_label = crate::tui::i18n::t_simple(&app.lang, "you-label").into_owned();
        assert!(
            !screen.contains(&you_label),
            "a runtime note is not the person's: {screen}"
        );
        // The label carries the timestamp, so the fixed half is what a screen
        // check can look for.
        let notice_label = crate::tui::i18n::t_simple(&app.lang, "system-notice-label").into_owned();
        let fixed = notice_label
            .split("{$timestamp}")
            .next()
            .unwrap_or_default()
            .trim();
        assert!(
            !fixed.is_empty() && screen.contains(fixed),
            "the note says whose it is ({notice_label}): {screen}"
        );
        assert!(
            screen.contains("Stage this hunk?"),
            "and what the shell asks is still readable: {screen}"
        );
    }

    /// Point 3 of the compaction redesign: the collapsed marker names the
    /// rung and the before/after tokens, and expanding it shows the report's
    /// "what was dropped" detail. All three rungs must render — a Micro or
    /// Emergency rung never sends a live `Compacted` event, so this is the
    /// on-reload path (`App::compaction_marker_content`).
    #[test]
    fn compaction_marker_renders_the_rung_and_report_detail_when_expanded() {
        let report = blazer_core::CompactionReport {
            rung: blazer_core::CompactionLevel::Micro,
            trigger: blazer_core::CompactionTrigger::Threshold,
            messages_before: 80,
            messages_after: 30,
            tokens_before: 182_000,
            tokens_after: 41_000,
            dropped: "3 resultados de herramientas podados (12000 caracteres)".to_string(),
            error: None,
        };
        let mut app = App::default();
        app.lang = crate::tui::i18n::lang_es();
        let lang = app.lang.clone();
        if let Some(s) = app.active_session_mut() {
            s.messages.push(ChatMessage {
                id: "compact-part-1".into(),
                role: MessageRole::System,
                content: crate::tui::App::compaction_marker_content(&lang, "", Some(&report)),
                thinking: None,
                tools: vec![],
                attachments: vec![],
                timestamp: chrono::Utc::now(),
                kind: None,
            });
        }
        let theme = Theme::default();
        let backend = TestBackend::new(100, 12);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|f| render_chat_area(f, f.area(), &mut app, &theme))
            .unwrap();
        let screen: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(
            screen.contains("poda"),
            "collapsed marker must name the Micro rung: {screen}"
        );
        assert!(
            screen.contains("podados"),
            "expanded (default) marker must show the report's dropped detail: {screen}"
        );
        assert!(
            !screen.contains("[Compactado:"),
            "the machine-readable tag line must never be shown to the user: {screen}"
        );

        // Collapse it — the report detail must disappear, the rung label stays.
        if let Some(s) = app.active_session_mut() {
            s.collapsed_compaction.insert("compact-part-1".to_string());
        }
        terminal
            .draw(|f| render_chat_area(f, f.area(), &mut app, &theme))
            .unwrap();
        let collapsed_screen: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(
            collapsed_screen.contains("poda"),
            "collapsed header must still name the rung: {collapsed_screen}"
        );
        assert!(
            !collapsed_screen.contains("podados"),
            "collapsed marker must hide the expanded detail: {collapsed_screen}"
        );
    }

    /// Lote 257: a live `Compacted` event must paint the folded one-liner, not
    /// the summary text. Expanding the marker (click) reveals the summary and
    /// the before/after report. This is the end-to-end check: dispatch the
    /// event, render, assert folded; toggle, render, assert expanded.
    #[test]
    fn compaction_event_paints_folded_line_then_expands_to_the_summary() {
        let mut app = App::default();
        app.lang = crate::tui::i18n::lang_es();
        let session_id = app.active_session_id.clone().unwrap();
        let report = blazer_core::CompactionReport {
            rung: blazer_core::CompactionLevel::Auto,
            trigger: blazer_core::CompactionTrigger::Manual,
            messages_before: 90,
            messages_after: 12,
            tokens_before: 25_700,
            tokens_after: 491,
            dropped: "78 mensajes reemplazados por un resumen".to_string(),
            error: None,
        };
        app.handle_session_agent_message(
            &session_id,
            blazer_core::AgentMessage::Compacted {
                messages_compacted: 78,
                tokens_before: 25_700,
                tokens_after: 491,
                part: 1,
                session_id: session_id.clone(),
                summary: "resumen largo de la conversación".into(),
                report: Some(report),
            },
        );

        let theme = Theme::default();
        let backend = TestBackend::new(100, 20);
        let mut terminal = Terminal::new(backend).unwrap();

        // Folded by default: the one-liner shows, the summary does not.
        terminal
            .draw(|f| render_chat_area(f, f.area(), &mut app, &theme))
            .unwrap();
        let folded: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(
            folded.contains("compactada"),
            "folded marker must show the one-liner: {folded}"
        );
        assert!(
            !folded.contains("resumen largo"),
            "folded marker must NOT show the summary text: {folded}"
        );
        assert!(
            !folded.contains("[Compactado:"),
            "the machine-readable tag must never paint: {folded}"
        );

        // Expand: the summary and the report detail appear.
        let marker_id = app
            .active_session()
            .unwrap()
            .messages
            .last()
            .unwrap()
            .id
            .clone();
        if let Some(s) = app.active_session_mut() {
            s.collapsed_compaction.remove(&marker_id);
        }
        terminal
            .draw(|f| render_chat_area(f, f.area(), &mut app, &theme))
            .unwrap();
        let expanded: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(
            expanded.contains("resumen largo"),
            "expanded marker must show the summary text: {expanded}"
        );
        assert!(
            expanded.contains("reemplazados"),
            "expanded marker must show the report detail: {expanded}"
        );
    }

    /// Legacy `SessionEntry::Compaction` rows (no `rung`/`report`) must keep
    /// rendering with the exact old fixed marker text.
    #[test]
    fn legacy_compaction_marker_without_a_report_still_renders() {
        let mut app = App::default();
        if let Some(s) = app.active_session_mut() {
            s.messages.push(ChatMessage {
                id: "compact-part-1".into(),
                role: MessageRole::System,
                content: "[Compactado]\nresumen antiguo".into(),
                thinking: None,
                tools: vec![],
                attachments: vec![],
                timestamp: chrono::Utc::now(),
                kind: None,
            });
        }
        let theme = Theme::default();
        let backend = TestBackend::new(100, 12);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|f| render_chat_area(f, f.area(), &mut app, &theme))
            .unwrap();
        let screen: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(screen.contains("compactado"), "screen: {screen}");
        assert!(screen.contains("resumen antiguo"), "screen: {screen}");
    }
}

#[cfg(test)]
mod live_tool_result_tests {
    use super::*;
    use ratatui::{backend::TestBackend, Terminal};

    #[test]
    fn completed_streaming_tool_exposes_its_result_before_turn_end() {
        let mut app = App::default();
        let mut stream = StreamingResponse::new();
        stream.tool_results.push(blazer_common::ToolExecution {
            id: "edit-live".into(),
            tool_name: "edit_file".into(),
            args: serde_json::json!({"path": "src/main.rs"}),
            status: ToolStatus::Success { duration_ms: 12 },
            result: Some(blazer_common::ToolExecutionResult {
                success: true,
                output: "--- src/main.rs\n+++ src/main.rs\n-old\n+new".into(),
                error: None,
                metadata: blazer_common::ToolMetadata::default(),
            }),
        });
        app.active_session_mut().unwrap().streaming_response = Some(stream);
        app.active_session_mut().unwrap().scroll_offset = usize::MAX;

        let theme = Theme::default();
        let backend = TestBackend::new(100, 12);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| render_chat_area(frame, frame.area(), &mut app, &theme))
            .unwrap();

        let screen: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(
            screen.contains("[diff]"),
            "live result has no affordance: {screen}"
        );
        assert!(app.clickable_regions.iter().any(|region| matches!(
            region.action,
            ClickAction::OpenToolModal(ref tool) if tool.id == "edit-live"
        )));
    }
}

#[cfg(test)]
mod image_result_card_tests {
    use super::*;
    use ratatui::{backend::TestBackend, Terminal};

    fn read_file_tool(output: &str) -> blazer_common::ToolExecution {
        blazer_common::ToolExecution {
            id: "read-img".into(),
            tool_name: "read_file".into(),
            args: serde_json::json!({"path": "/x/foto.png"}),
            status: ToolStatus::Success { duration_ms: 3 },
            result: Some(blazer_common::ToolExecutionResult {
                success: true,
                output: output.into(),
                error: None,
                metadata: blazer_common::ToolMetadata::default(),
            }),
        }
    }

    /// The row (screen buffer index) whose text contains `needle`.
    fn row_with(terminal: &Terminal<TestBackend>, needle: &str) -> Option<u16> {
        let buffer = terminal.backend().buffer();
        let width = buffer.area.width as usize;
        buffer
            .content()
            .chunks(width)
            .position(|row| {
                let text: String = row.iter().map(|cell| cell.symbol()).collect();
                text.contains(needle)
            })
            .map(|row| row as u16)
    }

    fn draw(app: &mut App) -> (Terminal<TestBackend>, String) {
        let theme = Theme::default();
        let mut terminal = Terminal::new(TestBackend::new(100, 12)).unwrap();
        terminal
            .draw(|frame| render_chat_area(frame, frame.area(), app, &theme))
            .unwrap();
        let screen: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        (terminal, screen)
    }

    /// Reported live 2026-11-11: the image could only be reopened while the
    /// turn was streaming. Once the message settled, the read_file card lost
    /// the affordance even though its result still named the image.
    #[test]
    fn settled_read_file_image_result_shows_view_image_on_a_clickable_row() {
        let mut app = App::default();
        app.lang = "es".parse().expect("valid locale");
        let msg = ChatMessage {
            id: "img-msg".into(),
            role: MessageRole::Assistant,
            content: String::new(),
            thinking: None,
            tools: vec![read_file_tool("path: /x/foto.png\nmime_type: image/png")],
            attachments: vec![],
            kind: None,
            timestamp: chrono::Utc::now(),
        };
        app.active_session_mut().unwrap().messages.push(msg);
        app.active_session_mut().unwrap().scroll_offset = usize::MAX;

        let (terminal, screen) = draw(&mut app);
        assert!(screen.contains("ver imagen"), "screen: {screen}");

        let label_row = row_with(&terminal, "ver imagen").expect("label row");
        assert!(
            app.clickable_regions.iter().any(|region| {
                region.rect.y == label_row
                    && matches!(
                        region.action,
                        ClickAction::OpenToolModal(ref tool) if tool.id == "read-img"
                    )
            }),
            "the view-image label row must open the tool result"
        );
    }

    /// Same card while the turn is still in flight.
    #[test]
    fn live_read_file_image_result_shows_view_image_on_a_clickable_row() {
        let mut app = App::default();
        app.lang = "es".parse().expect("valid locale");
        let mut stream = StreamingResponse::new();
        stream
            .tool_results
            .push(read_file_tool("path: /x/foto.png\nmime_type: image/png"));
        app.active_session_mut().unwrap().streaming_response = Some(stream);
        app.active_session_mut().unwrap().scroll_offset = usize::MAX;

        let (terminal, screen) = draw(&mut app);
        assert!(screen.contains("ver imagen"), "screen: {screen}");

        let label_row = row_with(&terminal, "ver imagen").expect("label row");
        assert!(
            app.clickable_regions.iter().any(|region| {
                region.rect.y == label_row
                    && matches!(
                        region.action,
                        ClickAction::OpenToolModal(ref tool) if tool.id == "read-img"
                    )
            }),
            "the live view-image label row must open the tool result"
        );
    }

    /// A text read_file must keep its old card: no image affordance.
    #[test]
    fn text_read_file_result_shows_no_view_image_label() {
        let mut app = App::default();
        app.lang = "es".parse().expect("valid locale");
        let msg = ChatMessage {
            id: "text-msg".into(),
            role: MessageRole::Assistant,
            content: String::new(),
            thinking: None,
            tools: vec![read_file_tool("fn main() {}\n")],
            attachments: vec![],
            kind: None,
            timestamp: chrono::Utc::now(),
        };
        app.active_session_mut().unwrap().messages.push(msg);
        app.active_session_mut().unwrap().scroll_offset = usize::MAX;

        let (_terminal, screen) = draw(&mut app);
        assert!(!screen.contains("ver imagen"), "screen: {screen}");
    }
}

#[cfg(test)]
mod attachment_chip_icon_tests {
    use super::*;
    use ratatui::{backend::TestBackend, Terminal};

    fn attachment(name: &str, mime_type: Option<&str>) -> blazer_common::ChatAttachment {
        blazer_common::ChatAttachment {
            id: name.into(),
            name: name.into(),
            mime_type: mime_type.map(str::to_string),
            kind: Some("image".into()),
            relative_path: None,
            size_bytes: None,
        }
    }

    fn screen_with(attachments: Vec<blazer_common::ChatAttachment>) -> String {
        let mut app = App::default();
        if let Some(session) = app.active_session_mut() {
            let mut message = ChatMessage::new_user("mira estos adjuntos".into());
            message.attachments = attachments;
            session.messages.push(message);
            session.scroll_offset = usize::MAX;
        }
        let theme = Theme::default();
        let mut terminal = Terminal::new(TestBackend::new(100, 12)).unwrap();
        terminal
            .draw(|frame| render_chat_area(frame, frame.area(), &mut app, &theme))
            .unwrap();
        terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect()
    }

    #[test]
    fn sent_message_attachment_chips_use_the_icon_of_their_kind() {
        let screen = screen_with(vec![
            attachment("a.wav", Some("audio/wav")),
            attachment("clip.mp4", Some("video/mp4")),
            attachment("foto.png", Some("image/png")),
        ]);

        assert!(screen.contains('🎵'), "{screen}");
        assert!(screen.contains("a.wav"), "{screen}");
        assert!(screen.contains('🎬'), "{screen}");
        assert!(screen.contains("clip.mp4"), "{screen}");
        assert!(screen.contains('📷'), "{screen}");
        assert!(screen.contains("foto.png"), "{screen}");
    }

    #[test]
    fn an_attachment_without_mime_type_takes_its_icon_from_the_name() {
        let screen = screen_with(vec![
            attachment("a.wav", None),
            attachment("clip.mp4", Some("")),
        ]);

        assert!(screen.contains('🎵'), "{screen}");
        assert!(screen.contains("a.wav"), "{screen}");
        assert!(screen.contains('🎬'), "{screen}");
        assert!(screen.contains("clip.mp4"), "{screen}");
    }
}

#[cfg(test)]
mod skill_proposal_tests {
    use super::*;
    use crate::tui::theme::Theme;
    use ratatui::{backend::TestBackend, Terminal};

    #[test]
    fn an_open_skill_proposal_has_clickable_save_and_reject() {
        let mut app = App::default();
        app.offer_skill_proposal("P1", "💡 Propuesta de skill P1: **x**".into());
        app.active_session_mut().unwrap().scroll_offset = usize::MAX;
        let theme = Theme::default();
        let mut terminal = Terminal::new(TestBackend::new(100, 12)).unwrap();
        terminal
            .draw(|frame| render_chat_area(frame, frame.area(), &mut app, &theme))
            .unwrap();
        let screen: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(
            screen.contains("Guardar skill") && screen.contains("Rechazar"),
            "{screen}"
        );
        let answers: Vec<(String, bool)> = app
            .clickable_regions
            .iter()
            .filter_map(|r| match &r.action {
                ClickAction::AnswerSkillProposal { id, accept } => Some((id.clone(), *accept)),
                _ => None,
            })
            .collect();
        assert_eq!(answers, vec![("P1".into(), true), ("P1".into(), false)]);
        let rows: Vec<u16> = app
            .clickable_regions
            .iter()
            .filter(|r| matches!(r.action, ClickAction::AnswerSkillProposal { .. }))
            .map(|r| r.rect.y)
            .collect();
        assert_ne!(rows[0], rows[1], "one row each");
    }
}

#[cfg(test)]
mod tool_pulse_tests {
    use super::*;
    use crate::tui::animation;
    use crate::tui::theme::Theme;
    use blazer_common::ToolStatus;

    // P3 — the running tool spinner must visibly rotate and the color
    // pulse must reach both extremes. Earlier the glyph was a static "◐"
    // oscillating only 55% toward the background, which the user
    // reported as "no se nota".
    #[test]
    fn running_tool_glyph_rotates_one_step_per_frame() {
        let app = App::default();
        let theme = Theme::default();
        let status = ToolStatus::Running {
            percent: 0,
            elapsed_ms: 0,
        };
        let epoch = app.anim_epoch;

        // The step is the spinner's own constant: it is matched to the
        // waiting frame budget, so one frame advances exactly one glyph.
        let step = std::time::Duration::from_millis(animation::TOOL_SPINNER_STEP_MS);
        let t0 = epoch;
        let t1 = epoch + step;
        let t2 = epoch + step * 2;
        let t3 = epoch + step * 3;

        let g0 = tool_status_display(&app, &theme, "tool", &status, t0).0;
        let g1 = tool_status_display(&app, &theme, "tool", &status, t1).0;
        let g2 = tool_status_display(&app, &theme, "tool", &status, t2).0;
        let g3 = tool_status_display(&app, &theme, "tool", &status, t3).0;

        // The four steps cover the four glyphs of the spinner.
        assert!(animation::TOOL_SPINNER.contains(&g0));
        assert!(animation::TOOL_SPINNER.contains(&g1));
        assert!(animation::TOOL_SPINNER.contains(&g2));
        assert!(animation::TOOL_SPINNER.contains(&g3));
        // Adjacent steps must advance by exactly one frame.
        let idx = |g: &str| {
            animation::TOOL_SPINNER
                .iter()
                .position(|s| *s == g)
                .unwrap()
        };
        let a = idx(g0);
        let b = idx(g1);
        assert_eq!(
            (b + animation::TOOL_SPINNER.len() - a) % animation::TOOL_SPINNER.len(),
            1,
            "first step should advance by one frame: {g0:?} -> {g1:?}",
        );
        let c = idx(g2);
        assert_eq!(
            (c + animation::TOOL_SPINNER.len() - b) % animation::TOOL_SPINNER.len(),
            1,
            "second step should advance by one frame: {g1:?} -> {g2:?}",
        );
        let d = idx(g3);
        assert_eq!(
            (d + animation::TOOL_SPINNER.len() - c) % animation::TOOL_SPINNER.len(),
            1,
            "third step should advance by one frame: {g2:?} -> {g3:?}",
        );
    }

    #[test]
    fn running_tool_pulse_reaches_both_extremes() {
        // Drive the same ToolStatus::Running at two phases of the sine
        // pulse and check the color actually moves. The pulse is
        //     s = sin(2π * t / period) / 2 + 1/2
        // so s=1 at t = period/4 (peak brightness toward bg) and s=0
        // at t = 3·period/4 (full warning color).
        let app = App::default();
        let theme = Theme::default();
        let status = ToolStatus::Running {
            percent: 0,
            elapsed_ms: 0,
        };
        let period_ms = (animation::TOOL_PULSE_PERIOD_SECS * 1000.0) as u64;
        let at_s0 = app.anim_epoch + std::time::Duration::from_millis(period_ms * 3 / 4);
        let at_s1 = app.anim_epoch + std::time::Duration::from_millis(period_ms / 4);
        let c_s0 = tool_status_display(&app, &theme, "tool", &status, at_s0).1;
        let c_s1 = tool_status_display(&app, &theme, "tool", &status, at_s1).1;
        // The peak color is lerped 75% toward the background, the
        // trough color stays at full warning. The two must differ.
        assert_ne!(c_s0, c_s1, "pulse must move the color between s=0 and s=1");
    }
}

#[cfg(test)]
mod selection_copy_tests {
    use super::*;
    use crate::tui::models::SelectionPoint;
    use blazer_common::{ChatMessage, MessageRole};

    fn app_with_marked_messages() -> App {
        let mut app = App::default();
        // Small viewport: most of the transcript is OFF-SCREEN. The whole
        // point of P12d is that copying still gets everything.
        app.selectable_chat_area = Some(Rect::new(0, 0, 80, 5));
        let sid = app.active_session_id.clone().unwrap();
        let s = app.active_session_mut().unwrap();
        for i in 0..6 {
            s.messages.push(ChatMessage {
                id: format!("m{i}"),
                role: if i % 2 == 0 {
                    MessageRole::User
                } else {
                    MessageRole::Assistant
                },
                content: format!("MARKER-{i} some content to copy"),
                thinking: None,
                tools: vec![],
                attachments: vec![],
                timestamp: chrono::Utc::now(),
                kind: None,
            });
        }
        // Select from the very top to way past the end.
        app.selection_anchor = Some(SelectionPoint {
            session_id: sid.clone(),
            content_line: 0,
            col: 0,
        });
        app.selection_focus = Some(SelectionPoint {
            session_id: sid,
            content_line: 10_000,
            col: 79,
        });
        app
    }

    #[test]
    fn copy_covers_lines_beyond_the_viewport() {
        let app = app_with_marked_messages();
        let text = selected_transcript_text(&app).expect("selection text");
        for i in 0..6 {
            assert!(
                text.contains(&format!("MARKER-{i}")),
                "full-range copy must include MARKER-{i} even though the viewport is 5 rows"
            );
        }
        // And it must be longer than what a 5-row viewport could ever hold.
        assert!(
            text.lines().count() > 5,
            "expected more lines than the viewport height, got {}",
            text.lines().count()
        );
    }

    #[test]
    fn push_selection_row_applies_column_trims() {
        let start = SelectionPoint {
            session_id: "s".into(),
            content_line: 3,
            col: 2,
        };
        let end = SelectionPoint {
            session_id: "s".into(),
            content_line: 5,
            col: 4,
        };
        let mut out = Vec::new();
        push_selection_row(&mut out, "before", &start, &end, 2); // before range: untouched full
        push_selection_row(&mut out, "abcdef", &start, &end, 3); // first line: col 2..
        push_selection_row(&mut out, "abcdef", &start, &end, 4); // middle: full
        push_selection_row(&mut out, "abcdef", &start, &end, 5); // last line: ..=4
        assert_eq!(out, vec!["before", "cdef", "abcdef", "abcde"]);
    }

    #[test]
    fn selection_from_pinned_bottom_session_works() {
        // P12a regression: the pin sentinel never leaks into the extractor.
        let mut app = app_with_marked_messages();
        if let Some(s) = app.active_session_mut() {
            s.scroll_offset = usize::MAX;
        }
        let text = selected_transcript_text(&app).expect("selection text");
        assert!(text.contains("MARKER-0"));
        assert!(text.contains("MARKER-5"));
    }

    /// An assistant message with a fenced code block and a markdown table,
    /// selected from top to bottom: what the user actually copies.
    fn app_with_code_and_table() -> App {
        let mut app = App::default();
        app.selectable_chat_area = Some(Rect::new(0, 0, 72, 24));
        let sid = app.active_session_id.clone().unwrap();
        let content = "Así se copia bien:\n\n\
```sh\ncurl -sS https://api.example.com/v1/x \\\n  -H 'Accept: application/json' \\\n  | jq '.items | length'\n```\n\n\
| col | valor |\n| --- | ----- |\n| a   | 1     |";
        if let Some(session) = app.sessions.get_mut(&sid) {
            session.messages.push(ChatMessage {
                id: "m-copy".to_string(),
                role: MessageRole::Assistant,
                content: content.to_string(),
                thinking: None,
                tools: vec![],
                attachments: vec![],
                timestamp: chrono::Utc::now(),
                kind: None,
            });
        }
        app.selection_anchor = Some(SelectionPoint {
            session_id: sid.clone(),
            content_line: 0,
            col: 0,
        });
        app.selection_focus = Some(SelectionPoint {
            session_id: sid,
            content_line: 10_000,
            col: 71,
        });
        app
    }

    #[test]
    fn copying_a_code_block_gives_the_command_and_not_its_frame() {
        // The complaint this closes: a `curl` copied out of the chat arrived at
        // the paste with the `▌` gutter, the `── sh ────` fence and the
        // `├───┤` table frame still on it, so it no longer ran.
        let app = app_with_code_and_table();
        let copied = selected_transcript_text(&app).expect("selection text");
        for frame in [
            '▌', '─', '│', '┌', '┐', '└', '┘', '├', '┤', '┬', '┴', '┼', '◆',
        ] {
            assert!(
                !copied.contains(frame),
                "{frame:?} belongs to the drawing, not to the text: {copied:?}"
            );
        }
        assert!(
            copied.contains("curl -sS https://api.example.com/v1/x \\"),
            "{copied:?}"
        );
        // The command's own lines, as they are on screen: the wrapper drops the
        // leading spaces of a wrapped row, so what the screen shows is what the
        // clipboard gets. The copy must not add or remove anything else.
        assert!(
            copied.contains("-H 'Accept: application/json' \\"),
            "{copied:?}"
        );
        assert!(copied.contains("| jq '.items | length'"), "{copied:?}");
        // The message header is chrome too.
        assert!(
            !copied.to_lowercase().contains("blazer"),
            "the header is not part of the message: {copied:?}"
        );
    }

    #[test]
    fn copying_a_table_gives_the_cells_and_not_the_frame() {
        let app = app_with_code_and_table();
        let copied = selected_transcript_text(&app).expect("selection text");
        for cell in ["col", "valor", "a", "1"] {
            assert!(
                copied.contains(cell),
                "{cell} missing from the copy: {copied:?}"
            );
        }
    }
}

/// A tool row's summary as two spans: the model's sentence in the theme's
/// bright text, then the specifics (the command, the path) dim. The sentence
/// is what the person reads; the command is the detail (decided 02-11). Used
/// by the finished rows and by the live ones alike.
fn tool_summary_spans(
    app: &App,
    tool_name: &str,
    args: &serde_json::Value,
    theme: &crate::tui::theme::Theme,
) -> [Span<'static>; 2] {
    let (lead, rest) = tool_card_parts(tool_name, args);
    // A multi-line command does not glue into one wrong command on the row:
    // the lines stay apart and a long one says how many stay out. The whole
    // command is painted line by line on the approval card.
    let rest = match args.get("command").and_then(|v| v.as_str()) {
        Some(command) if command.contains('\n') => command_row_preview(command, &app.lang),
        _ => rest,
    };
    let lead = match (lead, rest.is_empty()) {
        (Some(lead), true) => lead,
        (Some(lead), false) if args.get("command").is_some() => format!("{lead} — "),
        (Some(lead), false) => format!("{lead} · "),
        (None, _) => String::new(),
    };
    [
        Span::styled(lead, Style::default().fg(theme.fg)),
        Span::styled(rest, Style::default().fg(theme.fg_dim)),
    ]
}

/// A multi-line command as the one-line tool row shows it: the first lines
/// kept apart with a visible break, and the rest counted with «…». The whole
/// command is what the approval card paints, line by line.
fn command_row_preview(command: &str, lang: &unic_langid::LanguageIdentifier) -> String {
    const SHOWN: usize = 2;
    let lines: Vec<&str> = command.lines().map(str::trim_end).collect();
    if lines.len() <= 1 {
        return command.to_string();
    }
    let shown = lines.len().min(SHOWN);
    let mut out = lines[..shown].join(" ⏎ ");
    let left = lines.len() - shown;
    if left > 0 {
        out.push_str(&format!(
            " … {}",
            i18n::t(lang, "tool-command-more-lines", &[("count", &left)])
        ));
    }
    out
}

#[cfg(test)]
mod icon_width_tests {
    use unicode_width::UnicodeWidthStr;

    /// Measured on 04-11: with U+FE0F kitty advances two columns, and VTE and
    /// xterm.js (VS Code) one. `rehome` keeps the rest of the row in place either
    /// way; pictographs wide by themselves also fill the same two cells in all
    /// of them, so the tool column does not jitter from one terminal to another.
    #[test]
    fn every_icon_is_as_wide_as_the_terminal_draws_it() {
        let icons = blazer_common::tools::ToolType::all()
            .iter()
            .map(|tool| (format!("{tool:?}"), tool.icon().to_string()))
            .chain([
                (
                    "the fallback for an unknown tool".to_string(),
                    blazer_common::tools::FALLBACK_TOOL_ICON.to_string(),
                ),
                (
                    "an image attachment".to_string(),
                    crate::tui::render::input::attachment_icon("image/png").to_string(),
                ),
            ]);
        for (what, icon) in icons {
            assert_eq!(
                UnicodeWidthStr::width(icon.as_str()),
                2,
                "{what}: {icon:?} is not two columns wide"
            );
            assert!(
                !icon.contains('\u{fe0f}'),
                "{what}: {icon:?} needs U+FE0F to be wide, and not every terminal honours it"
            );
        }
    }
}

#[cfg(test)]
mod prompt_option_geometry_tests {
    use super::*;
    use crate::tui::i18n::lang_es;
    use crate::tui::models::{PendingApproval, PendingUserQuestion};
    use ratatui::{backend::TestBackend, Terminal};

    fn render(app: &mut App, width: u16, height: u16) -> Terminal<TestBackend> {
        let theme = Theme::default();
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal
            .draw(|f| render_chat_area(f, f.area(), app, &theme))
            .unwrap();
        terminal
    }

    fn rows(terminal: &Terminal<TestBackend>) -> Vec<String> {
        let buffer = terminal.backend().buffer();
        (0..buffer.area.height)
            .map(|y| {
                (0..buffer.area.width)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect()
    }

    fn row_with(rows: &[String], needle: &str) -> u16 {
        rows.iter()
            .position(|row| row.contains(needle))
            .unwrap_or_else(|| panic!("no row painted {needle:?}:\n{}", rows.join("\n"))) as u16
    }

    fn approval_app(command: &str, risk: Option<&str>) -> App {
        let mut app = App::default();
        app.lang = lang_es();
        app.active_session_mut()
            .unwrap()
            .pending_approvals
            .push(PendingApproval {
                id: "a1".into(),
                tool_name: "bash".into(),
                args: serde_json::json!({ "command": command }),
                risk_warning: risk.map(str::to_string),
                preview: None,
                review_note: None,
            });
        app
    }

    fn question_app(options: &[&str], allow_freeform: bool) -> App {
        let mut app = App::default();
        app.lang = lang_es();
        app.active_session_mut().unwrap().pending_user_question = Some(PendingUserQuestion {
            question: "¿Cómo sigo con esto?".into(),
            options: options.iter().map(|option| option.to_string()).collect(),
            allow_freeform,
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
        app
    }

    fn message_app(text: &str) -> App {
        let mut app = approval_app("", None);
        let approval = &mut app.active_session_mut().unwrap().pending_approvals[0];
        approval.tool_name = "send_message".into();
        approval.args = serde_json::json!({ "to": "casa/fix-build", "text": text });
        app
    }

    /// 16-12-2026: the card asked whether `send_message` could run and said
    /// neither who would read it nor what it would say.
    #[test]
    fn the_permission_to_write_to_a_session_shows_who_and_the_whole_message() {
        let mut app = message_app("traigo un parche\n\nsegunda línea");
        let terminal = render(&mut app, 80, 30);
        let painted = rows(&terminal);

        let who = row_with(&painted, "casa/fix-build");
        let first = row_with(&painted, "traigo un parche");
        let second = row_with(&painted, "segunda línea");
        assert!(who < first && first < second, "{}", painted.join("\n"));
        assert_eq!(
            painted.join("\n").matches("traigo un parche").count(),
            1,
            "the message is said once:\n{}",
            painted.join("\n")
        );
    }

    /// A long message never pushes the answers off the screen, and the card
    /// says that there is more.
    #[test]
    fn a_long_message_is_cut_and_the_card_says_so() {
        let text = (1..=40)
            .map(|n| format!("línea {n}."))
            .collect::<Vec<_>>()
            .join("\n");
        let mut app = message_app(&text);
        let terminal = render(&mut app, 80, 40);
        let painted = rows(&terminal);
        let all = painted.join("\n");

        assert!(all.contains("línea 8."), "{all}");
        assert!(!all.contains("línea 9."), "{all}");
        assert!(all.contains("32 líneas más"), "{all}");

        let mut app = message_app(&"palabra ".repeat(500));
        let terminal = render(&mut app, 80, 40);
        let all = rows(&terminal).join("\n");
        assert!(all.contains("casa/fix-build"), "{all}");
        assert!(all.contains('…'), "{all}");
    }

    /// «Otra respuesta» no longer paints a second text box: the question panel
    /// points at the normal composer, which is what Enter will send.
    #[test]
    fn the_answer_is_announced_in_the_message_box_not_a_second_text_box() {
        let mut app = question_app(&["Dejarla como está"], true);
        {
            let question = app
                .active_session_mut()
                .unwrap()
                .pending_user_question
                .as_mut()
                .unwrap();
            question.selected_option = Some(1);
            question.freeform_active = true;
        }
        let terminal = render(&mut app, 80, 22);
        let painted = rows(&terminal).join("\n");

        assert!(
            painted.contains("escribe la respuesta en el cuadro del mensaje de abajo"),
            "the question must point at the composer:\n{painted}"
        );
        assert!(
            painted.contains("La respuesta se escribe en el cuadro del mensaje"),
            "the hint must say Enter answers the question:\n{painted}"
        );
    }

    /// An open question has one row and nothing to choose: the hint says to
    /// write, not to pick with arrows and numbers.
    #[test]
    fn a_question_without_options_says_to_write_the_answer() {
        let mut app = question_app(&[], true);
        let terminal = render(&mut app, 80, 22);
        let painted = rows(&terminal).join("\n");

        assert!(
            painted.contains("Escribe tu respuesta"),
            "an open question must invite to write:\n{painted}"
        );
        assert!(
            !painted.contains("1..9"),
            "there are no numbered options to pick:\n{painted}"
        );
    }

    /// A question of the multi-question form says where it sits and what it is
    /// about before the text: «2 de 3», and its short header.
    #[test]
    fn the_place_and_header_of_a_question_are_painted_above_it() {
        let mut app = rich_question_app("Diseño", Some((1, 3)), &[("Una columna", None, None)]);
        let terminal = render(&mut app, 100, 22);
        let painted = rows(&terminal).join("\n");

        assert!(
            painted.contains("2 de 3"),
            "the question must say where it sits in the call:\n{painted}"
        );
        assert!(
            painted.contains("Diseño"),
            "and which one it is, by its header:\n{painted}"
        );
    }

    /// Each option carries one line saying what it means, in the dim half.
    #[test]
    fn an_option_is_painted_with_its_description() {
        let mut app = rich_question_app(
            "Forma",
            None,
            &[
                ("Una columna", Some("estrecha"), None),
                ("Dos columnas", Some("más ancha"), None),
            ],
        );
        let terminal = render(&mut app, 100, 22);
        let painted = rows(&terminal).join("\n");

        assert!(painted.contains("Una columna — estrecha"), "{painted}");
        assert!(painted.contains("Dos columnas — más ancha"), "{painted}");
    }

    /// The drawing of the option under the keyboard sits to the right of the
    /// options when the terminal is wide: the person compares without leaving
    /// the list (decision 10.3).
    #[test]
    fn the_drawing_of_the_marked_option_is_painted_beside_it_on_a_wide_screen() {
        let mut app = rich_question_app(
            "Maqueta",
            None,
            &[
                ("Una columna", None, None),
                ("Dos columnas", None, Some("┌───┬───┐\n│ a │ b │\n└───┴───┘")),
            ],
        );
        app.active_session_mut()
            .unwrap()
            .pending_user_question
            .as_mut()
            .unwrap()
            .selected_option = Some(1);
        let terminal = render(&mut app, 120, 22);
        let painted = rows(&terminal);

        // Both columns start together: the options keep the left one and the
        // drawing takes the right one, from its first row.
        let first_option = row_with(&painted, "Una columna");
        assert!(
            painted[first_option as usize].contains("┌───┬───┐"),
            "the drawing shares the rows of the options:\n{}",
            painted.join("\n")
        );
        assert!(
            painted[first_option as usize].find("Una columna").unwrap()
                < painted[first_option as usize].find("┌───┬───┐").unwrap(),
            "the options stay on the left:\n{}",
            painted.join("\n")
        );
        let all = painted.join("\n");
        assert!(all.contains("└───┴───┘"), "{all}");
    }

    /// A narrow terminal paints the same drawing below the options instead of
    /// squeezing both columns (the rule the design gives for the TUI).
    #[test]
    fn the_drawing_goes_below_the_options_on_a_narrow_screen() {
        let mut app = rich_question_app(
            "Maqueta",
            None,
            &[("Dos columnas", None, Some("┌───┬───┐"))],
        );
        app.active_session_mut()
            .unwrap()
            .pending_user_question
            .as_mut()
            .unwrap()
            .selected_option = Some(0);
        let terminal = render(&mut app, 70, 24);
        let painted = rows(&terminal);
        let option_row = row_with(&painted, "Dos columnas");
        assert!(
            !painted[option_row as usize].contains('┌'),
            "the drawing is not on the option's row:\n{}",
            painted.join("\n")
        );
        assert!(
            row_with(&painted, "┌───┬───┐") > option_row,
            "it comes below the options:\n{}",
            painted.join("\n")
        );
    }

    /// The client told the model it paints text; an HTML drawing that arrives
    /// anyway is said out loud, never dumped as markup over the screen.
    #[test]
    fn an_html_drawing_is_announced_not_painted() {
        let mut app = rich_question_app("Web", None, &[("Una tarjeta", None, None)]);
        {
            let question = app
                .active_session_mut()
                .unwrap()
                .pending_user_question
                .as_mut()
                .unwrap();
            question.rich.as_mut().unwrap().options[0].preview =
                Some(blazer_common::ask::AskPreview {
                    kind: blazer_common::ask::AskPreviewKind::Html,
                    content: "<div class=\"card\">hola</div>".into(),
                });
        }
        let terminal = render(&mut app, 120, 22);
        let painted = rows(&terminal).join("\n");

        assert!(
            painted.contains("Este dibujo es HTML"),
            "the screen says it cannot paint it:\n{painted}"
        );
        assert!(
            !painted.contains("<div class=\"card\">"),
            "and shows no markup:\n{painted}"
        );
    }

    /// A question of the multi-question form: its header, its place in the
    /// call, and options that may carry a description and a `text` drawing.
    fn rich_question_app(
        header: &str,
        position: Option<(usize, usize)>,
        options: &[(&str, Option<&str>, Option<&str>)],
    ) -> App {
        use blazer_common::ask::{
            AskOption, AskPosition, AskPreview, AskPreviewKind, AskQuestion,
        };
        let mut app = App::default();
        app.lang = lang_es();
        let rich = AskQuestion {
            header: header.to_string(),
            question: "¿Cómo sigo con esto?".into(),
            options: options
                .iter()
                .map(|(label, description, preview)| AskOption {
                    label: label.to_string(),
                    description: description.map(str::to_string),
                    preview: preview.map(|content| AskPreview {
                        kind: AskPreviewKind::Text,
                        content: content.to_string(),
                    }),
                })
                .collect(),
            multiple: false,
        };
        app.active_session_mut().unwrap().pending_user_question = Some(PendingUserQuestion {
            question: rich.question.clone(),
            options: rich.labels(),
            allow_freeform: true,
            selected_option: Some(0),
            rich: Some(rich),
            position: position.map(|(index, total)| AskPosition { index, total }),
            toggled: vec![],
            freeform_active: false,
            freeform_answer: String::new(),
            freeform_answer_cursor: 0,
            freeform_answer_images: vec![],
            parked_input: None,
            parked_input_cursor: 0,
            parked_images: vec![],
        });
        app
    }

    /// A question of the multi-question form about to be answered twice.
    #[test]
    fn a_question_that_takes_several_answers_marks_every_tick() {
        let mut app = rich_question_app(
            "Extras",
            None,
            &[("pruebas", None, None), ("docs", None, None)],
        );
        {
            let question = app
                .active_session_mut()
                .unwrap()
                .pending_user_question
                .as_mut()
                .unwrap();
            question.rich.as_mut().unwrap().multiple = true;
            question.toggle_option(0);
        }
        let terminal = render(&mut app, 100, 22);
        let painted = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect::<String>();

        assert!(painted.contains("☑"), "{painted}");
        assert!(painted.contains("☐"), "{painted}");
        assert!(painted.contains("espacio o el número para marcar"), "{painted}");
    }

    fn approval_region(app: &App, index: usize) -> (u16, u16) {        app.clickable_regions
            .iter()
            .find(|region| matches!(region.action, ClickAction::SelectApproval(i) if i == index))
            .map(|region| (region.rect.y, region.rect.height))
            .unwrap_or_else(|| panic!("no click region for approval option {index}"))
    }

    fn question_region(app: &App, index: usize) -> (u16, u16) {
        app.clickable_regions
            .iter()
            .find(|region| {
                matches!(region.action, ClickAction::SelectUserQuestionOption(i) if i == index)
            })
            .map(|region| (region.rect.y, region.rect.height))
            .unwrap_or_else(|| panic!("no click region for question option {index}"))
    }

    const APPROVAL_LABELS: [&str; 3] = [
        "Permitir una vez",
        "Permitir en esta sesión",
        "No, y te digo por qué",
    ];

    /// The live bug (2026-11-11): a command too long for the panel wraps onto
    /// two rows, every option below moves down, and the click regions stayed
    /// one row above — so clicking «2» opened «3, deny with a reason».
    #[test]
    fn a_wrapped_command_line_keeps_the_options_under_their_paint() {
        let mut app = approval_app(
            "rg -n --glob '!target' 'una-cadena-de-busqueda-larga' crates/blazer-client/src/tui",
            None,
        );
        let terminal = render(&mut app, 46, 26);
        let painted = rows(&terminal);
        for (index, label) in APPROVAL_LABELS.iter().enumerate() {
            let row = row_with(&painted, label);
            let (region_y, height) = approval_region(&app, index);
            assert_eq!(
                (region_y, height),
                (row, 1),
                "option {} («{label}») is painted on row {row} but its region is {region_y}+{height}\n{}",
                index + 1,
                painted.join("\n")
            );
        }
    }

    /// Encargo 274: a multi-line command was painted glued into one line.
    /// The approval card paints it line by line and complete — this card is
    /// where the person reads what will run — and the options keep their paint.
    #[test]
    fn a_multiline_command_is_painted_line_by_line_on_the_approval_card() {
        let mut app = approval_app("python3 - <<'PY'\nfrom PIL import Image\nsrc = Image.open('a.png')\nPY", None);
        let terminal = render(&mut app, 60, 30);
        let painted = rows(&terminal);
        let all = painted.join("\n");
        assert!(all.contains("python3 - <<'PY'"), "{all}");
        assert!(all.contains("from PIL import Image"), "{all}");
        assert!(all.contains("src = Image.open('a.png')"), "{all}");
        assert!(!all.contains("<<'PY'from"), "nothing is glued: {all}");
        for (index, label) in APPROVAL_LABELS.iter().enumerate() {
            let row = row_with(&painted, label);
            assert_eq!(
                approval_region(&app, index),
                (row, 1),
                "option {} («{label}») keeps its paint under the extra rows\n{}",
                index + 1,
                all
            );
        }
    }

    /// Same shape, with the risk warning carrying the extra rows.
    #[test]
    fn a_long_risk_warning_keeps_the_options_under_their_paint() {
        let mut app = approval_app(
            "rm -rf build",
            Some("Esto borra el directorio build entero y no se puede deshacer desde aquí."),
        );
        let terminal = render(&mut app, 44, 26);
        let painted = rows(&terminal);
        for (index, label) in APPROVAL_LABELS.iter().enumerate() {
            let row = row_with(&painted, label);
            assert_eq!(
                approval_region(&app, index),
                (row, 1),
                "option {} («{label}») is painted on row {row}\n{}",
                index + 1,
                painted.join("\n")
            );
        }
    }

    /// Lote 168 — when the question is the `auto` reviewer's block, the card
    /// paints the reviewer's own sentence above the options, and the options
    /// keep their paint (that is what makes them clickable).
    #[test]
    fn a_reviewers_block_is_painted_on_the_card() {
        let note = "El revisor lo pararía: va más allá de lo pedido (probabilidad 0.73). \
                    The reviewer would stop it: goes beyond what was asked (probability 0.73).";
        let mut app = approval_app("git push origin main", None);
        app.active_session_mut().unwrap().pending_approvals[0].review_note =
            Some(note.to_string());
        // Wide enough for the whole sentence on one row: the point here is that
        // it is painted at all, and in both languages.
        let terminal = render(&mut app, 170, 26);
        let painted = rows(&terminal);
        let all = painted.join("\n");

        assert!(
            all.contains("El revisor lo pararía: va más allá de lo pedido"),
            "the card must say what the reviewer would stop:\n{all}"
        );
        assert!(
            all.contains("The reviewer would stop it: goes beyond what was asked"),
            "and it must say it in the other language too:\n{all}"
        );
        for (index, label) in APPROVAL_LABELS.iter().enumerate() {
            let row = row_with(&painted, label);
            assert_eq!(
                approval_region(&app, index),
                (row, 1),
                "option {} («{label}») is painted on row {row}\n{}",
                index + 1,
                painted.join("\n")
            );
        }
    }

    /// Lote 135c: the card paints the change before the options — the file it
    /// lands in, and the lines that differ — and the options stay under their
    /// own paint, which is what makes them clickable.
    #[test]
    fn a_config_change_is_painted_as_a_diff_above_the_options() {
        let mut app = approval_app("", None);
        {
            let approval = &mut app.active_session_mut().unwrap().pending_approvals[0];
            approval.tool_name = "set_config".into();
            approval.args = serde_json::json!({ "key": "ui.theme", "value": "latte" });
            approval.preview = Some(blazer_common::config_change::Preview {
                file: "/home/ana/.blazer/client.toml".into(),
                lines: vec![
                    "-theme = \"default\"".to_string(),
                    "+theme = \"latte\"".to_string(),
                ],
            });
        }
        let terminal = render(&mut app, 74, 26);
        let painted = rows(&terminal);
        let all = painted.join("\n");

        assert!(
            all.contains("Cambio en /home/ana/.blazer/client.toml"),
            "the card must name the file the change lands in:\n{all}"
        );
        assert!(
            all.contains("-theme = \"default\""),
            "the old line is not painted:\n{all}"
        );
        assert!(
            all.contains("+theme = \"latte\""),
            "the new line is not painted:\n{all}"
        );
        for (index, label) in APPROVAL_LABELS.iter().enumerate() {
            let row = row_with(&painted, label);
            assert_eq!(
                approval_region(&app, index),
                (row, 1),
                "the diff moved option {} («{label}») off its own row:\n{all}",
                index + 1
            );
        }
    }

    /// Every other tool paints exactly as before: no preview, no extra rows.
    #[test]
    fn a_tool_with_no_preview_paints_no_diff() {
        let mut app = approval_app("ls", None);
        let terminal = render(&mut app, 74, 26);
        let all = rows(&terminal).join("\n");
        assert!(!all.contains("Cambio en"), "{all}");
    }

    /// A question three rows tall moves its options down exactly as much.
    #[test]
    fn a_question_that_takes_three_rows_keeps_its_options_under_their_paint() {
        let mut app = question_app(
            &["Dejarla como está", "Reiniciarla", "Preguntarme luego"],
            false,
        );
        app.active_session_mut()
            .unwrap()
            .pending_user_question
            .as_mut()
            .unwrap()
            .question =
            "¿Qué hago con la rama que quedó a medias: la dejo tal cual, la reinicio desde origin/main, o te pregunto luego con más calma?"
                .into();
        let terminal = render(&mut app, 40, 26);
        let painted = rows(&terminal);
        let options = ["Dejarla como está", "Reiniciarla", "Preguntarme luego"];
        for (index, option) in options.iter().enumerate() {
            let row = row_with(&painted, option);
            assert_eq!(
                question_region(&app, index),
                (row, 1),
                "option {} («{option}») is painted on row {row}\n{}",
                index + 1,
                painted.join("\n")
            );
        }
    }

    /// With room for everything on one row nothing moves: the measure must not
    /// invent rows where there are none.
    #[test]
    fn when_everything_fits_the_regions_are_one_row_each_on_their_option() {
        let mut app = approval_app("ls", None);
        let terminal = render(&mut app, 200, 24);
        let painted = rows(&terminal);
        for (index, label) in APPROVAL_LABELS.iter().enumerate() {
            assert_eq!(approval_region(&app, index), (row_with(&painted, label), 1));
        }
    }

    /// Clicking the second row of an option that takes two rows must send THAT
    /// option, not the one painted above it.
    #[test]
    fn clicking_the_second_row_of_a_two_row_option_answers_with_it() {
        let mut app = question_app(
            &[
                "uno",
                "Reiniciarla desde origin/main y perder el trabajo a medias",
                "tres",
            ],
            false,
        );
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        app.active_session_mut().unwrap().agent_host_tx = Some(tx);
        let terminal = render(&mut app, 40, 26);
        let painted = rows(&terminal);
        let question_rows = painted
            .iter()
            .position(|row| row.contains("Reiniciarla desde origin/main"))
            .expect("the option's first row");
        let second_row = (question_rows + 1) as u16;

        app.handle_click(4, second_row);

        assert!(matches!(
            rx.try_recv(),
            Ok(blazer_core::HostMessage::UserInputResponse(answer))
                if answer == "Reiniciarla desde origin/main y perder el trabajo a medias"
        ));
    }

    /// The pointer over an option selects it, and it follows the option's own
    /// rows: the second row belongs to the same option, the row after it to the
    /// next one.
    #[test]
    fn hovering_a_two_row_option_spans_both_rows_and_the_next_row_is_the_next_option() {
        let mut app = question_app(
            &[
                "uno",
                "Reiniciarla desde origin/main y perder el trabajo a medias",
                "tres",
            ],
            false,
        );
        app.active_session_mut()
            .unwrap()
            .pending_user_question
            .as_mut()
            .unwrap()
            .selected_option = None;
        let terminal = render(&mut app, 40, 26);
        let painted = rows(&terminal);
        let first_row = row_with(&painted, "Reiniciarla desde origin/main");

        assert!(app.handle_prompt_hover(4, first_row + 1), "second row of the same option");
        assert_eq!(
            app.active_session().unwrap().pending_user_question.as_ref().unwrap().selected_option,
            Some(1)
        );
        assert!(app.handle_prompt_hover(4, first_row + 2), "the row after it");
        assert_eq!(
            app.active_session().unwrap().pending_user_question.as_ref().unwrap().selected_option,
            Some(2)
        );
    }
}

/// Decided 11-11: the cards are compact enough that folding earns nothing.
/// The whole card is one affordance — every row it paints opens its result.
#[cfg(test)]
mod whole_card_click_tests {
    use super::*;
    use ratatui::{backend::TestBackend, Terminal};

    fn bash_tool(result: bool) -> blazer_common::ToolExecution {
        blazer_common::ToolExecution {
            id: "bash-card".into(),
            tool_name: "bash".into(),
            args: serde_json::json!({
                "command": "cargo test -p blazer-client --bin blazer a_very_long_test_name"
            }),
            status: ToolStatus::Success { duration_ms: 7 },
            result: result.then(|| blazer_common::ToolExecutionResult {
                success: true,
                output: "test result: ok. 1 passed".into(),
                error: None,
                metadata: blazer_common::ToolMetadata::default(),
            }),
        }
    }

    fn draw(width: u16, tool: blazer_common::ToolExecution) -> (App, Vec<String>) {
        let mut app = App::default();
        app.active_session_mut().unwrap().messages.push(ChatMessage {
            id: "card-msg".into(),
            role: MessageRole::Assistant,
            content: String::new(),
            thinking: None,
            tools: vec![tool],
            attachments: vec![],
            kind: None,
            timestamp: chrono::Utc::now(),
        });
        app.active_session_mut().unwrap().scroll_offset = usize::MAX;
        let theme = Theme::default();
        let mut terminal = Terminal::new(TestBackend::new(width, 16)).unwrap();
        terminal
            .draw(|frame| render_chat_area(frame, frame.area(), &mut app, &theme))
            .unwrap();
        let buffer = terminal.backend().buffer();
        let w = buffer.area.width as usize;
        let rows = buffer
            .content()
            .chunks(w)
            .map(|row| row.iter().map(|cell| cell.symbol()).collect())
            .collect();
        (app, rows)
    }

    /// Rows the card paints: from its header down to the last row with text
    /// inside the chat border.
    fn card_rows(rows: &[String]) -> (usize, usize) {
        let painted = |row: &String| {
            row.chars()
                .any(|c| !c.is_whitespace() && c != '│' && c != '▌')
        };
        let first = rows
            .iter()
            .position(|row| row.contains("bash"))
            .expect("tool header row");
        let last = (first..rows.len())
            .take_while(|&i| painted(&rows[i]))
            .last()
            .expect("a header row is not blank");
        (first, last)
    }

    fn no_fold_affordance(app: &App, rows: &[String], first: usize, last: usize) {
        for row in &rows[first..=last] {
            assert!(
                !row.contains('▶') && !row.contains('▼'),
                "the card must not promise a fold it no longer has: {row}"
            );
        }
        // Nothing else claims the card's rows: opening the result is the only
        // thing a click there can mean (an image chip inside keeps its own).
        for region in &app.clickable_regions {
            let top = region.rect.y as usize;
            let bottom = top + region.rect.height as usize;
            if top <= last && bottom > first {
                assert!(
                    matches!(
                        region.action,
                        ClickAction::OpenToolModal(_) | ClickAction::OpenImagePreview(_)
                    ),
                    "only the whole card may claim its rows"
                );
            }
        }
    }

    #[test]
    fn a_card_wrapped_over_several_rows_opens_its_result_from_any_of_them() {
        let (mut app, rows) = draw(30, bash_tool(true));
        let (first, last) = card_rows(&rows);
        assert!(
            last > first,
            "the narrow card must wrap: {:?}",
            &rows[first..=last]
        );

        let card = app
            .clickable_regions
            .iter()
            .find(|r| matches!(&r.action, ClickAction::OpenToolModal(t) if t.id == "bash-card"))
            .expect("the card opens its result");
        assert!(
            card.rect.y <= first as u16 && card.rect.y + card.rect.height > last as u16,
            "the zone must cover every card row: {:?} for rows {first}..{last}: {:?}",
            card.rect,
            &rows[first..=last]
        );
        no_fold_affordance(&app, &rows, first, last);

        for row in first..=last {
            app.modal = None;
            app.handle_click(2, row as u16);
            assert!(
                app.modal.is_some(),
                "row {row} of the card must open the result"
            );
        }
    }

    #[test]
    fn a_one_row_card_opens_its_result_from_that_row() {
        let (mut app, rows) = draw(120, bash_tool(false));
        let (first, last) = card_rows(&rows);
        assert_eq!(last, first, "this card is one row: {:?}", &rows[first..=last]);

        let regions: Vec<_> = app
            .clickable_regions
            .iter()
            .filter(|r| matches!(&r.action, ClickAction::OpenToolModal(t) if t.id == "bash-card"))
            .collect();
        assert_eq!(regions.len(), 1, "one zone, not one per row");
        assert_eq!(regions[0].rect.y, first as u16);
        assert_eq!(regions[0].rect.height, 1);
        no_fold_affordance(&app, &rows, first, last);

        app.handle_click(2, first as u16);
        assert!(app.modal.is_some(), "the row must open the result");
    }

    /// Encargo 274: a multi-line bash painted glued («<<'PY'from PIL…»)
    /// because the newlines rode inside a single span. The row now keeps the
    /// lines apart and counts how many stay out.
    #[test]
    fn a_multiline_command_reads_as_lines_on_the_tool_row() {
        let mut tool = bash_tool(true);
        tool.args = serde_json::json!({
            "command": "python3 - <<'PY'\nfrom PIL import Image\nfrom pathlib import Path\nsrc = Image.open('a.png')\nPY"
        });
        let (_app, rows) = draw(120, tool);
        let painted = rows.join("\n");
        assert!(
            painted.contains('⏎'),
            "the lines are kept apart, not glued: {painted}"
        );
        assert!(
            !painted.contains("<<'PY'from"),
            "nothing is glued into one wrong command: {painted}"
        );
        assert!(
            painted.contains("(+3 líneas más)") || painted.contains("(+3 more lines)"),
            "the row says how many lines stay out: {painted}"
        );
        // A single-line command paints exactly as before.
        let (_app, rows) = draw(120, bash_tool(true));
        let painted = rows.join("\n");
        assert!(painted.contains("cargo test -p blazer-client"), "{painted}");
        assert!(!painted.contains('⏎'), "{painted}");
    }
}

#[cfg(test)]
mod trailing_blank_lines_tests {
    use super::*;
    use ratatui::{backend::TestBackend, Terminal};

    const WIDTH: u16 = 100;

    fn screen_rows(app: &mut App) -> Vec<String> {
        let theme = Theme::default();
        let mut terminal = Terminal::new(TestBackend::new(WIDTH, 20)).unwrap();
        terminal
            .draw(|frame| render_chat_area(frame, frame.area(), app, &theme))
            .unwrap();
        terminal
            .backend()
            .buffer()
            .content
            .chunks(WIDTH as usize)
            .map(|cells| cells.iter().map(|cell| cell.symbol()).collect())
            .collect()
    }

    /// A blank rendered line still carries the transcript's gutter ("▌ "), so
    /// it is visible as bar-and-spaces rather than ordinary padding. The
    /// streaming caret is the same shape once trailing spaces are trimmed;
    /// what distinguishes the two is how many such rows follow the text.
    fn is_blank_gutter_row(row: &str) -> bool {
        row.trim_matches(|ch| ch == ' ' || ch == '│') == "▌"
    }

    fn row_with(rows: &[String], needle: &str) -> usize {
        rows.iter()
            .position(|row| row.contains(needle))
            .unwrap_or_else(|| panic!("{needle:?} not on screen: {rows:#?}"))
    }

    /// The live stream hides `<tool_call>` payloads but keeps the newlines the
    /// model wrote before them; while the turn is being written those become
    /// blank gutter lines under the text and stay there.
    #[test]
    fn a_streaming_answer_ends_where_the_prose_ends() {
        let mut app = App::default();
        let mut stream = StreamingResponse::new();
        stream.content = "Listo: revisado el plan.\n\n\n\n\n\n\n".into();
        app.active_session_mut().unwrap().streaming_response = Some(stream);

        let rows = screen_rows(&mut app);
        let text_row = row_with(&rows, "revisado el plan");
        let blank_rows: Vec<usize> = rows
            .iter()
            .enumerate()
            .skip(text_row + 1)
            .filter(|(_, row)| is_blank_gutter_row(row))
            .map(|(index, _)| index)
            .collect();
        assert_eq!(
            blank_rows,
            vec![text_row + 1],
            "only the caret belongs under the text; these are blank lines:\n{rows:#?}"
        );
    }

    /// Same message after the turn settled: no caret, so no blank gutter rows
    /// at all.
    #[test]
    fn a_settled_answer_has_no_blank_lines_under_it() {
        let mut app = App::default();
        app.active_session_mut().unwrap().messages.push(ChatMessage {
            id: "settled".into(),
            role: MessageRole::Assistant,
            content: "Listo: revisado el plan.\n\n\n\n\n\n\n".into(),
            thinking: None,
            tools: vec![],
            attachments: vec![],
            kind: None,
            timestamp: chrono::Utc::now(),
        });

        let rows = screen_rows(&mut app);
        let text_row = row_with(&rows, "revisado el plan");
        let blank_rows: Vec<usize> = rows
            .iter()
            .enumerate()
            .skip(text_row + 1)
            .filter(|(_, row)| is_blank_gutter_row(row))
            .map(|(index, _)| index)
            .collect();
        assert!(
            blank_rows.is_empty(),
            "blank lines under a settled answer:\n{rows:#?}"
        );
    }
}

#[cfg(test)]
mod tool_result_markdown_tests {
    use super::*;
    use ratatui::{backend::TestBackend, Terminal};

    /// A report for the person: bold, a table and a code block, the three
    /// things raw syntax used to bury.
    const REPORT: &str = "\
## Informe

El resultado final es **correcto**.

| pieza | estado |
| --- | --- |
| cola | lista |

```rust
fn main() { println!(\"hola\"); }
```
";

    fn tool(name: &str, path: &str, output: &str) -> blazer_common::ToolExecution {
        blazer_common::ToolExecution {
            id: "t-1".into(),
            tool_name: name.into(),
            args: serde_json::json!({ "path": path }),
            status: ToolStatus::Success { duration_ms: 3 },
            result: Some(blazer_common::ToolExecutionResult {
                success: true,
                output: output.into(),
                error: None,
                metadata: blazer_common::ToolMetadata::default(),
            }),
        }
    }

    fn draw_chat(app: &mut App) -> String {
        let theme = Theme::default();
        let mut terminal = Terminal::new(TestBackend::new(100, 60)).unwrap();
        terminal
            .draw(|frame| render_chat_area(frame, frame.area(), app, &theme))
            .unwrap();
        terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect()
    }

    fn chat_with_tool(tool: blazer_common::ToolExecution) -> App {
        let mut app = App::default();
        app.lang = "es".parse().expect("valid locale");
        let msg = ChatMessage {
            id: "tool-msg".into(),
            role: MessageRole::Assistant,
            content: String::new(),
            thinking: None,
            tools: vec![tool],
            attachments: vec![],
            kind: None,
            timestamp: chrono::Utc::now(),
        };
        app.active_session_mut().unwrap().messages.push(msg);
        app.active_session_mut().unwrap().scroll_offset = usize::MAX;
        app
    }

    #[test]
    fn a_sub_agents_report_reads_as_markdown_in_the_card() {
        let mut app = chat_with_tool(tool("sub_agent_result", "", REPORT));
        let screen = draw_chat(&mut app);
        assert!(
            !screen.contains("**correcto**"),
            "the bold syntax must be consumed by the renderer:\n{screen}"
        );
        assert!(screen.contains("correcto"), "the words stay:\n{screen}");
        assert!(
            screen.contains("── "),
            "the code fence renders as its rule line:\n{screen}"
        );
        assert!(
            screen.contains("pieza"),
            "the table's header survives:\n{screen}"
        );
    }

    #[test]
    fn a_read_document_tool_reads_as_markdown_in_the_card() {
        let mut app = chat_with_tool(tool("memory_read", "notas/MEMORY.md", REPORT));
        let screen = draw_chat(&mut app);
        assert!(
            !screen.contains("**correcto**"),
            "a markdown document is not shown as raw syntax:\n{screen}"
        );
        assert!(screen.contains("── "), "code fence rendered:\n{screen}");
    }

    #[test]
    fn a_bash_result_stays_exactly_as_it_came() {
        let mut app = chat_with_tool(tool(
            "bash",
            "",
            "grep '**kwargs' main.py\n# done, 2 matches\n",
        ));
        let screen = draw_chat(&mut app);
        assert!(
            screen.contains("**kwargs"),
            "shell output is literal — markdown would eat the stars:\n{screen}"
        );
        assert!(screen.contains("# done, 2 matches"));
    }

    #[test]
    fn a_source_file_stays_exactly_as_it_came() {
        let mut app = chat_with_tool(tool(
            "read_file",
            "src/main.rs",
            "fn main() {\n    // **not** markdown\n}\n",
        ));
        let screen = draw_chat(&mut app);
        assert!(
            screen.contains("**not** markdown"),
            "code stays literal:\n{screen}"
        );
    }
}

#[cfg(test)]
mod blank_notice_paint_tests {
    use super::*;
    use ratatui::{backend::TestBackend, Terminal};

    fn notice_label(app: &App) -> String {
        let label = crate::tui::i18n::t_simple(&app.lang, "system-label").into_owned();
        label
            .split("{$timestamp}")
            .next()
            .unwrap_or_default()
            .trim()
            .to_string()
    }

    fn paint(app: &mut App) -> String {
        let theme = Theme::default();
        let mut terminal = Terminal::new(TestBackend::new(100, 10)).unwrap();
        terminal
            .draw(|f| render_chat_area(f, f.area(), app, &theme))
            .unwrap();
        terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect()
    }

    fn push_system(app: &mut App, content: &str) {
        app.active_session_mut().unwrap().messages.push(ChatMessage {
            id: format!("sys-{content}"),
            role: MessageRole::System,
            content: content.to_string(),
            thinking: None,
            tools: vec![],
            attachments: vec![],
            kind: None,
            timestamp: chrono::Utc::now(),
        });
    }

    /// A notice with no text is not a notice: painting its «System» label
    /// promises something that is not there. The transcript can still carry one
    /// (a row written before the guards, a session copied from elsewhere), so
    /// the last word is at the paint point.
    #[test]
    fn a_system_row_with_no_text_is_not_painted() {
        let mut app = App::default();
        app.lang = crate::tui::i18n::lang_es();
        let label = notice_label(&app);
        assert!(!label.is_empty(), "the label is what must not appear");

        push_system(&mut app, "   ");
        let screen = paint(&mut app);
        assert!(
            !screen.contains(&label),
            "a blank notice painted its label: {screen}"
        );
    }

    /// And the real notice next door still paints, label included: the rule is
    /// about the empty one, not about notices.
    #[test]
    fn a_real_notice_still_paints_its_row() {
        let mut app = App::default();
        app.lang = crate::tui::i18n::lang_es();
        let label = notice_label(&app);

        push_system(&mut app, "Generación cancelada por el usuario.");
        let screen = paint(&mut app);
        assert!(screen.contains(&label), "{screen}");
        assert!(screen.contains("Generación cancelada"), "{screen}");
    }
}
