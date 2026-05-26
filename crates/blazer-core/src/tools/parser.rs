use blazer_common::tools::ToolType;

/// A parsed tool call request from the model's output.
#[derive(Debug, Clone)]
pub struct ToolCallRequest {
    pub name: String,
    pub arguments: serde_json::Value,
}

/// Parses Hermes-style tool calls from model output.
///
/// Format expected:
/// <tool_call>{"name": "read_file", "arguments": {"path": "src/main.rs"}}</tool_call>
pub fn parse_tool_calls(text: &str) -> Vec<ToolCallRequest> {
    let mut calls = Vec::new();
    let mut remaining = text;

    while let Some((start, open_len)) = find_next_tool_open(remaining) {
        let after_open = &remaining[start + open_len..];
        if let Some((end, close_len)) = find_next_tool_close(after_open) {
            let json_str = after_open[..end].trim();
            let parsed = parse_tool_call_json(json_str, "closed");
            if let Some(val) = parsed {
                tracing::debug!(
                    name = val["name"].as_str().unwrap_or("?"),
                    "tool_call parsed ok"
                );
                let name = val["name"].as_str().unwrap_or("").to_string();
                let args = val
                    .get("arguments")
                    .cloned()
                    .unwrap_or(serde_json::Value::Object(Default::default()));
                if !name.is_empty() {
                    calls.push(ToolCallRequest {
                        name,
                        arguments: args,
                    });
                }
            }
            remaining = &after_open[end + close_len..];
        } else {
            // Fallback for truncated/cut-off tool calls: parse the rest of the text
            let json_str = after_open.trim();
            let parsed = parse_tool_call_json(json_str, "unterminated");

            if let Some(val) = parsed {
                tracing::debug!(
                    name = val["name"].as_str().unwrap_or("?"),
                    "truncated tool_call parsed ok"
                );
                let name = val["name"].as_str().unwrap_or("").to_string();
                let args = val
                    .get("arguments")
                    .cloned()
                    .unwrap_or(serde_json::Value::Object(Default::default()));
                if !name.is_empty() {
                    calls.push(ToolCallRequest {
                        name,
                        arguments: args,
                    });
                }
            }
            break;
        }
    }
    calls
}

fn parse_tool_call_json(json_str: &str, context: &'static str) -> Option<serde_json::Value> {
    match serde_json::from_str::<serde_json::Value>(json_str) {
        Ok(value) => return Some(value),
        Err(first_error) => {
            tracing::debug!(
                tool_call_context = context,
                error = %first_error,
                bytes = json_str.len(),
                "tool_call JSON parse failed; trying repair"
            );

            let repaired = repair_json_strings(json_str);
            match serde_json::from_str::<serde_json::Value>(&repaired) {
                Ok(value) => return Some(value),
                Err(repair_error) => {
                    if let Some((prefix, trailing)) = balanced_json_prefix(&repaired) {
                        if let Ok(value) = serde_json::from_str::<serde_json::Value>(prefix) {
                            tracing::warn!(
                                tool_call_context = context,
                                name = value["name"].as_str().unwrap_or("?"),
                                raw_bytes = json_str.len(),
                                prefix_bytes = prefix.len(),
                                trailing_bytes = trailing.len(),
                                trailing_head = %log_head_fragment(trailing, 240),
                                "tool_call JSON recovered from balanced prefix; ignored trailing content"
                            );
                            return Some(value);
                        }
                    }

                    if let Some((value, suffix)) = parse_with_completion_suffix(&repaired) {
                        tracing::warn!(
                            tool_call_context = context,
                            name = value["name"].as_str().unwrap_or("?"),
                            raw_bytes = json_str.len(),
                            appended_suffix = %log_head_fragment(&suffix, 80),
                            "tool_call JSON recovered by appending completion suffix"
                        );
                        return Some(value);
                    }

                    log_tool_call_json_failure(
                        context,
                        json_str,
                        &repaired,
                        &first_error,
                        &repair_error,
                    );
                    None
                }
            }
        }
    }
}

fn find_next_tool_open(text: &str) -> Option<(usize, usize)> {
    ["<tool_call>", "<tool_action>"]
        .into_iter()
        .filter_map(|tag| text.find(tag).map(|index| (index, tag.len())))
        .min_by_key(|(index, _)| *index)
}

fn find_next_tool_close(text: &str) -> Option<(usize, usize)> {
    ["</tool_call>", "</tool_action>"]
        .into_iter()
        .filter_map(|tag| text.find(tag).map(|index| (index, tag.len())))
        .min_by_key(|(index, _)| *index)
}

