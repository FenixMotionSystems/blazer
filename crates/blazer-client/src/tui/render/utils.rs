use crate::tui::theme::Theme;
use crate::tui::App;
use blazer_common::{ToolExecution, ToolStatus, ToolType};
use ratatui::{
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

pub fn format_tool_args_summary(args: &serde_json::Value) -> String {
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
        let description = args
            .get("description")
            .and_then(|v| v.as_str())
            .unwrap_or("swarm message");
        format!("{} → {} · {}", sender, target, description)
    } else if let Some(session_id) = args.get("session_id").and_then(|v| v.as_str()) {
        let short_id: String = session_id.chars().take(8).collect();
        let description = args
            .get("description")
            .and_then(|v| v.as_str())
            .unwrap_or("sub-agent result");
        format!("{} · {}", short_id, description)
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
