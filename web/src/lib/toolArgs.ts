// Mirrors crates/blazer-client/src/tui/render/utils.rs::format_tool_args_summary
// so tool calls read the same way on web and TUI. `args` arrives as the raw
// JSON string the server sent (see ToolCall.args in types.ts).
export function formatToolArgsSummary(args: string): string {
  let parsed: Record<string, unknown>;
  try {
    parsed = JSON.parse(args);
  } catch {
    return args;
  }

  const command = typeof parsed.command === 'string' ? parsed.command : undefined;
  if (command !== undefined) {
    const description = typeof parsed.description === 'string' ? parsed.description : '';
    return description ? `${description} — ${command}` : command;
  }

  return args;
}
