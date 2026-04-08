use codex_common::tools::ToolType;

/// A parsed tool call request from the model's output.
#[derive(Debug, Clone)]
pub struct ToolCallRequest {
    pub name: String,
    pub arguments: serde_json::Value,
}

/// Parses Hermes-style tool calls from model output.
///
/// Format expected:
/// <tool_call>{"name": "ReadFile", "arguments": {"path": "src/main.rs"}}</tool_call>
pub fn parse_tool_calls(text: &str) -> Vec<ToolCallRequest> {
    let mut calls = Vec::new();
    let mut remaining = text;

    while let Some(start) = remaining.find("<tool_call>") {
        let after_open = &remaining[start + "<tool_call>".len()..];
        if let Some(end) = after_open.find("</tool_call>") {
            let json_str = after_open[..end].trim();
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(json_str) {
                let name = val["name"].as_str().unwrap_or("").to_string();
                let args = val
                    .get("arguments")
                    .cloned()
                    .unwrap_or(serde_json::Value::Object(Default::default()));
                if !name.is_empty() {
                    calls.push(ToolCallRequest { name, arguments: args });
                }
            }
            remaining = &after_open[end + "</tool_call>".len()..];
        } else {
            break;
        }
    }
    calls
}

/// Maps a tool name string to a ToolType variant.
pub fn tool_type_from_name(name: &str) -> Option<ToolType> {
    match name {
        "ReadFile"      => Some(ToolType::ReadFile),
        "WriteFile"     => Some(ToolType::WriteFile),
        "EditFile"      => Some(ToolType::EditFile),
        "ListDir"       => Some(ToolType::ListDir),
        "MoveFile"      => Some(ToolType::MoveFile),
        "CopyFile"      => Some(ToolType::CopyFile),
        "Grep"          => Some(ToolType::Grep),
        "Glob"          => Some(ToolType::Glob),
        "Bash"          => Some(ToolType::Bash),
        "Git"           => Some(ToolType::Git),
        "WebFetch"      => Some(ToolType::WebFetch),
        "WebSearch"     => Some(ToolType::WebSearch),
        "ImageAnalysis" => Some(ToolType::ImageAnalysis),
        "SubAgent"      => Some(ToolType::SubAgent),
        _               => None,
    }
}

/// Returns true if the tool is read-only (safe to auto-approve without user confirmation).
pub fn is_read_only(tool: &ToolType) -> bool {
    matches!(
        tool,
        ToolType::ReadFile | ToolType::ListDir | ToolType::Grep | ToolType::Glob
            | ToolType::WebFetch | ToolType::WebSearch
    )
}