fn balanced_json_prefix(s: &str) -> Option<(&str, &str)> {
    let mut start = None;
    let mut stack = Vec::new();
    let mut in_string = false;
    let mut escaped = false;

    for (idx, ch) in s.char_indices() {
        if start.is_none() {
            if ch.is_whitespace() {
                continue;
            }
            match ch {
                '{' => {
                    start = Some(idx);
                    stack.push('}');
                    continue;
                }
                '[' => {
                    start = Some(idx);
                    stack.push(']');
                    continue;
                }
                _ => return None,
            }
        }

        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' && in_string {
            escaped = true;
            continue;
        }
        if ch == '"' {
            in_string = !in_string;
            continue;
        }
        if in_string {
            continue;
        }

        match ch {
            '{' => stack.push('}'),
            '[' => stack.push(']'),
            '}' | ']' => {
                if stack.pop() != Some(ch) {
                    return None;
                }
                if stack.is_empty() {
                    let end = idx + ch.len_utf8();
                    let trailing = &s[end..];
                    if trailing.trim().is_empty() {
                        return None;
                    }
                    let start = start.unwrap_or(0);
                    return Some((&s[start..end], trailing));
                }
            }
            _ => {}
        }
    }

    None
}

fn parse_with_completion_suffix(repaired: &str) -> Option<(serde_json::Value, String)> {
    let mut suffixes = Vec::new();
    if let Some(suffix) = json_completion_suffix(repaired) {
        suffixes.push(suffix);
    }
    for suffix in ["}", "\"}", "\"]}", "\"]}}", "\"}}"] {
        if !suffixes.iter().any(|existing| existing == suffix) {
            suffixes.push(suffix.to_string());
        }
    }

    for suffix in suffixes {
        let candidate = format!("{repaired}{suffix}");
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(&candidate) {
            return Some((value, suffix));
        }
    }

    None
}

fn json_completion_suffix(s: &str) -> Option<String> {
    let mut stack = Vec::new();
    let mut in_string = false;
    let mut escaped = false;

    for ch in s.chars() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' && in_string {
            escaped = true;
            continue;
        }
        if ch == '"' {
            in_string = !in_string;
            continue;
        }
        if in_string {
            continue;
        }

        match ch {
            '{' => stack.push('}'),
            '[' => stack.push(']'),
            '}' | ']' => {
                if stack.last().copied() == Some(ch) {
                    stack.pop();
                }
            }
            _ => {}
        }
    }

    let mut suffix = String::new();
    if in_string {
        suffix.push('"');
    }
    while let Some(ch) = stack.pop() {
        suffix.push(ch);
    }

    (!suffix.is_empty()).then_some(suffix)
}

fn log_tool_call_json_failure(
    context: &'static str,
    raw: &str,
    repaired: &str,
    first_error: &serde_json::Error,
    repair_error: &serde_json::Error,
) {
    let raw_shape = JsonShape::from(raw);
    let repaired_shape = JsonShape::from(repaired);

    tracing::warn!(
        tool_call_context = context,
        first_error = %first_error,
        repair_error = %repair_error,
        raw_bytes = raw.len(),
        raw_chars = raw.chars().count(),
        raw_curly_open = raw_shape.curly_open,
        raw_curly_close = raw_shape.curly_close,
        raw_square_open = raw_shape.square_open,
        raw_square_close = raw_shape.square_close,
        raw_quote_count = raw_shape.quote_count,
        raw_ends_in_string = raw_shape.ends_in_string,
        repaired_bytes = repaired.len(),
        repaired_curly_open = repaired_shape.curly_open,
        repaired_curly_close = repaired_shape.curly_close,
        repaired_square_open = repaired_shape.square_open,
        repaired_square_close = repaired_shape.square_close,
        raw_head = %log_head_fragment(raw, 700),
        raw_tail = %log_tail_fragment(raw, 360),
        repaired_head = %log_head_fragment(repaired, 700),
        "tool_call JSON parse failed after repair"
    );

    if std::env::var_os("BLAZER_TOOL_CALL_PARSE_LOG_FULL").is_some() {
        tracing::warn!(
            tool_call_context = context,
            raw = %raw,
            repaired = %repaired,
            "tool_call JSON parse failed after repair (full candidate dump)"
        );
    }
}

#[derive(Default)]
struct JsonShape {
    curly_open: usize,
    curly_close: usize,
    square_open: usize,
    square_close: usize,
    quote_count: usize,
    ends_in_string: bool,
}

