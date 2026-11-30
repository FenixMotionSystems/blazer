use blazer_core::AgentMessage;

pub fn compact_token_count(value: u64) -> String {
    match value {
        0..=999 => value.to_string(),
        1_000..=999_949 => format!("{:.1}k", value as f64 / 1_000.0),
        999_950..=999_949_999 => format!("{:.1}M", value as f64 / 1_000_000.0),
        _ => format!("{:.1}B", value as f64 / 1_000_000_000.0),
    }
}

pub fn agent_message_kind(msg: &AgentMessage) -> &'static str {
    match msg {
        AgentMessage::ThinkingChunk(_) => "ThinkingChunk",
        AgentMessage::CanvasPreview { .. } => "CanvasPreview",
        AgentMessage::NewGeneration { .. } => "NewGeneration",
        AgentMessage::ResponseChunk(_) => "ResponseChunk",
        AgentMessage::ToolRequest { .. } => "ToolRequest",
        AgentMessage::ToolNotRun { .. } => "ToolNotRun",
        AgentMessage::TurnStopped { .. } => "TurnStopped",
        AgentMessage::ProviderStallRetry { .. } => "ProviderStallRetry",
        AgentMessage::ProviderWait { .. } => "ProviderWait",
        AgentMessage::ToolCallPending { .. } => "ToolCallPending",
        AgentMessage::ToolProgress { .. } => "ToolProgress",
        AgentMessage::AskUserQuestion { .. } => "AskUserQuestion",
        AgentMessage::UsageWindows(_) => "UsageWindows",
        AgentMessage::LlmCallUsage { .. } => "LlmCallUsage",
        AgentMessage::ToolCompleted { .. } => "ToolCompleted",
        AgentMessage::SubAgentResult { .. } => "SubAgentResult",
        AgentMessage::SwarmEvent { .. } => "SwarmEvent",
        AgentMessage::ResponseComplete { .. } => "ResponseComplete",
        AgentMessage::Error { .. } => "Error",
        AgentMessage::SessionMetadataUpdated { .. } => "SessionMetadataUpdated",
        AgentMessage::SessionMetadataFailed { .. } => "SessionMetadataFailed",
        AgentMessage::SwarmModeActivated { .. } => "SwarmModeActivated",
        AgentMessage::PermissionModeChanged { .. } => "PermissionModeChanged",
        AgentMessage::GoalActivated { .. } => "GoalActivated",
        AgentMessage::GoalFinished { .. } => "GoalFinished",
        AgentMessage::SwarmMemberAdded { .. } => "SwarmMemberAdded",
        AgentMessage::SwarmModeDeactivated => "SwarmModeDeactivated",
        AgentMessage::SkillNotice { .. } => "SkillNotice",
        AgentMessage::SkillProposal { .. } => "SkillProposal",
        AgentMessage::UserMessageDelivered { .. } => "UserMessageDelivered",
        AgentMessage::TodoUpdated { .. } => "TodoUpdated",
        AgentMessage::Compacting => "Compacting",
        AgentMessage::Compacted { .. } => "Compacted",
    }
}

