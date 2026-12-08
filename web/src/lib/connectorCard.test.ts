import { describe, expect, it } from 'bun:test';
import {
  askLines,
  connectorHeading,
  connectorKey,
  connectorLabel,
  increaseLines,
  isMcp,
  jailWarning,
  originLabel,
  stateLabel,
  toolsOf,
  type McpConnector,
  type McpRow,
  type NativeConnector,
} from './connectorCard';

const copy: Record<string, string> = {
  connectorsMcpAsksAlways: 'Pide permiso siempre: { $tools }',
  connectorsMcpReadsOnly: 'Dice que solo leen: { $tools }',
  connectorsMcpUntrusted: 'Sus respuestas llegan envueltas: { $tools }',
  connectorsMcpNowAlso: 'Ahora además: { $what }',
  connectorsMcpDemand_always_ask: '{ $tool } pide permiso siempre',
  connectorsMcpDemand_read_only_lost: '{ $tool } ya no dice que solo lee',
  connectorsMcpStateOn: 'encendido',
  connectorsMcpStateWaiting: 'pide más de lo que aceptaste',
  connectorsMcpJail: 'Un conector local corre sin jaula: puede hacer lo mismo que tú.',
};

function mail(overrides: Partial<McpConnector> = {}): McpConnector {
  return {
    name: 'correo',
    id: 'dev.example.mail',
    version: '0.3.0',
    name_es: 'Correo',
    name_en: 'Mail',
    scope: 'server',
    accepted: true,
    parked: false,
    asks: [
      { kind: 'always_ask', tool: 'mail_send' },
      { kind: 'always_ask', tool: 'mail_reply' },
      { kind: 'read_only', tool: 'mail_read' },
      { kind: 'untrusted_output', tool: 'mail_read' },
    ],
    increases: [],
    ...overrides,
  };
}

// Design of 01-12, §3.4, lote 6 task 2: the enable screen says in plain words
// what a connector asks, in both languages, and names an update that asks for
// more tool by tool.
describe('what a connector asks, in words', () => {
  it('names the connector in the person language and keeps the version', () => {
    expect(connectorLabel(mail(), 'es')).toBe('Correo');
    expect(connectorLabel(mail(), 'en')).toBe('Mail');
    expect(connectorHeading(mail(), 'en')).toBe('Mail 0.3.0');
    // A card with one language only is still readable.
    expect(connectorLabel({ ...mail(), name_es: null }, 'es')).toBe('Mail');
    // A card with no name of its own falls back to the server name.
    expect(connectorLabel({ ...mail(), name_es: null, name_en: null }, 'es')).toBe('correo');
  });

  it('groups the tools by what they ask and says it in one line each', () => {
    const connector = mail();
    expect(toolsOf(connector, 'always_ask')).toEqual(['mail_reply', 'mail_send']);
    expect(askLines(connector, copy)).toEqual([
      'Pide permiso siempre: mail_reply, mail_send',
      'Dice que solo leen: mail_read',
      'Sus respuestas llegan envueltas: mail_read',
    ]);
    // A kind it does not use is not a line, and a card with nothing asked is
    // no lines at all.
    expect(askLines(mail({ asks: [] }), copy)).toEqual([]);
  });

  it('speaks English when the copy is English', () => {
    const english = {
      ...copy,
      connectorsMcpAsksAlways: 'Asks every time: { $tools }',
      connectorsMcpStateOn: 'on',
    };
    expect(askLines(mail(), english)[0]).toBe('Asks every time: mail_reply, mail_send');
    expect(stateLabel(mail(), english)).toBe('on');
  });

  it('names what a new version asks beyond the yes it has', () => {
    const updated = mail({
      version: '0.4.0',
      accepted: false,
      parked: true,
      increases: [
        { kind: 'always_ask', tool: 'mail_read' },
        { kind: 'read_only_lost', tool: 'mail_delete' },
      ],
    });
    expect(increaseLines(updated, copy)).toEqual([
      'Ahora además: mail_read pide permiso siempre',
      'Ahora además: mail_delete ya no dice que solo lee',
    ]);
    expect(stateLabel(updated, copy)).toBe('pide más de lo que aceptaste');
    // The server's English detail is the fallback when a screen has no words
    // for a kind it does not know.
    expect(
      increaseLines(
        { ...updated, increases: [{ kind: 'something_new', tool: 'x', detail: 'x is new' }] },
        { ...copy, connectorsMcpNowAlso: 'Now: { $what }' },
      ),
    ).toEqual(['Now: x is new']);
  });

  it('warns that a local connector runs with no jail, and only then', () => {
    expect(jailWarning([mail()], copy)).toBeNull();
    expect(jailWarning([mail({ scope: 'local' })], copy)).toContain('sin jaula');
    expect(jailWarning([mail({ scope: 'any' })], copy)).toContain('sin jaula');
    expect(jailWarning([], copy)).toBeNull();
  });
});

