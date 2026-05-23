use crate::tui::theme::Theme;
use crate::tui::App;
use ratatui::{
    layout::Rect,
    style::{Modifier, Style},
    Frame,
};

/// Strip terminal decorative characters from selected text before clipboard copy.
/// Removes line-drawing chars, border prefixes, emoji icons, TUI metadata lines
/// (timestamps, Thinking... indicators, tool activity lines) so the clipboard
/// receives clean readable content instead of raw screen capture.
fn clean_terminal_text(text: &str) -> String {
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
            if is_metadata_line(line) {
                return None;
            }
            let trimmed = line.trim_end();
            let content_start = trimmed
                .find(|c: char| !c.is_whitespace())
                .unwrap_or(trimmed.len());
            if content_start >= trimmed.len() {
                return Some(String::new()); // preserve blank lines temporarily
            }
            let text_portion = &trimmed[content_start..];
            let stripped = text_portion
                .trim_start_matches(|c: char| {
                    matches!(
                        c,
                        '▌' | '│'
                            | '◆'
                            | '▶'
                            | '▼'
                            | '●'
                            | '◐'
                            | '▲'
                            | '┃'
                            | '○'
                            | '✗'
                            | '✓'
                            | '✕'
                            | '?'
                            | '─'
                            | '·'
                            | '⊙'
                            | '⚡'
                            | '🔍'
                            | '🔀'
                            | '📄'
                            | '✏'
                            | '📝'
                            | '📂'
                            | '📋'
                            | '🗂'
                            | '🧰'
                            | '⏳'
                            | '🛑'
                            | '🧪'
                            | '⚙'
                            | 'ℹ'
                            | '⚠'
                            | '🚀'
                            | '🔎'
                            | '🐍'
                            | '🔧'
                    )
                })
                .trim_start();
            let final_str = stripped.trim().to_string();
            if final_str.is_empty() || final_str == " " {
                Some(String::new())
            } else {
                Some(final_str)
            }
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
    let (anchor, focus) = match (app.selection_anchor, app.selection_focus) {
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

    let selectable = match app.selectable_chat_area {
        Some(area) if area.width > 0 && area.height > 0 => area,
        _ => {
            app.selection_text.clear();
            return;
        }
    };

    let max_row = selectable
        .y
        .saturating_add(selectable.height)
        .saturating_sub(1);
    let max_col = selectable
        .x
        .saturating_add(selectable.width)
        .saturating_sub(1);

    let anchor = (
        anchor.0.clamp(selectable.x, max_col),
        anchor.1.clamp(selectable.y, max_row),
    );
    let focus = (
        focus.0.clamp(selectable.x, max_col),
        focus.1.clamp(selectable.y, max_row),
    );

    let (start, end) = if (anchor.1, anchor.0) <= (focus.1, focus.0) {
        (anchor, focus)
    } else {
        (focus, anchor)
    };

    let mut text = String::new();
    let buffer = frame.buffer_mut();
    for row in start.1..=end.1 {
        let col_from = if row == start.1 {
            start.0
        } else {
            selectable.x
        };
        let col_to = if row == end.1 { end.0 } else { max_col };

        for col in col_from..=col_to {
            let cell = buffer.get_mut(col, row);
            let sym = cell.symbol().to_string();
            text.push_str(if sym.is_empty() || sym == "\0" {
                " "
            } else {
                &sym
            });
            cell.set_style(
                Style::default()
                    .fg(theme.bg)
                    .bg(theme.primary)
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

pub fn format_tool_args_summary(args: &serde_json::Value) -> String {
    if let Some(cmd) = args.get("command").and_then(|v| v.as_str()) {
        cmd.to_string()
    } else if let Some(query) = args.get("query").and_then(|v| v.as_str()) {
        let path = args.get("path").and_then(|v| v.as_str()).unwrap_or("");
        if path.is_empty() {
            query.to_string()
        } else {
            format!("\"{}\" in {}", query, path)
        }
    } else if let Some(path) = args.get("path").and_then(|v| v.as_str()) {
        path.to_string()
    } else if let Some(url) = args.get("url").and_then(|v| v.as_str()) {
        url.to_string()
    } else {
        String::new()
    }
}

pub fn compact_inline_diff() -> Vec<(char, String)> {
    vec![
        (' ', "use std::env;".into()),
        ('+', "use anyhow::Result;".into()),
        (' ', "".into()),
        ('-', "fn main() {".into()),
        ('+', "fn main() -> Result<()> {".into()),
        (' ', "    println!(\"Hello\");".into()),
        ('+', "    Ok(())".into()),
        (' ', "}".into()),
    ]
}

pub fn generate_mock_side_by_side(
    _file_path: &str,
) -> (
    Vec<crate::tui::tools_ui::DiffLine>,
    Vec<crate::tui::tools_ui::DiffLine>,
) {
    use crate::tui::tools_ui::{DiffLine, DiffType};
    let mut left = vec![];
    let mut right = vec![];

    // More realistic mock
    left.push(DiffLine {
        line_number: Some(1),
        content: "use std::env;".into(),
        diff_type: DiffType::Context,
    });
    right.push(DiffLine {
        line_number: Some(1),
        content: "use std::env;".into(),
        diff_type: DiffType::Context,
    });

    left.push(DiffLine {
        line_number: Some(2),
        content: "".into(),
        diff_type: DiffType::Context,
    });
    right.push(DiffLine {
        line_number: Some(2),
        content: "use anyhow::Result;".into(),
        diff_type: DiffType::Added,
    });

    left.push(DiffLine {
        line_number: Some(3),
        content: "fn main() {".into(),
        diff_type: DiffType::Context,
    });
    right.push(DiffLine {
        line_number: Some(3),
        content: "fn main() -> Result<()> {".into(),
        diff_type: DiffType::Added,
    });

    left.push(DiffLine {
        line_number: Some(4),
        content: "    println!(\"Hello\");".into(),
        diff_type: DiffType::Removed,
    });
    right.push(DiffLine {
        line_number: None,
        content: "".into(),
        diff_type: DiffType::Context,
    });

    left.push(DiffLine {
        line_number: None,
        content: "".into(),
        diff_type: DiffType::Context,
    });
    right.push(DiffLine {
        line_number: Some(4),
        content: "    println!(\"Hello World\");".into(),
        diff_type: DiffType::Added,
    });

    left.push(DiffLine {
        line_number: Some(5),
        content: "}".into(),
        diff_type: DiffType::Context,
    });
    right.push(DiffLine {
        line_number: Some(5),
        content: "    Ok(())".into(),
        diff_type: DiffType::Added,
    });

    left.push(DiffLine {
        line_number: None,
        content: "".into(),
        diff_type: DiffType::Context,
    });
    right.push(DiffLine {
        line_number: Some(6),
        content: "}".into(),
        diff_type: DiffType::Added,
    });

    (left, right)
}