/// Previous UTF-8 char boundary (for Left arrow / Backspace on multi-byte input).
pub fn prev_char_boundary(s: &str, cursor: usize) -> usize {
    if cursor == 0 {
        return 0;
    }
    let mut idx = cursor.saturating_sub(1);
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

/// Next UTF-8 char boundary (for Right arrow on multi-byte input).
pub fn next_char_boundary(s: &str, cursor: usize) -> usize {
    if cursor >= s.len() {
        return s.len();
    }
    let mut idx = cursor + 1;
    while idx < s.len() && !s.is_char_boundary(idx) {
        idx += 1;
    }
    idx
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// How many characters Ctrl+Backspace removes from the end of `s`: the last
/// word and the spaces after it, by the same rule as the main input. Modals
/// that only know how to pop one character call their backspace this often.
pub fn last_word_char_count(s: &str) -> usize {
    let start = previous_word_boundary(s, s.len());
    s[start..].chars().count()
}

#[cfg(test)]
mod last_word_tests {
    use super::last_word_char_count;

    #[test]
    fn counts_the_last_word_and_its_trailing_spaces() {
        assert_eq!(last_word_char_count("hola mundo"), 5);
        assert_eq!(last_word_char_count("hola mundo  "), 7);
        assert_eq!(last_word_char_count("https://api.primalabs.ai/v1"), 2);
        assert_eq!(last_word_char_count("año"), 3);
        assert_eq!(last_word_char_count(""), 0);
    }
}

pub fn previous_word_boundary(s: &str, cursor: usize) -> usize {
    if cursor == 0 {
        return 0;
    }

    let chars: Vec<(usize, char)> = s.char_indices().collect();
    let mut idx = chars.partition_point(|(byte, _)| *byte < cursor);

    while idx > 0 && chars[idx - 1].1.is_whitespace() {
        idx -= 1;
    }

    if idx > 0 && is_word_char(chars[idx - 1].1) {
        while idx > 0 && is_word_char(chars[idx - 1].1) {
            idx -= 1;
        }
    } else {
        while idx > 0 && !chars[idx - 1].1.is_whitespace() && !is_word_char(chars[idx - 1].1) {
            idx -= 1;
        }
    }

    chars.get(idx).map(|(byte, _)| *byte).unwrap_or(0)
}

pub fn next_word_boundary(s: &str, cursor: usize) -> usize {
    if cursor >= s.len() {
        return s.len();
    }

    let chars: Vec<(usize, char)> = s.char_indices().collect();
    let mut idx = chars.partition_point(|(byte, _)| *byte < cursor);

    while idx < chars.len() && chars[idx].1.is_whitespace() {
        idx += 1;
    }

    if idx < chars.len() && is_word_char(chars[idx].1) {
        while idx < chars.len() && is_word_char(chars[idx].1) {
            idx += 1;
        }
    } else {
        while idx < chars.len() && !chars[idx].1.is_whitespace() && !is_word_char(chars[idx].1) {
            idx += 1;
        }
    }

    chars.get(idx).map(|(byte, _)| *byte).unwrap_or(s.len())
}

pub fn delete_range(text: &mut String, start: usize, end: usize) {
    if start >= end || start >= text.len() {
        return;
    }
    text.replace_range(start..end.min(text.len()), "");
}

/// Present tool args/output stored as escaped JSON as real multi-line text.
/// Tool payloads often arrive as a one-line JSON blob whose string values
/// carry literal `\n` sequences (e.g. switch_mode's `{"mode":"plan"}`, or a
/// multi-line `content` arg from plan_write / mcp_call). If the WHOLE text
/// parses as JSON, re-render it as an indented block with string values
/// verbatim — real line breaks instead of escape sequences; otherwise return
/// the text untouched. Pure presentation helper (read_file / write_file /
/// edit_file have their own renderers and never go through here).
pub fn humanize_tool_text(text: &str) -> String {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return text.to_string();
    }
    let Ok(value) = serde_json::from_str::<serde_json::Value>(trimmed) else {
        return text.to_string();
    };
    let mut out = String::with_capacity(text.len());
    write_json_human(&value, 0, &mut out);
    out
}

/// Recursive printer behind [`humanize_tool_text`]. Unlike
/// `serde_json::to_string_pretty` — which keeps `\n` escaped INSIDE string
/// values — string scalars are emitted verbatim, so multi-line content gets
/// real line breaks. Keys are printed raw (display-only; tool payload keys
/// are plain identifiers in practice).
fn write_json_human(value: &serde_json::Value, indent: usize, out: &mut String) {
    match value {
        serde_json::Value::Object(map) => {
            if map.is_empty() {
                out.push_str("{}");
                return;
            }
            out.push('{');
            for (i, (k, v)) in map.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push('\n');
                out.push_str(&"  ".repeat(indent + 1));
                out.push('"');
                out.push_str(k);
                out.push_str("\": ");
                write_json_human(v, indent + 1, out);
            }
            out.push('\n');
            out.push_str(&"  ".repeat(indent));
            out.push('}');
        }
        serde_json::Value::Array(arr) => {
            if arr.is_empty() {
                out.push_str("[]");
                return;
            }
            out.push('[');
            for (i, v) in arr.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push('\n');
                out.push_str(&"  ".repeat(indent + 1));
                write_json_human(v, indent + 1, out);
            }
            out.push('\n');
            out.push_str(&"  ".repeat(indent));
            out.push(']');
        }
        // Verbatim on purpose: real newlines/tabs, no re-escaping — this is
        // the whole point of the helper.
        serde_json::Value::String(s) => {
            out.push('"');
            out.push_str(s);
            out.push('"');
        }
        // Numbers, bools, null: plain Display is exact for JSON scalars.
        other => out.push_str(&other.to_string()),
    }
}

