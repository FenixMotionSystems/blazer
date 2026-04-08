import type { ServerCapabilities, ConnectionConfig } from '$lib/types';

export type ConnStatus = 'idle' | 'connecting' | 'connected' | 'error';

const STORAGE_KEY = 'blazer_conn_config';

const DISCONNECTED_CAPS: ServerCapabilities = {
  chat: false, coder: false, fim: false,
  vision: false, webSearch: false, oracleCall: false,
  agentModel: '—',
};

const DEFAULT_CONFIG: ConnectionConfig = {
  mode:      'local',
  serverUrl: 'http://localhost:8080',
};

function loadConfig(): ConnectionConfig {
  if (typeof localStorage === 'undefined') return { ...DEFAULT_CONFIG };
  try {
    const raw = localStorage.getItem(STORAGE_KEY);
    return raw ? (JSON.parse(raw) as ConnectionConfig) : { ...DEFAULT_CONFIG };
  } catch {
    return { ...DEFAULT_CONFIG };
  }
}

export const conn = $state({
  config:    loadConfig(),
  caps:      { ...DISCONNECTED_CAPS } as ServerCapabilities,
  status:    'idle' as ConnStatus,
  statusMsg: '',
});

/** Call after any config change to persist to localStorage. */
export function persistConfig(): void {
  if (typeof localStorage === 'undefined') return;
  localStorage.setItem(STORAGE_KEY, JSON.stringify(conn.config));
}

export async function probeServer(): Promise<void> {
  if (conn.config.mode === 'offline') {
    conn.status = 'idle';
    conn.caps = { ...DISCONNECTED_CAPS };
    return;
  }

  conn.status    = 'connecting';
  conn.statusMsg = '';

  const url = conn.config.mode === 'direct'
    ? null
    : `${conn.config.serverUrl}/api/capabilities`;

  if (!url) {
    // direct provider — assume full chat capability, no server features
    conn.caps = {
      chat: true, coder: false, fim: false,
      vision: false, webSearch: false, oracleCall: false,
      agentModel: conn.config.model ?? '—',
    };
    conn.status = 'connected';
    return;
  }

  try {
    const res = await fetch(url, { signal: AbortSignal.timeout(5000) });
    if (!res.ok) throw new Error(`HTTP ${res.status}`);
    const data = await res.json() as ServerCapabilities;
    conn.caps   = data;
    conn.status = 'connected';
  } catch (e) {
    conn.caps      = { ...DISCONNECTED_CAPS };
    conn.status    = 'error';
    conn.statusMsg = (e as Error).message;
  }
}