impl JsonShape {
    fn from(s: &str) -> Self {
        let mut shape = JsonShape::default();
        let mut escaped = false;

        for ch in s.chars() {
            if escaped {
                escaped = false;
                continue;
            }
            if ch == '\\' && shape.ends_in_string {
                escaped = true;
                continue;
            }
            if ch == '"' {
                shape.quote_count += 1;
                shape.ends_in_string = !shape.ends_in_string;
                continue;
            }
            if shape.ends_in_string {
                continue;
            }
            match ch {
                '{' => shape.curly_open += 1,
                '}' => shape.curly_close += 1,
                '[' => shape.square_open += 1,
                ']' => shape.square_close += 1,
                _ => {}
            }
        }

        shape
    }
}

fn log_head_fragment(value: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let mut truncated = false;
    for (idx, ch) in value.chars().enumerate() {
        if idx >= max_chars {
            truncated = true;
            break;
        }
        out.extend(ch.escape_default());
    }
    if truncated {
        out.push_str("...");
    }
    out
}

fn log_tail_fragment(value: &str, max_chars: usize) -> String {
    let chars = value.chars().collect::<Vec<_>>();
    let start = chars.len().saturating_sub(max_chars);
    let mut out = String::new();
    if start > 0 {
        out.push_str("...");
    }
    for ch in &chars[start..] {
        out.extend(ch.escape_default());
    }
    out
}

/// Escapes literal control characters (newline, carriage return, tab) inside JSON string
/// values. LLMs frequently emit these unescaped, producing invalid JSON.
fn repair_json_strings(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 64);
    let mut in_string = false;
    let mut escaped = false;
    for ch in s.chars() {
        if escaped {
            escaped = false;
            out.push(ch);
            continue;
        }
        if ch == '\\' && in_string {
            escaped = true;
            out.push(ch);
            continue;
        }
        if ch == '"' {
            in_string = !in_string;
            out.push(ch);
            continue;
        }
        if in_string {
            match ch {
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                c => out.push(c),
            }
        } else {
            out.push(ch);
        }
    }
    out
}

/// Maps a tool name string to a ToolType variant.
pub fn tool_type_from_name(name: &str) -> Option<ToolType> {
    ToolType::from_name(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_write_file_with_literal_newlines() {
        let text = "<tool_call>{\"name\": \"write_file\", \"arguments\": {\"path\": \"hello.rs\", \"content\": \"fn main() {\n    println!(\\\"hi\\\");\n}\"}}</tool_call>";
        let calls = parse_tool_calls(text);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "write_file");
        let content = calls[0].arguments["content"].as_str().unwrap();
        assert!(
            content.contains('\n'),
            "content should have newlines after repair"
        );
    }

    #[test]
    fn parse_normal_tool_call_unaffected() {
        let text =
            r#"<tool_call>{"name": "read_file", "arguments": {"path": "src/main.rs"}}</tool_call>"#;
        let calls = parse_tool_calls(text);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "read_file");
    }

    #[test]
    fn repair_preserves_escaped_sequences() {
        let input = r#"{"key": "line1\nline2"}"#;
        let repaired = repair_json_strings(input);
        // Already valid — should parse the same way
        assert_eq!(repaired, input);
    }

    #[test]
    fn parse_tool_call_with_action_close_typo() {
        let text = r#"<tool_call>{"name":"write_file","arguments":{"path":"a.txt","content":"line1\nline2"}}</tool_action>"#;
        let calls = parse_tool_calls(text);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "write_file");
        assert_eq!(calls[0].arguments["content"], "line1\nline2");
    }

    #[test]
    fn parse_tool_call_with_trailing_text_inside_tags() {
        let text = r#"<tool_call>{"name":"read_file","arguments":{"path":"src/main.rs"}} and then I will inspect it</tool_call>"#;
        let calls = parse_tool_calls(text);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "read_file");
        assert_eq!(calls[0].arguments["path"], "src/main.rs");
    }

    #[test]
    fn parse_tool_call_missing_final_object_close() {
        let text =
            r#"<tool_call>{"name":"read_file","arguments":{"path":"src/main.rs"}</tool_call>"#;
        let calls = parse_tool_calls(text);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "read_file");
        assert_eq!(calls[0].arguments["path"], "src/main.rs");
    }
}

/// Returns true if the tool is read-only (safe to auto-approve without user confirmation).
pub fn is_read_only(tool: &ToolType) -> bool {
    matches!(
        tool,
        ToolType::ReadFile
            | ToolType::ListDir
            | ToolType::Grep
            | ToolType::Glob
            | ToolType::WebFetch
            | ToolType::WebSearch
            | ToolType::ToolSearch
            | ToolType::HostCapabilities
    )
}
