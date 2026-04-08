use super::bash::environment_info;

/// Returns the full tool + environment block to prepend to every system prompt.
///
/// Teaches the model the <tool_call> format, lists all available tools,
/// and injects OS/shell context so commands are generated correctly.
pub fn build_tool_definitions() -> String {
    let env = environment_info();
    format!(r#"## Environment
{env}

## Tools

You have access to the following tools. To call a tool, output EXACTLY this format
(the JSON must be on one line, no extra text before or after the tag):

<tool_call>{{"name": "ToolName", "arguments": {{"arg1": "value1"}}}}</tool_call>

After a tool call you will receive the result and can continue reasoning.
When you are done and have no more tool calls to make, respond normally without any `<tool_call>` tags.

### ReadFile
Read the full content of a file.
Arguments: `{{"path": "string"}}`

### WriteFile
Write content to a file (creates or overwrites).
Arguments: `{{"path": "string", "content": "string"}}`

### EditFile
Replace an exact string in a file (first occurrence only).
Arguments: `{{"path": "string", "old_string": "string", "new_string": "string"}}`

### ListDir
List directory contents (name, type, size, modified). Prefer this over Bash ls/Get-ChildItem.
Arguments: `{{"path": "string (optional, defaults to .)"}}`

### MoveFile
Move or rename a file or directory. Creates parent dirs automatically.
Arguments: `{{"from": "string", "to": "string"}}`

### CopyFile
Copy a file to a new path. Creates parent dirs automatically.
Arguments: `{{"from": "string", "to": "string"}}`

### Grep
Search file contents with a regex pattern.
Arguments: `{{"pattern": "string", "path": "string (optional, file or dir)"}}`

### Glob
Find files matching a glob pattern.
Arguments: `{{"pattern": "string", "path": "string (optional)"}}`

### Bash
Execute a shell command using the detected shell above.
Arguments: `{{"command": "string"}}`

### Git
Execute a git command (e.g. status, diff, log, add, commit).
Arguments: `{{"command": "string"}}`
"#)
}
