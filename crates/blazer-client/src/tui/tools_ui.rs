use super::i18n;
use super::theme::Theme;
use super::App;
use ratatui::{
    layout::{Alignment, Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Clear, Paragraph, Wrap},
};

#[derive(Clone)]
pub struct ToolModal {
    pub tool_name: String,
    pub tool_icon: String,
    pub file_path: String,
    pub status: String,
    pub duration: String,
    pub diff_lines: Vec<DiffLine>,
    pub left_lines: Vec<DiffLine>,
    pub right_lines: Vec<DiffLine>,
    pub output_lines: Vec<String>,
    /// The output is markdown written by an agent (a subagent's report), not
    /// text produced by a command or read out of a file. It is the tool's
    /// NAME that says which, never the content: a `#` in a script is a
    /// comment and would become a heading if guessed from the text.
    pub output_markdown: bool,
    pub is_diff: bool,
    pub is_creation: bool,
}

#[derive(Clone)]
pub struct DiffLine {
    pub line_number: Option<usize>,
    pub content: String,
    pub diff_type: DiffType,
}

#[derive(Clone, PartialEq, Debug)]
pub enum DiffType {
    Context,
    Added,
    Removed,
    #[allow(dead_code)]
    Header,
}

/// A unified diff parsed into the shapes the UI needs: side-by-side columns
/// (`left`/`right`) for the expanded modal, and an ordered `inline` marker list
/// for the compact in-timeline preview.
pub struct ParsedDiff {
    pub left: Vec<DiffLine>,
    pub right: Vec<DiffLine>,
    pub inline: Vec<(char, String)>,
}

/// Parse a unified diff (as produced by `blazer_core::diff::format_unified_diff`,
/// which `edit_file` now returns) into renderable rows. Skips `---`/`+++`/`@@`
/// headers and any leading non-diff summary lines (e.g. "Edited path (+1 -1)").
pub fn parse_unified_diff(diff: &str) -> ParsedDiff {
    let mut left = Vec::new();
    let mut right = Vec::new();
    let mut inline = Vec::new();
    let mut old_ln = 0usize;
    let mut new_ln = 0usize;
    let mut seen_hunk = false;

    for line in diff.lines() {
        if line.starts_with("@@") {
            // "@@ -old_start,old_count +new_start,new_count @@"
            let nums: Vec<&str> = line.split_whitespace().collect();
            if nums.len() >= 3 {
                old_ln = nums[1]
                    .trim_start_matches('-')
                    .split(',')
                    .next()
                    .and_then(|n| n.parse().ok())
                    .unwrap_or(old_ln);
                new_ln = nums[2]
                    .trim_start_matches('+')
                    .split(',')
                    .next()
                    .and_then(|n| n.parse().ok())
                    .unwrap_or(new_ln);
            }
            // Separate non-contiguous hunks (e.g. a multi-edit touching distant
            // line ranges) with a visual gap row on both columns and inline.
            if seen_hunk {
                left.push(DiffLine {
                    line_number: None,
                    content: "⋯".to_string(),
                    diff_type: DiffType::Header,
                });
                right.push(DiffLine {
                    line_number: None,
                    content: "⋯".to_string(),
                    diff_type: DiffType::Header,
                });
                inline.push(('~', "⋯".to_string()));
            }
            seen_hunk = true;
            continue;
        }
        if line.starts_with("---") || line.starts_with("+++") {
            continue;
        }
        match line.chars().next() {
            Some('+') => {
                let content = line[1..].to_string();
                right.push(DiffLine {
                    line_number: Some(new_ln),
                    content: content.clone(),
                    diff_type: DiffType::Added,
                });
                new_ln += 1;
                inline.push(('+', content));
            }
            Some('-') => {
                let content = line[1..].to_string();
                left.push(DiffLine {
                    line_number: Some(old_ln),
                    content: content.clone(),
                    diff_type: DiffType::Removed,
                });
                old_ln += 1;
                inline.push(('-', content));
            }
            Some(' ') => {
                let content = line[1..].to_string();
                left.push(DiffLine {
                    line_number: Some(old_ln),
                    content: content.clone(),
                    diff_type: DiffType::Context,
                });
                right.push(DiffLine {
                    line_number: Some(new_ln),
                    content: content.clone(),
                    diff_type: DiffType::Context,
                });
                old_ln += 1;
                new_ln += 1;
                inline.push((' ', content));
            }
            // Summary/blank/other lines are not part of the diff body.
            _ => {}
        }
    }

    ParsedDiff {
        left,
        right,
        inline,
    }
}

