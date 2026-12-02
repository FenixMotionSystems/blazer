/**
 * What an MCP connector asks of the person, in the words the Connectors screen
 * shows. Design of 01-12, §3.4: the enable screen has to say it plainly — the
 * tools that ask every time, the ones that only read — and an update that asks
 * for more has to be named line by line.
 *
 * The server sends the card and the comparison (`/api/connectors`, the `mcp`
 * array); the words are here, in both languages, so the component stays markup.
 */

/** One thing a connector wants from a tool. */
export type ConnectorAsk = {
  kind: 'always_ask' | 'read_only' | 'untrusted_output' | string;
  tool: string;
};

/** One thing it asks now that it did not ask before. */
export type ConnectorIncrease = {
  kind: string;
  tool: string;
  detail?: string;
};

/** A connector with a card, as the server lists it. */
export type McpConnector = {
  name: string;
  id?: string | null;
  version?: string | null;
  name_es?: string | null;
  name_en?: string | null;
  description_es?: string | null;
  description_en?: string | null;
  scope?: string | null;
  asks?: ConnectorAsk[];
  increases?: ConnectorIncrease[];
  accepted?: boolean;
  parked?: boolean;
  warnings?: string[];
};

type Copy = Record<string, string | undefined>;

/** The name in the person's language, falling back to the other one. */
export function connectorLabel(connector: McpConnector, locale: string): string {
  const spanish = locale.toLowerCase().startsWith('es');
  const first = spanish ? connector.name_es : connector.name_en;
  const other = spanish ? connector.name_en : connector.name_es;
  return first || other || connector.name;
}

/** `Correo 0.3.0`, or just the name when the card carries no version. */
export function connectorHeading(connector: McpConnector, locale: string): string {
  const label = connectorLabel(connector, locale);
  return connector.version ? `${label} ${connector.version}` : label;
}

/** The tools of one kind, joined for a line: `mail_send, mail_reply`. */
export function toolsOf(connector: McpConnector, kind: string): string[] {
  return (connector.asks ?? [])
    .filter((ask) => ask.kind === kind)
    .map((ask) => ask.tool)
    .sort();
}

/** `Pide permiso siempre: a, b` for each kind the connector uses. */
export function askLines(connector: McpConnector, copy: Copy): string[] {
  const lines: string[] = [];
  const kinds: [string, string][] = [
    ['always_ask', 'connectorsMcpAsksAlways'],
    ['read_only', 'connectorsMcpReadsOnly'],
    ['untrusted_output', 'connectorsMcpUntrusted'],
  ];
  for (const [kind, key] of kinds) {
    const tools = toolsOf(connector, kind);
    if (tools.length === 0) continue;
    lines.push(fill(copy[key] ?? '', { tools: tools.join(', ') }));
  }
  return lines;
}

/** `Ahora además: leer pide permiso siempre`, one per new demand. */
export function increaseLines(connector: McpConnector, copy: Copy): string[] {
  return (connector.increases ?? []).map((increase) => {
    const what = fill(copy[`connectorsMcpDemand_${increase.kind}`] ?? increase.detail ?? increase.kind, {
      tool: increase.tool,
    });
    return fill(copy.connectorsMcpNowAlso ?? '', { what });
  });
}

/** On, or off waiting for the person's yes. */
export function stateLabel(connector: McpConnector, copy: Copy): string {
  return connector.parked ? (copy.connectorsMcpStateWaiting ?? '') : (copy.connectorsMcpStateOn ?? '');
}

/** The no-jail warning, when any of these connectors may run on this machine. */
export function jailWarning(connectors: McpConnector[], copy: Copy): string | null {
  const local = connectors.some((connector) => {
    const scope = (connector.scope ?? 'any').toLowerCase();
    return scope === 'local' || scope === 'any';
  });
  return local ? (copy.connectorsMcpJail ?? null) : null;
}

/** Fluent-style `{ $name }` filling, the way the TUI writes its templates. */
function fill(template: string, values: Record<string, string>): string {
  let out = template;
  for (const [key, value] of Object.entries(values)) {
    out = out.split(`{ $${key} }`).join(value);
  }
  return out;
}
