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
            let parsed = serde_json::from_str::<serde_json::Value>(json_str)
                .map_err(|e| {
                    tracing::debug!("tool_call JSON parse failed (trying repair): {}", e);
                    e
                })
                .ok()
                .or_else(|| {
                    // LLMs often emit literal newlines inside JSON strings (e.g. write_file
                    // content). Repair by escaping control chars inside string values.
                    let repaired = repair_json_strings(json_str);
                    serde_json::from_str::<serde_json::Value>(&repaired)
                        .map_err(|e| {
                            tracing::warn!("tool_call JSON repair also failed: {}", e);
                            e
                        })
                        .ok()
                });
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
            let parsed = serde_json::from_str::<serde_json::Value>(json_str)
                .ok()
                .or_else(|| {
                    let repaired = repair_json_strings(json_str);
                    serde_json::from_str::<serde_json::Value>(&repaired).ok()
                })
                .or_else(|| {
                    // Try to repair incomplete JSON by appending missing brackets/quotes
                    let repaired_incomp = json_str.to_string();
                    for suffix in ["}", "\"}", "\"]}", "\"]}}", "\"}}"] {
                        let candidate = format!("{}{}", repaired_incomp, suffix);
                        let candidate_repaired = repair_json_strings(&candidate);
                        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&candidate_repaired) {
                            return Some(v);
                        }
                    }
                    None
                });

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