#[cfg(test)]
mod diff_parse_tests {
    use super::*;

    #[test]
    fn parses_sides_and_inline_from_unified_diff() {
        let diff = "Edited code.rs (+1 -1)\n--- code.rs\n+++ code.rs\n@@ -1,3 +1,3 @@\n fn main() {\n-    old();\n+    new();\n }\n";
        let parsed = parse_unified_diff(diff);

        // inline preserves order with markers
        assert_eq!(parsed.inline[0], (' ', "fn main() {".to_string()));
        assert_eq!(parsed.inline[1], ('-', "    old();".to_string()));
        assert_eq!(parsed.inline[2], ('+', "    new();".to_string()));

        // removed line only on the left, added only on the right
        assert!(parsed
            .left
            .iter()
            .any(|d| d.content == "    old();" && d.diff_type == DiffType::Removed));
        assert!(parsed
            .right
            .iter()
            .any(|d| d.content == "    new();" && d.diff_type == DiffType::Added));
        // context appears on both sides
        assert!(parsed.left.iter().any(|d| d.content == "fn main() {"));
        assert!(parsed.right.iter().any(|d| d.content == "fn main() {"));
        // summary line is not treated as a diff row
        assert!(!parsed.inline.iter().any(|(_, c)| c.starts_with("Edited")));
    }

    #[test]
    fn inserts_separator_between_non_contiguous_hunks() {
        let diff = "@@ -1,2 +1,2 @@\n a\n-b\n+B\n@@ -10,2 +10,2 @@\n j\n-k\n+K\n";
        let parsed = parse_unified_diff(diff);
        // One separator row on each side between the two hunks.
        assert_eq!(
            parsed
                .left
                .iter()
                .filter(|d| d.diff_type == DiffType::Header)
                .count(),
            1
        );
        assert!(parsed.inline.iter().any(|(m, _)| *m == '~'));
        // No separator before the first hunk.
        assert_ne!(
            parsed.left.first().map(|d| &d.diff_type),
            Some(&DiffType::Header)
        );
    }
}

