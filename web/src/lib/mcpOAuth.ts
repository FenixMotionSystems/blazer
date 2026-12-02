/**
 * The MCP login from the web.
 *
 * A remote MCP server that asks for OAuth needs a person in a browser: the
 * server answers `POST /api/mcp/oauth/start/<name>` with the address to open,
 * and the authorization server sends them back to
 * `/api/mcp/oauth/callback` on this same server, which finishes the exchange.
 *
 * Nothing here ever sees a token: the browser gets a page that says whether the
 * login worked, and the token stays in the server's credential store.
 */

/** The route that starts a login for one server. */
export function oauthStartPath(name: string): string {
  return `/api/mcp/oauth/start/${encodeURIComponent(name.trim())}`;
}

/** Where the authorization server is told to send the person back to. */
export const OAUTH_CALLBACK_PATH = '/api/mcp/oauth/callback';

/** What `oauth` on a server view says: `required`, `authenticated` or `not_required`. */
export type McpOAuthState = string | undefined;

/**
 * Whether this server is waiting for a login. A local server, or one whose
 * token is still good, is not.
 */
export function mcpNeedsLogin(oauth: McpOAuthState): boolean {
  return oauth === 'required';
}

/** The address to open, out of what the start route answered. */
export function authorizeUrlFrom(answer: unknown): string | null {
  if (!answer || typeof answer !== 'object') return null;
  const url = (answer as { authorizeUrl?: unknown }).authorizeUrl;
  return typeof url === 'string' && url.trim() ? url : null;
}
