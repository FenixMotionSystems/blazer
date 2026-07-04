// Mirrors crates/blazer-client/src/tui/render/utils.rs::format_tool_args_summary
// so tool calls read the same way on web and TUI. `args` arrives as the raw
// JSON string the server sent (see ToolCall.args in types.ts).
export function formatToolArgsSummary(args: string): string {
  let parsed: Record<string, unknown>;
  try {
    const value: unknown = JSON.parse(args);
    if (typeof value !== 'object' || value === null || Array.isArray(value)) {
      return args;
    }
    parsed = value as Record<string, unknown>;
  } catch {
    return args;
  }

  const str = (v: unknown): string | undefined =>
    typeof v === 'string' && v.trim() ? v : undefined;

  const description = str(parsed.description);
  // The most useful "what" to pair a description with, in priority order.
  const detail =
    str(parsed.command) ??
    str(parsed.query) ??
    str(parsed.path) ??
    str(parsed.url) ??
    str(parsed.subcommand);

  // A human description is the whole point of showing this — surface it for ANY
  // tool that carries one (tool_search, workspace_exec, …), not just command
  // tools. Pair it with the concrete detail when there is one.
  if (description) {
    return detail ? `${description} — ${detail}` : description;
  }
  if (detail) return detail;

  return args;
}