/// Render tool modal with diff view.
pub fn render_tool_modal(f: &mut ratatui::Frame, app: &App, modal: &ToolModal, theme: &Theme) {
    let area = f.area();

    let modal_width = (area.width as f32 * 0.85) as u16;
    let modal_height = (area.height as f32 * 0.8) as u16;
    let modal_x = (area.width - modal_width) / 2;
    let modal_y = (area.height - modal_height) / 2;
    let modal_area = Rect::new(modal_x, modal_y, modal_width, modal_height);

    f.render_widget(Clear, modal_area);

    let title = format!(" {} {} ", modal.tool_icon, modal.tool_name);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(theme.primary))
        .title(Span::styled(
            title,
            Style::default()
                .fg(theme.primary)
                .add_modifier(Modifier::BOLD),
        ))
        .title_alignment(Alignment::Left)
        .style(Style::default().bg(theme.bg));

    let inner = block.inner(modal_area);
    f.render_widget(block, modal_area);

    let header_area = Rect::new(inner.x, inner.y, inner.width, 2);
    let header = vec![
        Line::from(vec![
            Span::styled(
                format!("{} ", i18n::t_simple(&app.lang, "tool-modal-file")),
                Style::default().fg(theme.fg_dim),
            ),
            Span::styled(&modal.file_path, Style::default().fg(theme.fg)),
            Span::raw("    "),
            Span::styled(&modal.status, Style::default().fg(theme.success)),
            Span::raw("  "),
            Span::styled(&modal.duration, Style::default().fg(theme.fg_dim)),
        ]),
        Line::from(Span::styled(
            "─".repeat(inner.width as usize),
            Style::default().fg(theme.bg_alt),
        )),
    ];
    f.render_widget(Paragraph::new(header), header_area);

    let content_area = Rect::new(
        inner.x,
        inner.y + 2,
        inner.width,
        inner.height.saturating_sub(3),
    );

    if modal.is_diff && !modal.is_creation {
        let diff_chunks = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
            .split(content_area);

        render_diff_column(
            f,
            diff_chunks[0],
            &modal.left_lines,
            app.modal_scroll,
            theme,
            &i18n::t_simple(&app.lang, "tool-modal-original"),
        );
        render_diff_column(
            f,
            diff_chunks[1],
            &modal.right_lines,
            app.modal_scroll,
            theme,
            &i18n::t_simple(&app.lang, "tool-modal-new"),
        );
    } else if modal.is_creation {
        render_diff_column(
            f,
            content_area,
            &modal.right_lines,
            app.modal_scroll,
            theme,
            &i18n::t_simple(&app.lang, "tool-modal-new-file"),
        );
    } else if !modal.output_lines.is_empty() {
        // A subagent's report is markdown and this is where it is read: it goes
        // through the same formatter as the model's own messages, so headings,
        // lists, tables and code read as themselves instead of as their syntax.
        // Everything else — a command's output, a file — is text, keeps its
        // line numbers and stays exactly as it came.
        let lines: Vec<Line> = if modal.output_markdown {
            super::messages::render_markdown_prefixed(
                &modal.output_lines.join("\n"),
                content_area.width as usize,
                "",
                Style::default(),
                Style::default().fg(theme.fg),
                theme,
            )
        } else {
            modal
                .output_lines
                .iter()
                .enumerate()
                .map(|(i, line)| {
                    Line::from(vec![
                        Span::styled(format!("{:4} ", i + 1), Style::default().fg(theme.fg_dim)),
                        Span::styled(line.clone(), Style::default().fg(theme.fg)),
                    ])
                })
                .collect()
        };
        let scroll = app
            .modal_scroll
            .min(lines.len().saturating_sub(content_area.height as usize));
        let visible: Vec<Line> = lines
            .into_iter()
            .skip(scroll)
            .take(content_area.height as usize)
            .collect();
        f.render_widget(
            Paragraph::new(visible).wrap(Wrap { trim: false }),
            content_area,
        );
    } else {
        let mut lines = Vec::new();
        for diff_line in &modal.diff_lines {
            let line_num = match diff_line.line_number {
                Some(n) => format!("{:4} ", n),
                None => "     ".into(),
            };
            lines.push(Line::from(vec![
                Span::styled(line_num, Style::default().fg(theme.fg_dim)),
                Span::styled(&diff_line.content, Style::default().fg(theme.fg)),
            ]));
        }
        let scroll = app
            .modal_scroll
            .min(lines.len().saturating_sub(content_area.height as usize));
        let visible: Vec<Line> = lines
            .into_iter()
            .skip(scroll)
            .take(content_area.height as usize)
            .collect();
        f.render_widget(
            Paragraph::new(visible).wrap(Wrap { trim: false }),
            content_area,
        );
    }

    let footer_area = Rect::new(inner.x, inner.y + inner.height - 1, inner.width, 1);
    f.render_widget(
        Paragraph::new(Line::from(Span::styled(
            " Esc para cerrar │ Scroll: ↑↓ o rueda",
            Style::default().fg(theme.fg_dim),
        )))
        .alignment(Alignment::Center),
        footer_area,
    );
}

