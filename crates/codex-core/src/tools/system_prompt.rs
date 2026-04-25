use super::bash::environment_info;
use codex_common::{PromptWorkload, ToolType};

fn default_prompt_tools(surface: Option<&str>, workload: Option<PromptWorkload>) -> Vec<ToolType> {
    ToolType::all()
        .iter()
        .filter(|tool| should_expose_in_prompt(tool, surface, workload))
        .cloned()
        .collect()
}

fn should_expose_in_prompt(
    tool: &ToolType,
    surface: Option<&str>,
    workload: Option<PromptWorkload>,
) -> bool {
    if surface == Some("web") && workload.unwrap_or_default() == PromptWorkload::Chat {
        return matches!(
            tool,
            ToolType::HostCapabilities
                | ToolType::ToolSearch
                | ToolType::WebFetch
                | ToolType::WebSearch
                | ToolType::ImageAnalysis
        );
    }

    matches!(
        tool,
        ToolType::ReadFile
            | ToolType::WriteFile
            | ToolType::EditFile
            | ToolType::ListDir
            | ToolType::MoveFile
            | ToolType::CopyFile
            | ToolType::Grep
            | ToolType::Glob
            | ToolType::Bash
            | ToolType::Git
            | ToolType::WebFetch
            | ToolType::WebSearch
            | ToolType::ImageAnalysis
            | ToolType::AskUser
            | ToolType::HostCapabilities
            | ToolType::ToolSearch
    ) && workload != Some(PromptWorkload::Autonomous)
}

fn surface_from_host_manifest(manifest: &str) -> Option<String> {
    serde_json::from_str::<serde_json::Value>(manifest)
        .ok()
        .and_then(|value| value.get("runtime").cloned())
        .and_then(|value| value.get("surface").cloned())
        .and_then(|value| value.as_str().map(str::to_string))
}

fn workload_from_host_manifest(manifest: &str) -> Option<PromptWorkload> {
    serde_json::from_str::<serde_json::Value>(manifest)
        .ok()
        .and_then(|value| value.get("runtime").cloned())
        .and_then(|value| value.get("workload").cloned())
        .and_then(|value| value.as_str().map(str::to_string))
        .and_then(|value| match value.as_str() {
            "chat" => Some(PromptWorkload::Chat),
            "coding" => Some(PromptWorkload::Coding),
            "autonomous" => Some(PromptWorkload::Autonomous),
            "fim" => Some(PromptWorkload::Fim),
            _ => None,
        })
}

pub fn prompt_tools_from_host_manifest(manifest: Option<&str>) -> Vec<ToolType> {
    let Some(manifest) = manifest else {
        return default_prompt_tools(None, None);
    };

    let surface = surface_from_host_manifest(manifest);
    let workload = workload_from_host_manifest(manifest);

    let parsed = serde_json::from_str::<serde_json::Value>(manifest)
        .ok()
        .and_then(|value| value.get("tools").cloned())
        .and_then(|value| value.get("available").cloned())
        .and_then(|value| value.as_array().cloned());

    let mut tools = parsed
        .unwrap_or_default()
        .into_iter()
        .filter_map(|entry| {
            entry
                .get("id")
                .and_then(|value| value.as_str())
                .and_then(ToolType::from_name)
        })
        .filter(|tool| should_expose_in_prompt(tool, surface.as_deref(), workload))
        .collect::<Vec<_>>();

    if tools.is_empty() {
        tools = default_prompt_tools(surface.as_deref(), workload);
    }

    tools
}

/// Returns the full tool + environment block to prepend to every system prompt.
///
/// Teaches the model the <tool_call> format, lists all available tools,
/// and injects OS/shell context so commands are generated correctly.
pub fn build_tool_definitions(runtime_hint: Option<&str>, available_tools: &[ToolType]) -> String {
    let env = environment_info();
    let today = chrono::Local::now().format("%Y-%m-%d");
    let tools = if available_tools.is_empty() {
        default_prompt_tools(None, None)
    } else {
        available_tools.to_vec()
    }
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

Core starter tools in this runtime:
{tools}

## Tooling rules
- Use the starter tools listed above.
- Prefer project-aware tools over Bash when a dedicated tool exists.
- If the task depends on host/server features like attachments, artifacts, memory files, or workspace layout, call `host_capabilities` instead of guessing.
- Additional host-specific tools may exist even if they are not prelisted here. Discover them through `host_capabilities` and `tool_search`, then call them by exact name only after the host confirms they exist.
- If a tool is missing, say so plainly instead of pretending it exists.
- Base your next action on the actual runtime context above (date, shell, environment, available tools).
- When this run is server-managed, filesystem, git, artifacts, workspace, and network tools operate on the server host/runtime, not on the user's local desktop unless the host explicitly says otherwise.
- Advanced host features such as artifact publishing, workspace profiles, MCP tools, or specialized server workflows are intentionally discoverable on demand through `host_capabilities` and `tool_search` instead of being exhaustively preloaded here.

## Artifact and output rules
- **Always verify before publishing.** Before calling `artifact_publish`, confirm the output is correct:
  - Code/scripts: compile or run them with `workspace_exec` and check for errors.
  - Documents: inspect the generated file exists and has non-zero size.
  - 3D/CAD files (STL, STEP, OBJ): render or validate with the appropriate CLI tool if available.
  - Never publish a file you have not verified yourself in this session.
- **Workspace exec for generation.** Use `workspace_exec` to run compilers, interpreters, converters, or renderers inside the session sandbox. Available profiles: `git_lab` (Rust/git), `python_lab` (Python/scripts), `docs_lab` (Pandoc/LaTeX/docs), `general` (anything else).
- **File creation inside workspace_exec.** Write files using simple names only — never absolute paths inside sandbox commands. Example: `cat > report.json << 'EOF' ... EOF` or `python3 script.py > output.csv`. The workspace_exec response includes a `relative_cwd` field — this is the path of the sandbox CWD relative to the workspace root.
- **Constructing the artifact_publish source_path.** Combine `relative_cwd` + `/` + filename. Example: if `relative_cwd` is `scratch/general/workspace` and you created `report.json`, call `artifact_publish(source_path="scratch/general/workspace/report.json")`. Never pass absolute paths or paths starting with `./data/` to `artifact_publish`.
- **Publish clean outputs only.** If verification fails, fix the problem first. Do not publish intermediate or broken files and present them as finished work.
"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_direct_tools_include_ask_user() {
        let tools = default_prompt_tools(None, Some(PromptWorkload::Coding));
        assert!(tools.contains(&ToolType::AskUser));
    }

    #[test]
    fn web_chat_tools_exclude_ask_user() {
        let tools = default_prompt_tools(Some("web"), Some(PromptWorkload::Chat));
        assert!(!tools.contains(&ToolType::AskUser));
    }

    #[test]
    fn autonomous_tools_exclude_ask_user() {
        let tools = default_prompt_tools(Some("tui"), Some(PromptWorkload::Autonomous));
        assert!(!tools.contains(&ToolType::AskUser));
    }
}
