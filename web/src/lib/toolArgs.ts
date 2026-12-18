// Mirrors crates/blazer-client/src/tui/render/utils.rs::format_tool_args_summary
// so tool calls read the same way on web and TUI. `args` arrives as the raw
// JSON string the server sent (see ToolCall.args in types.ts). `name` is the
// tool's own name, for the few rows whose shape only the name tells (lote 246).
export function formatToolArgsSummary(args: string, name?: string): string {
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

  // `find_generation_models` (lote 246): the row names the kind, the operation
  // when it narrows the search, and the words asked for — the same phrase the
  // TUI paints (model_search_phrase in render/utils.rs).
  if (name === 'find_generation_models') {
    const kind = str(parsed.kind) ?? '';
    const operation = str(parsed.operation);
    const query = str(parsed.query);
    let out = kind;
    if (operation) out += ` · ${operation}`;
    if (query) out += ` · «${query}»`;
    if (out) return out;
  }

  // `send_message`: who reads it and what it says. The row cuts it to one line.
  const to = str(parsed.to);
  const text = str(parsed.text);
  if (to && text) return `→ ${to} · «${text.trim()}»`;

  const description = str(parsed.description);
  // A notebook cell names the file AND the cell: the path alone does not say
  // what is about to change in it (lote 228). Same line as the TUI's.
  const cell = str(parsed.cell_id);
  const cellDetail = cell
    ? str(parsed.path)
      ? `${str(parsed.path)} · cell ${cell.trim()}`
      : `cell ${cell.trim()}`
    : undefined;
  // The most useful "what" to pair a description with, in priority order.
  const detail =
    cellDetail ??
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

/** The tools whose arguments ARE a shell line: `bash` on the person's machine
 *  and in a coder job, and the web chat's `workspace_exec` wrapper over the
 *  same shell. */
const SHELL_TOOLS = new Set(['bash', 'workspace_exec']);

/** A shell call as the row paints it — `$ cargo test …` — or `null` when the
 *  tool is not a shell or carries no command to run.
 *
 *  `workspace_exec` used to paint as its own name plus the whole JSON of its
 *  arguments, which is the wrapper and not the order: what the model ran is the
 *  command, and the command is what the reader needs. The TUI paints these
 *  calls that way already. */
export function shellCommandText(name: string, args: string): string | null {
  if (!SHELL_TOOLS.has(name)) return null;
  let parsed: unknown;
  try {
    parsed = JSON.parse(args);
  } catch {
    return null;
  }
  if (typeof parsed !== 'object' || parsed === null) return null;
  const command = (parsed as Record<string, unknown>).command;
  if (typeof command !== 'string' || !command.trim()) return null;
  return `$ ${command.trim()}`;
}