fn render_diff_column(
    f: &mut ratatui::Frame,
    area: Rect,
    lines: &[DiffLine],
    scroll: usize,
    theme: &Theme,
    title: &str,
) {
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme.bg_alt))
        .title(Span::styled(
            format!(" {} ", title),
            Style::default().fg(theme.fg_dim),
        ));

    let inner = block.inner(area);
    f.render_widget(block, area);

    let mut ui_lines = Vec::new();
    for diff_line in lines {
        let (prefix, line_style, num_style) = match diff_line.diff_type {
            DiffType::Added => (
                "+",
                Style::default()
                    .fg(theme.diff_added)
                    .bg(Color::Rgb(20, 40, 20)),
                Style::default().fg(theme.diff_added),
            ),
            DiffType::Removed => (
                "-",
                Style::default()
                    .fg(theme.diff_removed)
                    .bg(Color::Rgb(40, 20, 20)),
                Style::default().fg(theme.diff_removed),
            ),
            DiffType::Context => (
                " ",
                Style::default().fg(theme.fg),
                Style::default().fg(theme.fg_dim),
            ),
            DiffType::Header => (
                "",
                Style::default()
                    .fg(theme.accent)
                    .add_modifier(Modifier::BOLD),
                Style::default().fg(theme.accent),
            ),
        };

        let line_num = match diff_line.line_number {
            Some(n) => format!("{:3} ", n),
            None => "    ".into(),
        };

        ui_lines.push(Line::from(vec![
            Span::styled(line_num, num_style),
            Span::styled(format!("{} ", prefix), line_style),
            Span::styled(&diff_line.content, line_style),
        ]));
    }

    let scroll = scroll.min(ui_lines.len().saturating_sub(inner.height as usize));
    let visible: Vec<Line> = ui_lines
        .into_iter()
        .skip(scroll)
        .take(inner.height as usize)
        .collect();

    f.render_widget(Paragraph::new(visible).wrap(Wrap { trim: false }), inner);
}

#[cfg(test)]
mod tests {
    use super::*;
    use blazer_common::{ToolExecution, ToolExecutionResult, ToolMetadata, ToolStatus};
    use crate::tui::modals::AppModal;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    fn tool(name: &str, output: &str) -> ToolExecution {
        ToolExecution {
            id: "t1".into(),
            tool_name: name.into(),
            args: serde_json::json!({}),
            status: ToolStatus::Success { duration_ms: 12 },
            result: Some(ToolExecutionResult {
                success: true,
                output: output.into(),
                error: None,
                metadata: ToolMetadata::default(),
            }),
        }
    }

    /// What the modal paints, row by row, as text.
    fn modal_text(tool_execution: &ToolExecution) -> String {
        let mut app = App::default();
        app.open_tool_modal(tool_execution);
        let modal = match app.modal.clone() {
            Some(AppModal::Tool(modal)) => modal,
            _ => panic!("the tool modal must be open"),
        };
        let theme = Theme::default();
        let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
        terminal
            .draw(|f| render_tool_modal(f, &app, &modal, &theme))
            .unwrap();
        let buffer = terminal.backend().buffer().clone();
        (0..buffer.area.height)
            .map(|row| {
                (0..buffer.area.width)
                    .map(|col| buffer[(col, row)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// A subagent's report IS markdown — the agents are told to write one, with
    /// headings, lists, tables and code — and it used to be painted as plain
    /// text: the person read the almohadillas, the asterisks and the pipes. It
    /// goes through the same formatter as the model's own messages.
    #[test]
    fn a_sub_agent_report_is_painted_as_markdown() {
        let report = "# Informe\n\nResumen con **negrita**.\n\n- uno\n- dos\n\n\
| Paso | Estado |\n|---|---|\n| build | ok |\n\n```rust\nlet x = 1;\n```\n";

        let text = modal_text(&tool("sub_agent_result", report));

        assert!(text.contains("Informe"), "the heading text is there:\n{text}");
        assert!(
            !text.contains("# Informe"),
            "the almohadilla is markdown syntax, not content:\n{text}"
        );
        assert!(
            text.contains("negrita") && !text.contains("**negrita**"),
            "bold is a style, not asterisks:\n{text}"
        );
        assert!(
            text.contains("• uno"),
            "a list is a list:\n{text}"
        );
        assert!(
            !text.contains("| Paso |") && text.contains("Paso") && text.contains("build"),
            "a table is drawn, not shown as pipes:\n{text}"
        );
        assert!(
            !text.contains("```") && text.contains("let x = 1;"),
            "a code block shows its code, not its fence:\n{text}"
        );
    }

    /// The other way round: `#` in the output of a command is a comment in a
    /// script, not a heading. Shell output and file contents stay exactly as
    /// they came.
    #[test]
    fn bash_output_is_never_read_as_markdown() {
        let output = "#!/bin/bash\n# arranca el servidor\n./servidor --port 8080\n";

        let text = modal_text(&tool("bash", output));

        assert!(
            text.contains("# arranca el servidor"),
            "a comment is a comment:\n{text}"
        );
        assert!(
            text.contains("#!/bin/bash"),
            "the shebang survives too:\n{text}"
        );
    }
}

