use crate::tui::theme::Theme;
use crate::tui::App;
use ratatui::{
    layout::Rect,
    style::{Modifier, Style},
    Frame,
};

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
    app.selection_text = text;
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
