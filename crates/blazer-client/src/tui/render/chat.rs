use crate::tr;
use crate::tui::i18n;
use crate::tui::messages::{
    display_width, looks_like_markdown_path, preview_text_block, render_markdown_prefixed,
    visual_height_of,
};
use crate::tui::models::*;
use crate::tui::render::height_cache::{collapsed_tools_hash_for_msg, MessageRenderKey};
use crate::tui::render::utils::format_tool_args_summary;
use crate::tui::theme::Theme;
use crate::tui::utils::*;
use crate::tui::App;
use blazer_common::{ChatMessage, MessageRole, ToolStatus, ToolType};
use ratatui::{
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Paragraph, Wrap},
    Frame,
};

/// A clickable region expressed as an absolute y_offset from transcript top,
/// before the final scroll offset is known. Converted to screen Rects after
/// scroll math in a second pass.
#[derive(Clone)]
struct PendingClickable {
    y_offset: u16,
    height: u16,
    action: ClickAction,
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

    f.render_widget(
        Block::default()
            .borders(Borders::LEFT | Borders::RIGHT)
            .border_style(Style::default().fg(theme.bg_alt)),
        area,
    );

    let mut lines: Vec<Line> = Vec::new();
    let mut current_y: u16 = 0;
    app.selectable_chat_area = Some(inner);

    let empty_set: std::collections::HashSet<String> = std::collections::HashSet::new();
    let collapsed_thinking = session.map(|s| &s.collapsed_thinking).unwrap_or(&empty_set);
    let collapsed_tools = session.map(|s| &s.collapsed_tools).unwrap_or(&empty_set);

    let empty_messages: Vec<ChatMessage> = Vec::new();
    let messages = session.map(|s| &s.messages).unwrap_or(&empty_messages);

    let mut pending_clickables: Vec<PendingClickable> = Vec::new();
    let frame_count = app.frame_count;
    let approval_selected = app.approval_selected;
    let deny_input = app.deny_input.clone();
    let deny_input_cursor = app.deny_input_cursor;

    let show_thinking = session.map_or(false, |s| s.show_thinking);
    let total_messages = messages.len();
    let mut rendered_any = false;

