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
}

/** The `mcp_status` frame as a toast. The detail can carry the server's whole
 *  output: the card takes its first line, and Settings has the rest. */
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
    default:
      return null;
  }
}
