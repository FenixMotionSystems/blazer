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
        AgentMessage::StoppedWhileAwaitingApproval { .. } => "StoppedWhileAwaitingApproval",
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
        AgentMessage::PeerMessageRead { .. } => "PeerMessageRead",
        AgentMessage::TodoUpdated { .. } => "TodoUpdated",
        AgentMessage::Compacting => "Compacting",
        AgentMessage::Compacted { .. } => "Compacted",
        AgentMessage::CompactionNotice { .. } => "CompactionNotice",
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

/// A cursor inside one form field: where the next character goes, and the
/// edits that happen around it.
///
/// The prompt has always had one (`input_cursor` plus the boundary helpers
/// above). The modal forms only appended and popped — `string.push(c)`,
/// `string.pop()` — so the cursor could not be seen and could not move: a typo
/// in the middle of a profile description could only be fixed by deleting
/// everything after it and typing it again (reported 2026-12-03). This is the
/// same arithmetic over one field, so a form behaves like the composer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FieldCursor {
    at: usize,
}

impl FieldCursor {
    /// Where the cursor is: a byte offset into the field's text.
    pub fn at(&self) -> usize {
        self.at
    }

    /// The cursor, clamped into `text` and onto a character boundary. Text that
    /// shrank under it (a paste, a field reset) must never panic a `drain`.
    fn clamped(&self, text: &str) -> usize {
        let mut at = self.at.min(text.len());
        while at > 0 && !text.is_char_boundary(at) {
            at -= 1;
        }
        at
    }

    /// Put the cursor at `at` (clamped), for a field that just got the focus or
    /// whose text was replaced.
    pub fn set(&mut self, text: &str, at: usize) {
        self.at = at;
        self.at = self.clamped(text);
    }

    pub fn to_end(&mut self, text: &str) {
        self.at = text.len();
    }

    pub fn to_start(&mut self) {
        self.at = 0;
    }

    pub fn left(&mut self, text: &str) {
        let at = self.clamped(text);
        self.at = prev_char_boundary(text, at);
    }

    pub fn right(&mut self, text: &str) {
        let at = self.clamped(text);
        self.at = next_char_boundary(text, at);
    }

    /// Ctrl+←: the start of the word before the cursor.
    pub fn word_left(&mut self, text: &str) {
        let at = self.clamped(text);
        self.at = previous_word_boundary(text, at);
    }

    /// Ctrl+→: the start of the word after the cursor.
    pub fn word_right(&mut self, text: &str) {
        let at = self.clamped(text);
        self.at = next_word_boundary(text, at);
    }

    /// Insert a character where the cursor is, not at the end.
    pub fn insert(&mut self, text: &mut String, c: char) {
        let at = self.clamped(text);
        text.insert(at, c);
        self.at = at + c.len_utf8();
    }

    /// Backspace: the character before the cursor. True if something went.
    pub fn backspace(&mut self, text: &mut String) -> bool {
        let at = self.clamped(text);
        if at == 0 {
            self.at = 0;
            return false;
        }
        let start = prev_char_boundary(text, at);
        delete_range(text, start, at);
        self.at = start;
        true
    }

    /// Delete: the character AFTER the cursor. True if something went.
    pub fn delete(&mut self, text: &mut String) -> bool {
        let at = self.clamped(text);
        if at >= text.len() {
            self.at = text.len();
            return false;
        }
        let end = next_char_boundary(text, at);
        delete_range(text, at, end);
        self.at = at;
        true
    }

    /// Ctrl+Backspace: the word before the cursor, and the spaces after it.
    pub fn delete_word(&mut self, text: &mut String) -> bool {
        let at = self.clamped(text);
        if at == 0 {
            self.at = 0;
            return false;
        }
        let start = previous_word_boundary(text, at);
        delete_range(text, start, at);
        self.at = start;
        true
    }
}

#[cfg(test)]
mod field_cursor_tests {
    use super::FieldCursor;

    /// The whole bug in one test: the cursor used to be the end of the string,
    /// always, so typing landed after everything and Backspace ate the last
    /// character whatever the person wanted.
    #[test]
    fn a_character_goes_where_the_cursor_is() {
        let mut text = String::from("ac");
        let mut cursor = FieldCursor::default();
        cursor.set(&text, 1);
        cursor.insert(&mut text, 'b');
        assert_eq!(text, "abc");
        assert_eq!(cursor.at(), 2, "the cursor follows the character");
    }

    #[test]
    fn left_right_home_and_end_move_it_without_touching_the_text() {
        let text = String::from("año");
        let mut cursor = FieldCursor::default();
        cursor.to_end(&text);
        assert_eq!(cursor.at(), text.len());
        cursor.left(&text);
        assert_eq!(cursor.at(), 3, "the `o` is one byte, the `ñ` is two");
        cursor.left(&text);
        assert_eq!(cursor.at(), 1, "onto the `ñ`, not into the middle of it");
        cursor.left(&text);
        assert_eq!(cursor.at(), 0);
        cursor.left(&text);
        assert_eq!(cursor.at(), 0, "left at the start stays put");
        cursor.right(&text);
        assert_eq!(cursor.at(), 1);
        cursor.to_end(&text);
        cursor.right(&text);
        assert_eq!(cursor.at(), text.len(), "right at the end stays put");
        cursor.to_start();
        assert_eq!(cursor.at(), 0);
        assert_eq!(text, "año", "moving never edits");
    }

    #[test]
    fn ctrl_arrows_jump_a_word() {
        let text = String::from("hola mundo cruel");
        let mut cursor = FieldCursor::default();
        cursor.to_end(&text);
        cursor.word_left(&text);
        assert_eq!(&text[cursor.at()..], "cruel");
        cursor.word_left(&text);
        assert_eq!(&text[cursor.at()..], "mundo cruel");
        cursor.word_right(&text);
        assert_eq!(&text[cursor.at()..], " cruel");
    }

    #[test]
    fn backspace_and_delete_work_in_the_middle() {
        let mut text = String::from("abc");
        let mut cursor = FieldCursor::default();
        cursor.set(&text, 2);
        assert!(cursor.backspace(&mut text));
        assert_eq!(text, "ac");
        assert_eq!(cursor.at(), 1);

        cursor.set(&text, 1);
        assert!(cursor.delete(&mut text));
        assert_eq!(text, "a");
        assert!(!cursor.delete(&mut text), "nothing after the cursor");
        cursor.set(&text, 0);
        assert!(!cursor.backspace(&mut text), "nothing before it");
    }

    #[test]
    fn ctrl_backspace_takes_the_word_before_the_cursor() {
        let mut text = String::from("hola mundo");
        let mut cursor = FieldCursor::default();
        cursor.to_end(&text);
        assert!(cursor.delete_word(&mut text));
        assert_eq!(text, "hola ");
        assert_eq!(cursor.at(), 5);
    }

    /// Text that shrank under the cursor (a paste, a field reset) must clamp,
    /// not panic on a slice that is no longer a character boundary.
    #[test]
    fn a_cursor_past_the_end_of_the_text_clamps() {
        let mut cursor = FieldCursor::default();
        cursor.to_end("largo");
        let mut short = String::from("añ");
        cursor.insert(&mut short, 'x');
        assert_eq!(short, "añx");
        assert_eq!(cursor.at(), short.len());
    }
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
