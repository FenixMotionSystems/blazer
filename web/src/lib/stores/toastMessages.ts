export type ToastKind = 'info' | 'success' | 'warning' | 'error';

export interface ToastContent {
  kind: ToastKind;
  title: string;
  body: string;
  /** Stays until dismissed: for what must not pass unseen. */
  sticky: boolean;
}

interface McpStatusCopy {
  mcpLost: string;
  mcpRecovered: string;
  mcpDown: string;
  mcpSignIn: string;
  mcpSignedIn: string;
}

/** The `mcp_status` frame as a toast. The detail can carry the server's whole
 *  output: the card takes its first line, and Settings has the rest. A connector
 *  waiting for a sign-in stays on screen: it is the person's turn, and a notice
 *  that scrolls away leaves them with a connector that answers 401 and no way to
 *  learn why (lote 119). */
export function mcpStatusToast(
  status: { server: string; state: string; detail: string },
  copy: McpStatusCopy,
): ToastContent | null {
  const title = `MCP · ${status.server}`;
  const withReason = (text: string) => {
    const reason = status.detail.split('\n')[0];
    return reason ? `${text}\n${reason}` : text;
  };
  switch (status.state) {
    case 'lost':
      return { kind: 'warning', title, body: withReason(copy.mcpLost), sticky: false };
    case 'recovered':
      return { kind: 'success', title, body: copy.mcpRecovered, sticky: false };
    case 'down':
      return { kind: 'error', title, body: withReason(copy.mcpDown), sticky: true };
    // The server's own connector answered 401. The browser that finishes it is
    // this one, so the news is here and not only in the TUI.
    case 'signin':
      return { kind: 'warning', title, body: copy.mcpSignIn, sticky: true };
    case 'authenticated':
      return { kind: 'success', title, body: copy.mcpSignedIn, sticky: false };
    default:
      return null;
  }
}