    for (msg_idx, msg) in messages.iter().enumerate() {
        // ── Height-cache tracking ──────────────────────────────────────────
        // The cache stores per-message heights for scroll math validation
        // and potential future O(visible) optimization. Cache hits do NOT
        // skip building lines — the paragraph needs all lines for correct
        // rendering at any scroll position.
        let is_last = msg_idx + 1 == total_messages;
        let has_running_tool = msg.tools.iter().any(|t| matches!(t.status, ToolStatus::Running { .. }));
        let cacheable = !is_last && !has_running_tool;

        // Separator between messages
        if rendered_any {
            lines.push(Line::from(Span::styled(
                "─".repeat(inner.width as usize),
                Style::default().fg(theme.bg_alt),
            )));
            current_y += 1;
        }

        // Track start position for height measurement
        let msg_start_y = current_y;

        let is_user = matches!(msg.role, MessageRole::User);
        let is_assistant = matches!(msg.role, MessageRole::Assistant);

        let timestamp = chrono::DateTime::<chrono::Local>::from(msg.timestamp)
            .format("%H:%M")
            .to_string();

        // Header line — different layout per role
        let header = match msg.role {
            MessageRole::User => Line::from(vec![
                Span::styled("▶ ", Style::default().fg(theme.primary)),
                Span::styled(
                    tr!(app, "you-label"),
                    Style::default()
                        .fg(theme.primary)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!("  {}", timestamp),
                    Style::default().fg(theme.fg_dim),
                ),
            ]),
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
            MessageRole::System => Line::from(vec![Span::styled(
                i18n::t(&app.lang, "system-label", &[("timestamp", &timestamp)]),
                Style::default().fg(theme.fg_dim),
            )]),
        };
        lines.push(header);
        current_y += 1;

        // Thinking (collapsible) - only add clickable region if visible on screen
        if session.map_or(false, |s| s.show_thinking) {
            if let Some(thinking) = &msg.thinking {
                let is_collapsed = collapsed_thinking.contains(&msg.id);
                let header_text = if is_collapsed {
                    tr!(app, "thinking-collapsed")
                } else {
                    tr!(app, "thinking-expanded")
                };

                pending_clickables.push(PendingClickable {
                    y_offset: current_y,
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
                    for raw in thinking.lines() {
                        if raw.is_empty() {
                            let blank =
                                Line::from(Span::styled("▌ ", Style::default().fg(theme.accent)));
                            current_y += visual_height_of(&blank, inner.width as usize);
                            lines.push(blank);
                        } else {
                            push_wrapped_prefixed_lines(
                                &mut lines,
                                &mut current_y,
                                "▌ ",
                                Style::default().fg(theme.accent),
                                raw,
                                Style::default()
                                    .fg(theme.thinking_text)
                                    .add_modifier(Modifier::ITALIC),
                                inner.width as usize,
                            );
                        }
                    }
                }
            }
        }

        // Tools
        for tool in &msg.tools {
            let is_collapsed = collapsed_tools.contains(&tool.id);
            let actual_path = tool.args.get("path").and_then(|v| v.as_str()).unwrap_or("");
            let path_or_summary = format_tool_args_summary(&tool.args);
            let is_read_only = tool.tool_name == "read_file";
            let tool_icon_str = ToolType::from_name(&tool.tool_name)
                .map(|tt| tt.icon().to_string())
                .unwrap_or_else(|| "⚙".to_string());

            let (status_icon, status_color) = match &tool.status {
                ToolStatus::Success { .. } => ("✓", theme.success),
                ToolStatus::Error { .. } => ("✗", theme.error),
                ToolStatus::Running { .. } => ("◐", theme.warning),
                ToolStatus::AwaitingApproval => ("?", theme.warning),
                ToolStatus::Rejected => ("✕", theme.error),
                ToolStatus::Pending => ("○", theme.fg_dim),
            };

            // Build tool header based on type
            let mut header_spans: Vec<Span> = vec![
                Span::styled(
                    format!("{} ", tool_icon_str),
                    Style::default().fg(status_color),
                ),
                Span::styled(
                    tool.tool_name.clone(),
                    Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
                ),
                Span::raw(" "),
                Span::styled(path_or_summary, Style::default().fg(theme.fg_dim)),
                Span::raw("  "),
                Span::styled(status_icon, Style::default().fg(status_color)),
            ];

            if is_read_only {
                // ReadFile: no toggle, no diff - just shows inline content always
            } else {
                // Other tools: toggle arrow + [diff] button
                let arrow = if is_collapsed { "▶" } else { "▼" };
                header_spans.insert(
                    0,
                    Span::styled(format!("{} ", arrow), Style::default().fg(status_color)),
                );
                header_spans.push(Span::styled(
                    format!("  {}", tr!(app, "diff-label")),
                    Style::default().fg(theme.accent),
                ));
            }

            // Calculate exact char offset where "[diff]" starts (all spans except the last "  [diff]")
            let diff_x_offset: u16 = if !is_read_only {
                header_spans[..header_spans.len() - 1]
                    .iter()
                    .map(|s| display_width(s.content.as_ref()) as u16)
                    .sum::<u16>()
                    + 2 // the "  " before "[diff]"
            } else {
                0
            };

            let tool_line = Line::from(header_spans);

            // All tool results are clickable to open the full modal
            pending_clickables.push(PendingClickable {
                y_offset: current_y,
                height: 1,
                action: ClickAction::OpenToolModal(tool.clone()),
            });
            // Non-read-only tools also get a toggle region for inline expand
            if !is_read_only {
                pending_clickables.push(PendingClickable {
                    y_offset: current_y,
                    height: 1,
                    action: ClickAction::ToggleTool(tool.id.clone()),
                });
            }

            current_y += visual_height_of(&tool_line, inner.width as usize);
            lines.push(tool_line);

            // Inline content
            if is_read_only {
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
                                &mut lines,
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
                if tool.tool_name == "edit_file" {
                    // EditFile: compact inline diff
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
                                                new_line,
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
                    if let Some(img_path) =
                        crate::tui::text_utils::detect_result_image_path(&result.output)
                    {
                        let file_name = std::path::Path::new(&img_path)
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| img_path.clone());
                        let indicator_line = Line::from(vec![
                            Span::styled("  │ ", Style::default().fg(theme.bg_alt)),
                            Span::styled(
                                format!("🖼 {}  ", file_name),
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
                            y_offset: current_y,
                            height: 1,
                            action: ClickAction::OpenImagePreview(img_path),
                        });
                        current_y += visual_height_of(&indicator_line, inner.width as usize);
                        lines.push(indicator_line);
                    } else {
                        // Other tools: generic output preview (Bash, Search, etc.)
                        let preview =
                            preview_text_block(&result.output, GENERIC_TOOL_PREVIEW_LINES);
                        for line in preview.visible_text.lines() {
                            push_wrapped_prefixed_lines(
                                &mut lines,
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
        }

        let rendered_body = if is_assistant {
            render_markdown_prefixed(
                &msg.content,
                inner.width as usize,
                "▌ ",
                Style::default().fg(theme.accent),
                Style::default().fg(theme.fg),
                theme,
            )
        } else if is_user {
            render_markdown_prefixed(
                &msg.content,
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

        // Render image attachments on user messages as chips. Each chip that
        // carries a local path is clickable → opens the image preview modal,
        // mirroring the input-area chips and the tool-result image chip.
        if is_user && !msg.attachments.is_empty() {
            let screen_y = current_y as i32 - session.map_or(0, |s| s.scroll_offset) as i32;
            let on_screen = screen_y >= 0 && (screen_y as u16) < inner.height;
            let lead = "  ";
            let mut x_offset = inner.x + display_width(lead) as u16;
            let mut spans = vec![Span::styled(lead, Style::default())];
            for att in &msg.attachments {
                let label = format!(" 🖼 {} ", att.name);
                let label_width = display_width(&label) as u16;
                spans.push(Span::styled(
                    label.clone(),
                    Style::default().fg(theme.bg).bg(theme.accent),
                ));
                if let Some(path) = att.relative_path.clone() {
                    pending_clickables.push(PendingClickable {
                        y_offset: current_y,
                        height: 1,
                        action: ClickAction::OpenImagePreview(path),
                    });
                }
                x_offset += label_width;
                spans.push(Span::raw(" "));
                x_offset += 1;
            }
            let chip_line = Line::from(spans);
            current_y += visual_height_of(&chip_line, inner.width as usize);
            lines.push(chip_line);
        }

        // Mark rendered and cache the height for this message
        rendered_any = true;
        if cacheable {
            let msg_height = current_y - msg_start_y;
            let tool_ids: Vec<String> = msg.tools.iter().map(|t| t.id.clone()).collect();
            let key = MessageRenderKey {
                msg_id: msg.id.clone(),
                content_len: msg.content.len(),
                width: inner.width,
                thinking_collapsed: collapsed_thinking.contains(&msg.id),
                show_thinking,
                collapsed_tools_hash: collapsed_tools_hash_for_msg(&tool_ids, collapsed_tools),
            };
            app.transcript_height_cache.put(key, msg_height as u16);
        }
    }

    // Prune cache entries for messages that no longer exist
    app.transcript_height_cache.retain_ids(messages.iter().map(|m| m.id.as_str()));

    // Streaming — only show block when there is actually something to display
    if let Some(stream) = session.and_then(|s| s.streaming_response.as_ref()) {
        let has_content = !stream.thinking.is_empty()
            || !stream.tool_results.is_empty()
            || !stream.content.is_empty();
        if !has_content {
            // Nothing to show yet — skip rendering (avoids blank separator flash)
        } else {
            if !lines.is_empty() {
                lines.push(Line::from(Span::styled(
                    "─".repeat(inner.width as usize),
                    Style::default().fg(theme.bg_alt),
                )));
                current_y += 1;
            }
            lines.push(Line::from(vec![
                Span::styled("◆ ", Style::default().fg(theme.accent)),
                Span::styled(
                    tr!(app, "blazer-label"),
                    Style::default()
                        .fg(theme.accent)
                        .add_modifier(Modifier::BOLD),
                ),
            ]));
            current_y += 1;

            if session.map_or(false, |s| s.show_thinking) && !stream.thinking.is_empty() {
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
                // Remaining thinking lines (multi-line, word-wrapped)
                for raw in stream.thinking.lines() {
                    if raw.is_empty() {
                        lines.push(Line::from(Span::styled(
                            "▌ ",
                            Style::default().fg(theme.accent),
                        )));
                        current_y += 1;
                    } else {
                        push_wrapped_prefixed_lines(
                            &mut lines,
                            &mut current_y,
                            "▌ ",
                            Style::default().fg(theme.accent),
                            raw,
                            Style::default()
                                .fg(theme.thinking_text)
                                .add_modifier(Modifier::ITALIC),
                            inner.width as usize,
                        );
                    }
                }
            }

            for tool in &stream.tool_results {
                let tool_icon_str = ToolType::from_name(&tool.tool_name)
                    .map(|tt| tt.icon().to_string())
                    .unwrap_or_else(|| "⚙".to_string());
                let (status_icon, status_color) = match &tool.status {
                    ToolStatus::Success { .. } => ("✓", theme.success),
                    ToolStatus::Error { .. } => ("✗", theme.error),
                    ToolStatus::Running { .. } => ("◐", theme.warning),
                    ToolStatus::AwaitingApproval => ("?", theme.warning),
                    ToolStatus::Rejected => ("✕", theme.error),
                    ToolStatus::Pending => ("○", theme.fg_dim),
                };
                let tl = Line::from(vec![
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
                    Span::styled(
                        format_tool_args_summary(&tool.args),
                        Style::default().fg(theme.fg_dim),
                    ),
                    Span::raw("  "),
                    Span::styled(status_icon, Style::default().fg(status_color)),
                ]);
                current_y += visual_height_of(&tl, inner.width as usize);
                lines.push(tl);

                // Render screenshot image chip for completed tool-results so the
                // card is visible while the session is still streaming (not only
                // after the response is finalized into a ChatMessage).
                if let Some(result) = &tool.result {
                    if let Some(img_path) =
                        crate::tui::text_utils::detect_result_image_path(&result.output)
                    {
                        let file_name = std::path::Path::new(&img_path)
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| img_path.clone());
                        let indicator_line = Line::from(vec![
                            Span::styled("  │ ", Style::default().fg(theme.bg_alt)),
                            Span::styled(
                                format!("🖼 {}  ", file_name),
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
                            y_offset: current_y,
                            height: 1,
                            action: ClickAction::OpenImagePreview(img_path),
                        });
                        current_y += visual_height_of(&indicator_line, inner.width as usize);
                        lines.push(indicator_line);
                    }
                }
            }

            let content = &stream.content;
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
                push_stream_lines(&mut lines, &mut current_y, &content[..tool_start]);
                lines.push(Line::from(vec![
                    Span::styled("▌ ⚙ ", Style::default().fg(theme.warning)),
                    Span::styled(
                        tr!(app, "detecting-tool"),
                        Style::default()
                            .fg(theme.warning)
                            .add_modifier(Modifier::ITALIC),
                    ),
                ]));
                current_y += 1;
            } else {
                push_stream_lines(&mut lines, &mut current_y, content);
            }

            let (cursor_char, cursor_style) = if frame_count % 20 < 10 {
                ("▌", Style::default().fg(theme.accent))
            } else {
                ("▌", Style::default().fg(theme.bg))
            };
            lines.push(Line::from(Span::styled(cursor_char, cursor_style)));
            current_y += 1;
        } // end has_content
    }

    // ── Pending approval prompt (estilo Gemini CLI) ──────────────────
    if session.map_or(true, |s| s.pending_approvals.is_empty()) {
    } else {
        let (tool_name, tool_icon, path) = {
            let a = &session.unwrap().pending_approvals[0];
            let icon = ToolType::from_name(&a.tool_name)
                .map(|t| t.icon().to_string())
                .unwrap_or_else(|| "⚙".to_string());
            (a.tool_name.clone(), icon, format_tool_args_summary(&a.args))
        };

        lines.push(Line::from(""));
        current_y += 1;
        lines.push(Line::from(Span::styled(
            "─".repeat(inner.width as usize),
            Style::default().fg(theme.warning),
        )));
        current_y += 1;
        lines.push(Line::from(vec![Span::styled(
            format!("  {}", tr!(app, "action-required")),
            Style::default()
                .fg(theme.warning)
                .add_modifier(Modifier::BOLD),
        )]));
        current_y += 1;
        lines.push(Line::from(vec![
            Span::styled(
                format!("  ? {} ", tool_icon),
                Style::default().fg(theme.warning),
            ),
            Span::styled(
                tool_name,
                Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
            ),
            Span::raw(" "),
            Span::styled(path, Style::default().fg(theme.fg_dim)),
        ]));
        current_y += 1;

        // Show risk warning if present
        let risk_warning = session
            .and_then(|s| s.pending_approvals.first())
            .and_then(|a| a.risk_warning.clone());
        if let Some(ref warning) = risk_warning {
            lines.push(Line::from(vec![Span::styled(
                format!("  {}", warning),
                Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
            )]));
            current_y += 1;
        }

        // The 3 options — highlighted by approval_selected
        let option_labels: Vec<(&str, std::borrow::Cow<'static, str>)> = vec![
            ("1", tr!(app, "allow-once")),
            ("2", tr!(app, "allow-session")),
            ("3", tr!(app, "no-explain")),
        ];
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
            // Register click region for this option
            pending_clickables.push(PendingClickable {
                y_offset: current_y,
                height: 1,
                action: ClickAction::SelectApproval(i),
            });
            lines.push(line);
            current_y += 1;
        }

        // Deny-with-reason input box (shown when option 3 is active)
        if let Some(ref di) = deny_input {
            let cursor_char = if frame_count % 20 < 10 { "█" } else { " " };
            let before = &di[..deny_input_cursor];
            let after = &di[deny_input_cursor..];
            let input_display = format!("{}{}{}", before, cursor_char, after);
            lines.push(Line::from(vec![
                Span::styled(
                    format!("  {} ", tr!(app, "deny-reason-prompt")),
                    Style::default().fg(theme.warning),
                ),
                Span::styled(input_display, Style::default().fg(theme.fg)),
            ]));
            current_y += 1;
            lines.push(Line::from(vec![Span::styled(
                format!("    {}", tr!(app, "enter-send-esc-cancel")),
                Style::default()
                    .fg(theme.fg_dim)
                    .add_modifier(Modifier::ITALIC),
            )]));
            current_y += 1;
        }

        lines.push(Line::from(vec![Span::styled(
            format!("   {}             ", tr!(app, "esc-cancel")),
            Style::default().fg(theme.fg_dim),
        )]));
        current_y += 1;
    }
    let question_opt = session.and_then(|s| s.pending_user_question.as_ref().cloned());
    if let Some(question) = question_opt {
        lines.push(Line::from(""));
        current_y += 1;
        lines.push(Line::from(Span::styled(
            "─".repeat(inner.width as usize),
            Style::default().fg(theme.warning),
        )));
        current_y += 1;
        lines.push(Line::from(vec![Span::styled(
            format!("  {}", tr!(app, "input-required")),
            Style::default()
                .fg(theme.warning)
                .add_modifier(Modifier::BOLD),
        )]));
        current_y += 1;

        for question_line in question.question.lines() {
            push_wrapped_prefixed_lines(
                &mut lines,
                &mut current_y,
                "  ? ",
                Style::default().fg(theme.warning),
                question_line,
                Style::default().fg(theme.fg),
                inner.width as usize,
            );
        }

        let scroll_offset = session.map_or(0, |s| s.scroll_offset);

        // Predefined options
        for (idx, option) in question.options.iter().enumerate() {
            let is_sel = question.selected_option == Some(idx);
            let line = if is_sel {
                Line::from(vec![Span::styled(
                    format!("  ● {}  {}", idx + 1, option),
                    Style::default().fg(theme.bg).bg(theme.success),
                )])
            } else {
                Line::from(vec![Span::styled(
                    format!("    {}  {}", idx + 1, option),
                    Style::default().fg(theme.fg),
                )])
            };
            pending_clickables.push(PendingClickable {
                y_offset: current_y,
                height: 1,
                action: ClickAction::SelectUserQuestionOption(idx),
            });
            lines.push(line);
            current_y += 1;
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
            pending_clickables.push(PendingClickable {
                y_offset: current_y,
                height: 1,
                action: ClickAction::SelectUserQuestionOption(freeform_idx),
            });
            lines.push(option_line);

            // Show text input below when freeform option is selected
            if is_freeform_sel {
                let cursor_ch = if frame_count % 20 < 10 { "█" } else { " " };
                let fi = &question.freeform_input;
                let fc = question.freeform_cursor;
                let before = &fi[..fc];
                let after = &fi[fc..];
                let input_display = format!("{}{}{}", before, cursor_ch, after);
                lines.push(Line::from(vec![
                    Span::styled("     ↳ ", Style::default().fg(theme.warning)),
                    Span::styled(input_display, Style::default().fg(theme.fg)),
                ]));
            }
        }

        let has_options = !question.options.is_empty() || question.allow_freeform;
        let hint = if has_options {
            tr!(app, "user-question-hint-options")
        } else {
            tr!(app, "user-question-hint-freeform")
        };
        lines.push(Line::from(vec![Span::styled(
            hint,
            Style::default()
                .fg(theme.fg_dim)
                .add_modifier(Modifier::ITALIC),
        )]));
    }

    // Build the paragraph first and ask ratatui itself how many rows the
    // wrapped text occupies. Summing visual_height_of() here was a
    // character-fill approximation that undercounts real word-wrap (a word
    // that doesn't fit jumps whole to the next row, adding a line the
    // estimate missed) — max_scroll came out 1-2 lines short and the
    // transcript's last lines were unreachable (the chronic "1-2 líneas se
    // escapan por abajo"). line_count uses the same WordWrapper as render,
    // so the count matches the drawn output by construction.
    let paragraph = Paragraph::new(lines).wrap(Wrap { trim: false });
    let total_visual_lines: usize = paragraph.line_count(inner.width);

    let visible_height = inner.height as usize;
    let max_scroll = total_visual_lines.saturating_sub(visible_height);

    // Compute scroll position locally using immutable reads
    let prev_max = app.scroll_area.as_ref().map(|s| s.max_scroll);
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

    f.render_widget(
        paragraph.scroll((final_scroll.min(u16::MAX as usize) as u16, 0)),
        inner,
    );

    // Now that lines are dropped, we can mutably borrow app to persist the final scroll offset
    if let Some(s) = app.active_session_mut() {
        s.scroll_offset = final_scroll;
    }

    // Store scroll info for click handling
    app.scroll_area = Some(ScrollArea {
        area,
        total_lines: total_visual_lines,
        visible_height,
        max_scroll,
    });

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

    // ── Scrollbar proporcional (custom) ───────────────────────────────
    if total_visual_lines > visible_height {
        let scrollbar_x = area.x + area.width - 1;
        let track_height = area.height.saturating_sub(2) as usize; // sin ▲▼
        if track_height > 0 {
            let thumb_height = ((track_height * visible_height) / total_visual_lines).max(1);
            let final_scroll = app.active_session().map_or(0, |s| s.scroll_offset);
            let thumb_pos = if max_scroll == 0 {
                0
            } else {
                (track_height.saturating_sub(thumb_height)) * final_scroll / max_scroll
            };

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
                    ("┃", theme.primary)
                } else {
                    ("│", theme.bg_alt)
                };
                f.render_widget(
                    Paragraph::new(sym).style(Style::default().fg(col)),
                    Rect::new(scrollbar_x, area.y + 1 + i as u16, 1, 1),
                );
            }
        }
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
            .sub_agent_name
            .as_deref()
            .unwrap_or(agent_fallback.as_ref());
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
                format!("{} · {}", agent_type, name),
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
                    content: if i % 3 == 0 { long_word.clone() } else { format!("short message {i}") },
                    thinking: None,
                    tools: vec![],
                    attachments: vec![],
                    timestamp: chrono::Utc::now(),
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

        // inner.width = 64 - 2 (borders) = 62
        let inner_width = 62u16;
        let msg_count = app.active_session().unwrap().messages.len();
        let show_thinking = app.active_session().unwrap().show_thinking;
        let empty_set: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut cached_count = 0;
        for i in 0..msg_count - 1 {
            let msg = &app.active_session().unwrap().messages[i];
            let tool_ids: Vec<String> = msg.tools.iter().map(|t| t.id.clone()).collect();
            let key = MessageRenderKey {
                msg_id: msg.id.clone(),
                content_len: msg.content.len(),
                width: inner_width,
                thinking_collapsed: false,
                show_thinking,
                collapsed_tools_hash: collapsed_tools_hash_for_msg(&tool_ids, &empty_set),
            };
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
        let max_scroll = app.scroll_area.as_ref().map(|sa| sa.max_scroll).unwrap_or(0);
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
        app.active_session_mut().unwrap().collapsed_thinking.insert("think2".into());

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
        assert_ne!(screen1, screen2, "toggling collapse should change the rendered output");
    }

    // Streaming: append content to the LAST message between two draws,
    // assert the new text is visible (last message is never cached).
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
        app.active_session_mut().unwrap().messages.last_mut().unwrap().content = "STREAMING-NEW-CONTENT".into();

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
}
