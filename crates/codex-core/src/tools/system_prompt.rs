use super::bash::environment_info;
use codex_common::ToolType;

/// Returns the full tool + environment block to prepend to every system prompt.
///
/// Teaches the model the <tool_call> format, lists all available tools,
/// and injects OS/shell context so commands are generated correctly.
pub fn build_tool_definitions(runtime_hint: Option<&str>) -> String {
    let env = environment_info();
    let today = chrono::Local::now().format("%Y-%m-%d");
    let tools = ToolType::all()
        .iter()
        .map(ToolType::prompt_description)
        .collect::<Vec<_>>()
        .join("\n");
    let runtime_hint_block = runtime_hint
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| format!("\n## Host Runtime Hints\n{}\n", value))
        .unwrap_or_default();

    format!(
        r#"## Runtime Context
Current local date: {today}

## Environment
{env}
{runtime_hint_block}

## Tools

You have access to the following tools. To call a tool, output EXACTLY this format
(the JSON must be on one line, no extra text before or after the tag):

<tool_call>{{"name": "read_file", "arguments": {{"path": "src/main.rs"}}}}</tool_call>

After a tool call you will receive the result and can continue reasoning.
When you are done and have no more tool calls to make, respond normally without any `<tool_call>` tags.

Available tools in this runtime:
{tools}

## Tooling rules
- Use only the tools listed above.
- Prefer project-aware tools over Bash when a dedicated tool exists.
- If the task depends on host/server features like attachments, artifacts, memory files, or workspace layout, call `host_capabilities` instead of guessing.
- If a tool is missing, say so plainly instead of pretending it exists.
- Base your next action on the actual runtime context above (date, shell, environment, available tools).
"#
    )
}