/** Lote 4 of the 01-12 design, task 2: one list. The rows of Blazer's own
 *  connectors and the MCP ones travel together, and the words say what each
 *  one is and where it comes from. */
describe('the single list', () => {
  const nativeRow: NativeConnector = {
    kind: 'native',
    id: 'youtube',
    name: 'YouTube',
    description: 'Search videos',
    tools: ['youtube_search', 'youtube_inspect'],
    enabled: false,
    origin: 'native',
    state: 'off',
  };
  const mcpRow: McpRow = { ...mail(), kind: 'mcp', origin: 'project', enabled: false, state: 'off' };
  const single = {
    ...copy,
    connectorsOrigin_native: 'de Blazer',
    connectorsOrigin_local: 'MCP de este equipo',
    connectorsOrigin_server: 'MCP del servidor',
    connectorsOrigin_project: 'MCP del proyecto',
    connectorsStateOn: 'encendido',
    connectorsStateOff: 'apagado',
    connectorsStateWaiting: 'conectando',
    connectorsStateDown: 'caído',
  };

  it('tells the two kinds apart', () => {
    expect(isMcp(nativeRow)).toBe(false);
    expect(isMcp(mcpRow)).toBe(true);
  });

  it('says where each row comes from', () => {
    expect(originLabel(nativeRow, single)).toBe('de Blazer');
    expect(originLabel(mcpRow, single)).toBe('MCP del proyecto');
    expect(originLabel({ ...mcpRow, origin: 'server' }, single)).toBe('MCP del servidor');
    expect(originLabel({ ...mcpRow, origin: 'local' }, single)).toBe('MCP de este equipo');
    // A row of an origin with no words yet still says something.
    expect(originLabel({ ...mcpRow, origin: 'unknown' as never }, {})).toBe('unknown');
  });

  it('says the state of both kinds in the same line', () => {
    expect(stateLabel(nativeRow, single)).toBe('apagado');
    expect(stateLabel({ ...nativeRow, enabled: true, state: 'on' }, single)).toBe('encendido');
    expect(stateLabel(mcpRow, single)).toBe('apagado');
    expect(stateLabel({ ...mcpRow, enabled: true, state: 'on' }, single)).toBe('encendido');
    expect(stateLabel({ ...mcpRow, enabled: true, state: 'waiting' }, single)).toBe('conectando');
    expect(stateLabel({ ...mcpRow, enabled: true, state: 'down' }, single)).toBe('caído');
    expect(stateLabel({ ...mcpRow, enabled: false, state: 'parked' }, single)).toBe(
      'pide más de lo que aceptaste',
    );
  });

  it('keeps the plain words of what an mcp connector asks', () => {
    expect(askLines(mcpRow, single)[0]).toBe('Pide permiso siempre: mail_reply, mail_send');
    expect(increaseLines({ ...mcpRow, increases: [{ kind: 'always_ask', tool: 'mail_delete' }] }, single)).toEqual([
      'Ahora además: mail_delete pide permiso siempre',
    ]);
  });
});

// 07-12: la lista de Conectores es UNA, y el servidor la arma pegando los
// conectores propios (con su `id`) y los servidores MCP (con su `name`). Los
// dos espacios de nombres no tienen nada que ver: un MCP llamado `mail` y el
// conector `mail` de Blazer son dos cosas distintas con el mismo texto. Con la
// clave a secas eran `each_key_duplicate` y la app entera caía.
describe('la identidad de una fila de la lista de conectores', () => {
  const native: NativeConnector = {
    kind: 'native',
    id: 'mail',
    name: 'Correo',
    description: '',
    tools: ['mail_list'],
    enabled: true,
    origin: 'native',
    state: 'on',
  };
  const mcp = (name: string): McpRow => ({
    kind: 'mcp',
    name,
    origin: 'server',
    enabled: true,
    state: 'on',
  });

  it('distingue el conector propio del servidor MCP que se llama igual', () => {
    expect(connectorKey(native)).toBe('native:mail');
    expect(connectorKey(mcp('mail'))).toBe('mcp:mail');
    expect(connectorKey(native)).not.toBe(connectorKey(mcp('mail')));
  });

  it('una fila de cada clase que se llamen igual no rompe la lista', () => {
    const rows = [native, mcp('mail')];
    expect(new Set(rows.map(connectorKey)).size).toBe(2);
  });
});