/// Detects an image file referenced by a tool result, following the
/// `path: <file>` convention emitted by the screenshot / computer_use /
/// browser-capture tools. Returns the path only when it has a known image
/// extension, so text-returning tools (e.g. image_analysis) don't surface a
/// spurious image chip. Pure — unit-tested.
pub fn detect_result_image_path(output: &str) -> Option<String> {
    const IMAGE_EXTS: [&str; 7] = ["png", "jpg", "jpeg", "gif", "webp", "bmp", "svg"];
    output.lines().find_map(|line| {
        let path = line.strip_prefix("path: ")?.trim();
        let ext = std::path::Path::new(path)
            .extension()
            .and_then(|e| e.to_str())?
            .to_ascii_lowercase();
        IMAGE_EXTS.contains(&ext.as_str()).then(|| path.to_string())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // ── humanize_tool_text ───────────────────────────────────────────

    #[test]
    fn humanize_flat_json_pretty_prints_with_real_newlines() {
        // The switch_mode result that motivated the fix: rendered as one
        // inline blob before, now as an indented block.
        let out = humanize_tool_text(r#"{"mode":"plan"}"#);
        assert_eq!(out, "{\n  \"mode\": \"plan\"\n}");
    }

    #[test]
    fn humanize_nested_json_unescapes_newlines_inside_strings() {
        // Multi-line arg content (plan_write/mcp_call): the \n inside string
        // values becomes a REAL line break, not the two-char escape.
        // (serde_json maps iterate in alphabetical key order.)
        let input = r##"{"plan":{"content":"# Plan\nstep 1\nstep 2"},"dry":true,"n":3,"tags":[]}"##;
        let out = humanize_tool_text(input);
        assert_eq!(
            out,
            "{\n  \"dry\": true,\n  \"n\": 3,\n  \"plan\": {\n    \"content\": \"# Plan\nstep 1\nstep 2\"\n  },\n  \"tags\": []\n}"
        );
    }

    #[test]
    fn humanize_non_json_text_is_returned_untouched() {
        let text = "line one\nline two — plain prose, not JSON {unbalanced";
        assert_eq!(humanize_tool_text(text), text);
    }

    #[test]
    fn humanize_invalid_json_is_returned_untouched() {
        let text = r#"{"mode": "plan", "oops": }"#;
        assert_eq!(humanize_tool_text(text), text);
    }

    #[test]
    fn humanize_empty_and_whitespace_only_are_returned_untouched() {
        assert_eq!(humanize_tool_text(""), "");
        let spaces = "   \n  ";
        assert_eq!(humanize_tool_text(spaces), spaces);
    }

    // ── detect_result_image_path ─────────────────────────────────────

    #[test]
    fn detects_image_path_line_in_tool_output() {
        // screenshot / computer_use / browser convention: a `path: <file>` line.
        let out = "path: /tmp/screenshot-abc.png\nmime_type: image/png\nsize_bytes: 1234";
        assert_eq!(
            detect_result_image_path(out),
            Some("/tmp/screenshot-abc.png".to_string())
        );
    }

    #[test]
    fn detects_image_path_case_insensitive_extension() {
        let out = "path: /home/u/Photo.JPG";
        assert_eq!(
            detect_result_image_path(out),
            Some("/home/u/Photo.JPG".to_string())
        );
    }

    #[test]
    fn ignores_path_line_when_not_an_image() {
        // e.g. a tool that writes a text file and reports its path.
        let out = "path: /tmp/report.txt\nwrote 40 lines";
        assert_eq!(detect_result_image_path(out), None);
    }

    #[test]
    fn ignores_output_without_a_path_line() {
        // e.g. image_analysis returns prose, not a `path:` line.
        let out = "The image shows a red car parked next to a wall.";
        assert_eq!(detect_result_image_path(out), None);
    }

    // ── compact_token_count ─────────────────────────────────────────

    #[test]
    fn test_compact_token_count_units() {
        assert_eq!(compact_token_count(0), "0");
        assert_eq!(compact_token_count(1), "1");
        assert_eq!(compact_token_count(999), "999");
    }

    #[test]
    fn test_compact_token_count_thousands() {
        assert_eq!(compact_token_count(1_000), "1.0k");
        assert_eq!(compact_token_count(12_345), "12.3k");
        assert_eq!(compact_token_count(999_949), "999.9k");
    }

    #[test]
    fn test_compact_token_count_millions() {
        assert_eq!(compact_token_count(999_950), "1.0M");
        assert_eq!(compact_token_count(1_000_000), "1.0M");
        assert_eq!(compact_token_count(123_456_789), "123.5M");
        assert_eq!(compact_token_count(999_949_999), "999.9M");
    }

    #[test]
    fn test_compact_token_count_billions() {
        assert_eq!(compact_token_count(999_950_000), "1.0B");
        assert_eq!(compact_token_count(2_000_000_000), "2.0B");
    }

    // ── prev_char_boundary / next_char_boundary ──────────────────────

    #[test]
    fn test_prev_char_boundary_ascii() {
        let s = "hello";
        assert_eq!(prev_char_boundary(s, 0), 0);
        assert_eq!(prev_char_boundary(s, 3), 2);
        assert_eq!(prev_char_boundary(s, 5), 4);
    }

    #[test]
    fn test_prev_char_boundary_utf8() {
        let s = "héllo";
        // é is 2 bytes: h(1) é(2) l(1) l(1) o(1) = total 6 bytes
        assert_eq!(prev_char_boundary(s, 0), 0);
        assert_eq!(prev_char_boundary(s, 1), 0); // before é
        assert_eq!(prev_char_boundary(s, 3), 1); // after é, before l
        assert_eq!(prev_char_boundary(s, 6), 5); // end
    }

    #[test]
    fn test_next_char_boundary_ascii() {
        let s = "hello";
        assert_eq!(next_char_boundary(s, 0), 1);
        assert_eq!(next_char_boundary(s, 3), 4);
        assert_eq!(next_char_boundary(s, 5), 5);
    }

    #[test]
    fn test_next_char_boundary_utf8() {
        let s = "héllo";
        assert_eq!(next_char_boundary(s, 0), 1); // h
        assert_eq!(next_char_boundary(s, 1), 3); // é (2-byte)
        assert_eq!(next_char_boundary(s, 5), 6); // o → end
        assert_eq!(next_char_boundary(s, 6), 6); // already at end
    }

    // ── delete_range ─────────────────────────────────────────────────

    #[test]
    fn test_delete_range_normal() {
        let mut s = "hello world".to_string();
        delete_range(&mut s, 5, 11);
        assert_eq!(s, "hello");
    }

    #[test]
    fn test_delete_range_empty() {
        let mut s = "hello".to_string();
        delete_range(&mut s, 3, 3); // empty range
        assert_eq!(s, "hello");
    }

    #[test]
    fn test_delete_range_full() {
        let mut s = "hello".to_string();
        delete_range(&mut s, 0, 5);
        assert_eq!(s, "");
    }

    #[test]
    fn test_delete_range_start_gt_end() {
        let mut s = "hello".to_string();
        delete_range(&mut s, 4, 2);
        assert_eq!(s, "hello");
    }

    // ── is_word_char ─────────────────────────────────────────────────

    #[test]
    fn test_is_word_char_alphanumeric() {
        assert!(is_word_char('a'));
        assert!(is_word_char('Z'));
        assert!(is_word_char('5'));
    }

    #[test]
    fn test_is_word_char_underscore() {
        assert!(is_word_char('_'));
    }

    #[test]
    fn test_is_word_char_not_word() {
        assert!(!is_word_char(' '));
        assert!(!is_word_char('-'));
        assert!(!is_word_char('.'));
        assert!(!is_word_char('!'));
    }

    // ── previous_word_boundary / next_word_boundary ──────────────────

    #[test]
    fn test_previous_word_boundary_middle_of_word() {
        let s = "hello world";
        // cursor at 'd' → start of 'world'
        assert_eq!(previous_word_boundary(s, 10), 6);
    }

    #[test]
    fn test_previous_word_boundary_between_words() {
        let s = "hello world";
        // cursor at space between words → start of 'hello'
        assert_eq!(previous_word_boundary(s, 5), 0);
    }

    #[test]
    fn test_previous_word_boundary_at_start() {
        let s = "hello";
        assert_eq!(previous_word_boundary(s, 0), 0);
    }

    #[test]
    fn test_previous_word_boundary_consecutive_spaces() {
        let s = "hello    world";
        // cursor at 'r' (middle of 'world') → start of 'world'
        assert_eq!(previous_word_boundary(s, 11), 9);
    }

    #[test]
    fn test_previous_word_boundary_jump_over_spaces() {
        let s = "hello    world";
        // cursor at start of 'world' → start of 'hello' skipping 4 spaces
        assert_eq!(previous_word_boundary(s, 9), 0);
    }

    #[test]
    fn test_next_word_boundary_middle_of_word() {
        let s = "hello world";
        // cursor at 'e' → end of 'hello'
        assert_eq!(next_word_boundary(s, 1), 5);
    }

    #[test]
    fn test_next_word_boundary_between_words() {
        let s = "hello world";
        // cursor at space → end of 'world' (past the word)
        assert_eq!(next_word_boundary(s, 5), 11);
    }

    #[test]
    fn test_next_word_boundary_at_end() {
        let s = "hello";
        assert_eq!(next_word_boundary(s, 5), 5);
    }

    #[test]
    fn test_next_word_boundary_trailing_spaces() {
        let s = "hello   ";
        assert_eq!(next_word_boundary(s, 0), 5);
        assert_eq!(next_word_boundary(s, 5), 8); // end of string after spaces
    }
}
