/**
 * What an MCP connector asks of the person, in the words the Connectors screen
 * shows. Design of 01-12, §3.4: the enable screen has to say it plainly — the
 * tools that ask every time, the ones that only read — and an update that asks
 * for more has to be named line by line.
 *
 * Lote 4 of the same design folds this into one list: `/api/connectors` sends
 * one array of rows, each saying what it is (`kind`) and where it comes from
 * (`origin`). The words are here, in both languages, so the component stays
 * markup.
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

/** Where a row comes from: Blazer itself, this machine, a project, or the server. */
export type ConnectorOrigin = 'native' | 'local' | 'server' | 'project';

/** Blazer's own connector, as the server lists it. */
export type NativeConnector = {
  kind: 'native';
  id: string;
  name: string;
  description: string;
  tools: string[];
  enabled: boolean;
  origin: 'native';
  state: string;
  available?: boolean;
  /** Where it found its key, its file or its helper binaries (26.4). */
  found?: string | null;
  /** What it looked at and did not find, when nothing turned up. */
  missing?: string | null;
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

/** An MCP row of the single list: a card when it has one, its switch, and where
 *  it came from. */
export type McpRow = McpConnector & {
  kind: 'mcp';
  origin: ConnectorOrigin;
  enabled: boolean;
  state: string;
  tools?: string[];
};

/** One row of the single Connectors list. */
export type ConnectorRow = NativeConnector | McpRow;

type Copy = Record<string, string | undefined>;

/** Whether this row is an MCP connector rather than one of Blazer's own. */
export function isMcp(row: ConnectorRow): row is McpRow {
  return row.kind === 'mcp';
}

/**
 * What makes a row itself, for the keyed list the Connectors screen draws.
 *
 * The server sends one array: Blazer's own connectors (known by their `id`)
 * followed by the MCP servers (known by their `name`), and the two id spaces
 * are unrelated. A server declared as `mail` in `mcp.json` is a different thing
 * from the built-in `mail` connector and both must be listed, but their bare
 * names are the same string — two equal keys took the whole web to the «500»
 * page (07-12). The kind is part of the identity, so both rows show.
 */
export function connectorKey(row: ConnectorRow): string {
  return isMcp(row) ? `mcp:${row.name}` : `native:${row.id}`;
}

/** Where the row comes from, in the person's language. */
export function originLabel(row: ConnectorRow, copy: Copy): string {
  return copy[`connectorsOrigin_${row.origin}`] ?? row.origin;
}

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

/** On, off, connecting or down; an MCP row waiting for a yes says so. */
export function stateLabel(row: ConnectorRow | McpConnector, copy: Copy): string {
  if ('kind' in row && row.kind === 'native') {
    return row.enabled ? (copy.connectorsStateOn ?? '') : (copy.connectorsStateOff ?? '');
  }
  const mcp = row as McpRow;
  if (mcp.parked || mcp.state === 'parked') return copy.connectorsMcpStateWaiting ?? '';
  if (mcp.state === 'waiting') return copy.connectorsStateWaiting ?? '';
  if (mcp.state === 'down') return copy.connectorsStateDown ?? '';
  if (mcp.state === 'off') return copy.connectorsStateOff ?? '';
  return copy.connectorsMcpStateOn ?? '';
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
