/** What the MCP form sends to `POST /api/mcp/config/upsert`. */
export type McpServerBody = {
  name: string;
  serverType: 'stdio' | 'http';
  command?: string;
  args?: string[];
  url?: string;
  /** The environment variable the key of a remote server is read from. */
  bearerTokenEnv?: string;
  /** «Trust its “read-only”». Only sent when the box is checked. */
  trustReadOnlyHints?: boolean;
};

export type McpFormFields = {
  name: string;
  command: string;
  args: string;
  url: string;
  /** The name of the variable, never the key itself: nothing here sees it. */
  tokenEnv: string;
  /** «Trust its “read-only”»: off unless the person checks it (11-12, 23.4). */
  trustReadOnlyHints: boolean;
};

/** Why the form cannot be saved yet, as a copy key; null when it can. */
export type McpFormProblem = 'mcpNeedName' | 'mcpNeedTarget' | 'mcpNeedUrl' | null;

/**
 * A url means a server that is already running somewhere and is reached over
 * HTTP; a command means one Blazer starts itself. The url wins, so a command
 * left in the box after trying a remote one does not turn it into a local
 * server.
 */
export function buildMcpServerBody(fields: McpFormFields): McpServerBody {
  const name = fields.name.trim();
  const url = fields.url.trim();
  if (url) {
    const body: McpServerBody = { name, serverType: 'http', url };
    const tokenEnv = fields.tokenEnv.trim();
    if (tokenEnv) body.bearerTokenEnv = tokenEnv;
    // «Trust its “read-only”» is the person's answer, and it only travels when
    // they gave it: the server keeps the file's answer otherwise (11-12, 23.4).
    if (fields.trustReadOnlyHints) body.trustReadOnlyHints = true;
    return body;
  }

  const body: McpServerBody = { name, serverType: 'stdio', command: fields.command.trim() };
  // Split on whitespace: it is how every MCP README writes the arguments, so
  // it is what a person will paste.
  const args = fields.args.trim();
  if (args) body.args = args.split(/\s+/);
  if (fields.trustReadOnlyHints) body.trustReadOnlyHints = true;
  return body;
}

/** Whether the form can be saved, and if not, which copykey says why. */
export function mcpFormProblem(fields: McpFormFields): McpFormProblem {
  if (!fields.name.trim()) return 'mcpNeedName';
  const url = fields.url.trim();
  if (url) {
    // `reqwest` only speaks HTTP, and a saved ftp:// entry would never connect.
    return /^https?:\/\//i.test(url) ? null : 'mcpNeedUrl';
  }
  return fields.command.trim() ? null : 'mcpNeedTarget';
}
