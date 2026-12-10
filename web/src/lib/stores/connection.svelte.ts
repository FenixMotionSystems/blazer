import type { BackendState, ServerCapabilities, ConnectionConfig } from '$lib/types';
import { SUPPORTS_DIRECT_PROVIDER } from '$lib/runtime';
import { snapshotFromAddProviderBody } from '$lib/providerActions';
import { refreshCapabilitiesQuietly } from '$lib/serverCapabilities';
import { migrateLegacyServerUrl, pickServerUrl } from '$lib/serverUrl';
import { streamLimitsFor, type StreamLimits } from '$lib/streamGuard';

export type ConnStatus = 'idle' | 'connecting' | 'connected' | 'error';

const STORAGE_KEY = 'blazer_conn_config';
let _restoringServerSelection = false;

export interface DirectProviderPreset {
  id: string;
  label: string;
  baseUrl: string;
  defaultModel: string;
  source?: 'local' | 'lan' | 'cloud';
  provider?: string;
  apiKeyEnv?: string;
}

const DISCONNECTED_CAPS: ServerCapabilities = {
  chat: false, coder: false, fim: false,
  vision: false, webSearch: false, oracleCall: false,
  agentModel: '—',
};

export const DIRECT_PROVIDER_PRESETS = $state<DirectProviderPreset[]>([
  {
    id: 'openrouter',
    label: 'OpenRouter',
    baseUrl: 'https://openrouter.ai/api/v1',
    defaultModel: 'google/gemma-4-26b-a4b-it:free',
    source: 'cloud',
    provider: 'openai_compat',
    apiKeyEnv: 'OPENROUTER_API_KEY',
  },
  {
    id: 'openai',
    label: 'OpenAI',
    baseUrl: 'https://api.openai.com/v1',
    defaultModel: 'gpt-4o-mini',
    source: 'cloud',
    provider: 'openai_compat',
    apiKeyEnv: 'OPENAI_API_KEY',
  },
  {
    id: 'anthropic',
    label: 'Anthropic',
    baseUrl: 'https://api.anthropic.com/v1',
    defaultModel: 'claude-sonnet-4-5',
    source: 'cloud',
    provider: 'anthropic_compat',
    apiKeyEnv: 'ANTHROPIC_API_KEY',
  },
  {
    id: 'ollama',
    label: 'Ollama',
    baseUrl: 'http://localhost:11434',
    defaultModel: 'llama3.2',
    source: 'local',
    provider: 'openai_compat',
  },
  {
    id: 'lmstudio',
    label: 'LM Studio',
    baseUrl: 'http://localhost:1234',
    defaultModel: 'local-model',
    source: 'local',
    provider: 'openai_compat',
  },
  {
    id: 'llamacpp',
    label: 'llama.cpp',
    baseUrl: 'http://localhost:8081',
    defaultModel: 'local-model',
    source: 'local',
    provider: 'openai_compat',
  },
]);

const DEFAULT_CONFIG: ConnectionConfig = {
  mode:      'server',
  // Empty = same-origin (talk to whatever host:port served this page). The web
  // is normally served by the blazer server, so that's the right default; a
  // baked-in localhost broke every non-localhost access. See `$lib/serverUrl`.
  serverUrl: '',
  serverProviderId: undefined,
  serverModel: undefined,
  providerKind: 'openrouter',
  directBaseUrl: 'https://openrouter.ai/api/v1',
};

function normalizeConnectionMode(mode?: string): ConnectionConfig['mode'] {
  if (!SUPPORTS_DIRECT_PROVIDER) return 'server';
  return mode === 'direct' ? 'direct' : 'server';
}

function loadConfig(): ConnectionConfig {
  if (typeof localStorage === 'undefined') return { ...DEFAULT_CONFIG };
  try {
    const raw = localStorage.getItem(STORAGE_KEY);
    if (!raw) return { ...DEFAULT_CONFIG };
    const parsed = JSON.parse(raw) as ConnectionConfig;
    return {
      ...DEFAULT_CONFIG,
      ...parsed,
      mode: normalizeConnectionMode(parsed.mode),
      // Persisted configs from before same-origin defaulting carry the old
      // hardcoded localhost default; drop it so same-origin wins.
      serverUrl: migrateLegacyServerUrl(parsed.serverUrl),
    };
  } catch {
    return { ...DEFAULT_CONFIG };
  }
}

export const conn = $state({
  config:    loadConfig(),
  caps:      { ...DISCONNECTED_CAPS } as ServerCapabilities,
  backend:   null as BackendState | null,
  directModels: [] as string[],
  status:    'idle' as ConnStatus,
  statusMsg: '',
  get providers() { return DIRECT_PROVIDER_PRESETS; }
});

function persistServerSelectionFromBackend(data: BackendState | null): void {
  if (!data) return;
  conn.config.serverProviderId = data.activeProviderId?.trim() || undefined;
  conn.config.serverModel = data.activeModel?.trim() || undefined;
  persistConfig();
}

async function maybeRestorePreferredServerBackend(
  snapshot: BackendState | null,
): Promise<void> {
  if (_restoringServerSelection) return;
  if (!snapshot) return;

  const preferredProviderId = conn.config.serverProviderId?.trim();
  const preferredModel = conn.config.serverModel?.trim();
  if (!preferredProviderId) {
    persistServerSelectionFromBackend(snapshot);
    return;
  }

  const providerExists = snapshot.providers.some((provider) => provider.id === preferredProviderId);
  const providerDiffers = snapshot.activeProviderId !== preferredProviderId;
  const modelDiffers = Boolean(
    preferredModel
      && snapshot.activeModel?.trim() !== preferredModel,
  );

  if (!providerExists || (!providerDiffers && !modelDiffers)) {
    persistServerSelectionFromBackend(snapshot);
    return;
  }

  _restoringServerSelection = true;
  try {
    await selectBackend(preferredProviderId, preferredModel);
  } finally {
    _restoringServerSelection = false;
  }
}

/** Call after any config change to persist to localStorage. */
export function persistConfig(): void {
  if (typeof localStorage === 'undefined') return;
  localStorage.setItem(STORAGE_KEY, JSON.stringify(conn.config));
}

export function serverAuthHeaders(headers?: HeadersInit): Headers {
  const authenticated = new Headers(headers);
  const token = conn.config.apiToken?.trim();
  if (token) authenticated.set('authorization', `Bearer ${token}`);
  return authenticated;
}

/** Registered by the auth store: invoked whenever the server answers a protected
 *  request with 401, so the UI can drop back to the login screen on token
 *  expiry/revocation. Kept here (not imported from auth) to avoid a store cycle. */
let _onUnauthorized: (() => void) | null = null;
export function setUnauthorizedHandler(fn: (() => void) | null): void {
  _onUnauthorized = fn;
}

export async function serverFetch(input: RequestInfo | URL, init: RequestInit = {}): Promise<Response> {
  const res = await fetch(input, { ...init, headers: serverAuthHeaders(init.headers) });
  if (res.status === 401) {
    try { _onUnauthorized?.(); } catch { /* never let the hook break the caller */ }
  }
  return res;
}

export function serverWebSocketUrl(baseUrl: string): string {
  const url = new URL(`${normalizeUrl(baseUrl).replace(/^http/, 'ws')}/ws/chat`);
  const token = conn.config.apiToken?.trim();
  if (token) url.searchParams.set('token', token);
  return url.toString();
}

/** `/ws/remote/watch/{id}?token=…` — following a session that runs on somebody's
 *  computer. The id is the TUI's own session key: `load_session` knows nothing
 *  about it (crates/blazer-common/src/remote_session.rs). */
export function serverRemoteWatchUrl(baseUrl: string, sessionId: string): string {
  const url = new URL(
    `${normalizeUrl(baseUrl).replace(/^http/, 'ws')}/ws/remote/watch/${encodeURIComponent(sessionId)}`,
  );
  const token = conn.config.apiToken?.trim();
  if (token) url.searchParams.set('token', token);
  return url.toString();
}

export function serverAssetUrl(url: string): string {
  const token = conn.config.apiToken?.trim();
  if (!token) return url;
  const authenticated = new URL(url, typeof window === 'undefined' ? 'http://localhost' : window.location.href);
  authenticated.searchParams.set('token', token);
  return authenticated.toString();
}

function normalizeUrl(value: string): string {
  return value.trim().replace(/\/$/, '');
}

function normalizeOpenAiCompatBaseUrl(value: string): string {
  return normalizeUrl(value)
    .replace(/\/chat\/completions$/, '')
    .replace(/\/models$/, '');
}

function normalizeProviderSource(value: unknown, baseUrl: string): DirectProviderPreset['source'] {
  const source = typeof value === 'string' ? value.trim().toLowerCase() : '';
  if (source === 'local' || source === 'lan' || source === 'cloud') return source;
  const normalized = baseUrl.trim().toLowerCase();
  if (
    normalized.includes('://localhost') ||
    normalized.includes('://127.') ||
    normalized.includes('://[::1]')
  ) {
    return 'local';
  }
  if (
    normalized.includes('://10.') ||
    normalized.includes('://192.168.') ||
    /:\/\/172\.(1[6-9]|2\d|3[0-1])\./.test(normalized)
  ) {
    return 'lan';
  }
  return 'cloud';
}

function directPresetById(providerKind?: string): DirectProviderPreset | undefined {
  return DIRECT_PROVIDER_PRESETS.find((preset) => preset.id === providerKind?.trim().toLowerCase());
}

function normalizeCatalogPreset(input: Partial<DirectProviderPreset> & { default_model?: string; base_url?: string; api_key_env?: string }): DirectProviderPreset | null {
  const id = input.id?.trim().toLowerCase();
  const baseUrl = (input.baseUrl ?? input.base_url ?? '').trim();
  const defaultModel = (input.defaultModel ?? input.default_model ?? '').trim();
  if (!id || !baseUrl || !defaultModel) return null;

  return {
    id,
    label: input.label?.trim() || id,
    baseUrl,
    defaultModel,
    source: normalizeProviderSource(input.source, baseUrl),
    provider: input.provider?.trim() || 'openai_compat',
    apiKeyEnv: (input.apiKeyEnv ?? input.api_key_env)?.trim() || undefined,
  };
}

async function httpErrorMessage(res: Response): Promise<string> {
  const fallback = `HTTP ${res.status}`;
  const text = await res.text().catch(() => '');
  if (!text.trim()) return fallback;
  try {
    const parsed = JSON.parse(text) as { error?: string; message?: string; detail?: string };
    const detail = parsed.error ?? parsed.message ?? parsed.detail;
    return detail ? `${fallback}: ${detail}` : fallback;
  } catch {
    return `${fallback}: ${text.slice(0, 240)}`;
  }
}

export async function refreshProviderCatalog(baseUrl = serverBaseUrl()): Promise<void> {
  if (!baseUrl) return;

  const res = await serverFetch(`${baseUrl}/api/provider-catalog`, {
    signal: AbortSignal.timeout(5000),
  });
  if (!res.ok) throw new Error(`HTTP ${res.status}`);

  const body = await res.json() as { providers?: Array<Partial<DirectProviderPreset> & { default_model?: string; base_url?: string; api_key_env?: string }> };
  const next = (body.providers ?? [])
    .map(normalizeCatalogPreset)
    .filter((preset): preset is DirectProviderPreset => Boolean(preset));
  if (next.length === 0) return;

  DIRECT_PROVIDER_PRESETS.splice(0, DIRECT_PROVIDER_PRESETS.length, ...next);
}

/** The first-byte and silence deadlines for the direct provider in `config`. */
export function directStreamLimits(config: ConnectionConfig = conn.config): StreamLimits {
  return streamLimitsFor({
    source: directPresetById(config.providerKind)?.source,
    baseUrl: directBaseUrl(config),
    firstByteTimeoutSecs: config.firstByteTimeoutSecs,
    silenceTimeoutSecs: config.silenceTimeoutSecs,
  });
}

export function directBaseUrl(config: ConnectionConfig = conn.config): string {
  if (!SUPPORTS_DIRECT_PROVIDER) return '';
  const configured = config.directBaseUrl?.trim();
  if (configured) return normalizeOpenAiCompatBaseUrl(configured);

  const preset = directPresetById(config.providerKind);
  return preset ? normalizeOpenAiCompatBaseUrl(preset.baseUrl) : '';
}

export function isServerMode(config: ConnectionConfig = conn.config): boolean {
  return normalizeConnectionMode(config.mode) !== 'direct';
}

export async function refreshDirectModels(): Promise<string[]> {
  if (!SUPPORTS_DIRECT_PROVIDER) {
    throw new Error('Direct provider mode is disabled in the browser build');
  }
  const baseUrl = directBaseUrl();
  if (!baseUrl) throw new Error('Configure a direct endpoint first');

  const headers: HeadersInit = {};
  if (conn.config.apiKey?.trim()) {
    headers.authorization = `Bearer ${conn.config.apiKey.trim()}`;
  }

  const res = await fetch(openAiCompatUrl(baseUrl, '/models'), {
    headers,
    signal: AbortSignal.timeout(5000),
  });
  if (!res.ok) throw new Error(`HTTP ${res.status}`);
  const body = await res.json() as { data?: Array<{ id?: string }> };
  conn.directModels = (body.data ?? [])
    .map((entry) => entry.id?.trim() ?? '')
    .filter((id, index, all) => id.length > 0 && all.indexOf(id) === index);
  return conn.directModels;
}

export function openAiCompatUrl(baseUrl: string, path: '/chat/completions' | '/models'): string {
  const normalized = normalizeOpenAiCompatBaseUrl(baseUrl);
  if (!normalized) return '';
  if (normalized.endsWith('/v1')) return `${normalized}${path}`;
  return `${normalized}/v1${path}`;
}

export function applyDirectPreset(presetId: string): void {
  if (!SUPPORTS_DIRECT_PROVIDER) return;
  const preset = directPresetById(presetId);
  conn.config.providerKind = presetId;
  if (!preset) return;

  conn.config.directBaseUrl = preset.baseUrl;
  if (!conn.config.model?.trim()) {
    conn.config.model = preset.defaultModel;
  }
}

/** Effective server base URL: an explicit override wins, else the page origin
 *  (the web is served by the server, so same-origin is the default). */
export function effectiveServerUrl(): string {
  const origin =
    typeof window !== 'undefined' && window.location?.origin
      ? window.location.origin
      : undefined;
  return pickServerUrl(conn.config.serverUrl, origin);
}

function serverBaseUrl(): string | null {
  if (!isServerMode()) return null;
  return effectiveServerUrl();
}

/** Extract the most informative error string from a failed Response.
 *  Surfaces the raw upstream provider error (e.g. a 451 HTML page from a
 *  cross-border-blocked endpoint) instead of a generic "HTTP 500". */
async function errorFromResponse(res: Response): Promise<string> {
  const raw = await res.text().catch(() => '');
  if (raw) {
    try {
      const json = JSON.parse(raw);
      const detail = json?.error ?? json?.message ?? json?.detail;
      if (typeof detail === 'string' && detail.trim()) return detail.trim();
    } catch {
      // Not JSON — return the raw body (HTML error pages, plain text, etc.).
    }
    return raw.trim().slice(0, 2000);
  }
  return `HTTP ${res.status} ${res.statusText}`.trim();
}

export async function fetchBackendState(): Promise<void> {
  const baseUrl = serverBaseUrl();
  if (!baseUrl) {
    conn.backend = null;
    return;
  }

  try {
    const res = await serverFetch(`${baseUrl}/api/backend`, { signal: AbortSignal.timeout(5000) });
    if (!res.ok) throw new Error(`HTTP ${res.status}`);
    const data = await res.json() as BackendState & { error?: string };
    if (data.error) throw new Error(data.error);
    conn.backend = data;
    persistServerSelectionFromBackend(data);
    await maybeRestorePreferredServerBackend(data);
  } catch {
    conn.backend = null;
  }
}

export async function selectBackend(providerId: string, modelName?: string): Promise<void> {
  const baseUrl = serverBaseUrl();
  if (!baseUrl) return;

  const res = await serverFetch(`${baseUrl}/api/backend/select`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({
      providerId,
      modelName: modelName?.trim() ? modelName.trim() : undefined,
    }),
    signal: AbortSignal.timeout(5000),
  });

  if (!res.ok) throw new Error(await errorFromResponse(res));
  const data = await res.json() as BackendState & { error?: string };
  if (data.error) throw new Error(data.error);
  conn.backend = data;
  persistServerSelectionFromBackend(data);
  await probeServer();
}

export async function refreshBackendModels(providerId: string): Promise<void> {
  const baseUrl = serverBaseUrl();
  if (!baseUrl) return;

  const res = await serverFetch(`${baseUrl}/api/backend/refresh-models`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ providerId }),
    signal: AbortSignal.timeout(15000),
  });

  if (!res.ok) throw new Error(await errorFromResponse(res));
  const data = await res.json() as BackendState & { error?: string };
  if (data.error) throw new Error(data.error);
  conn.backend = data;
  await probeServer();
}

export async function updateBackendConfig(
  providerId: string,
  patch: {
    provider?: string;
    baseUrl?: string;
    modelName?: string;
    apiKey?: string;
    apiKeyEnv?: string;
  },
): Promise<void> {
  const baseUrl = serverBaseUrl();
  if (!baseUrl) return;

  const payload: Record<string, string> = {
    providerId,
  };
  if (patch.provider?.trim()) payload.provider = patch.provider.trim();
  if (patch.baseUrl?.trim()) payload.baseUrl = patch.baseUrl.trim();
  if (patch.modelName?.trim()) payload.modelName = patch.modelName.trim();
  if (patch.apiKey !== undefined) payload.apiKey = patch.apiKey;
  if (patch.apiKeyEnv !== undefined) payload.apiKeyEnv = patch.apiKeyEnv;

  const res = await serverFetch(`${baseUrl}/api/backend/update`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(payload),
    signal: AbortSignal.timeout(10000),
  });

  if (!res.ok) throw new Error(`HTTP ${res.status}`);
  const data = await res.json() as BackendState & { error?: string };
  if (data.error) throw new Error(data.error);
  conn.backend = data;
  await probeServer();
}

/** llama-server slot settings for a local provider, as saved on the server. */
export interface LocalSlotsSettings {
  agentSlots: number[];
  auxSlot?: number;
  slotCacheToDisk: boolean;
  slotCacheMaxGb?: number;
}

/** What the provider's own `/props` says about its slots. */
export interface LocalSlotsProps {
  providerId: string;
  reachable: boolean;
  slotsNctx?: number[];
  totalSlots?: number;
  error?: string;
}

/**
 * Save a local provider's llama-server slot positions. The server persists them
 * with the rest of the provider and forgets its old bookkeeping, because which
 * conversation sat in slot 0 says nothing about a server with different slots.
 */
export async function saveLocalSlots(
  providerId: string,
  settings: LocalSlotsSettings,
): Promise<void> {
  const baseUrl = serverBaseUrl();
  if (!baseUrl || !providerId) return;
  const res = await serverFetch(`${baseUrl}/api/backend/local-slots`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ providerId, ...settings }),
  });
  if (!res.ok) throw new Error(`HTTP ${res.status}`);
  const data = (await res.json()) as BackendState & { error?: string };
  if (data.error) throw new Error(data.error);
  conn.backend = data;
}

/**
 * The conversations waiting for a llama-server slot right now.
 *
 * A turn queued for the local model is not working, and saying it is would be a
 * lie about where the time goes: it is waiting for a slot whose cache is worth
 * keeping. Returned rather than written into `app`, because `app` already
 * imports this module (writing back would make the cycle real). Cheap by design
 * — one GET — and only called while a turn is running.
 */
export async function fetchLocalSlotQueue(): Promise<Set<string> | null> {
  const baseUrl = serverBaseUrl();
  if (!baseUrl) return null;
  try {
    const res = await serverFetch(`${baseUrl}/api/backend`);
    if (!res.ok) return null;
    const data = (await res.json()) as BackendState;
    conn.backend = data;
    const queued = new Set<string>();
    for (const slots of data.localSlots ?? []) {
      for (const session of slots.waitingSessions ?? []) queued.add(session);
    }
    return queued;
  } catch {
    // A transient failure leaves the caller's last known queue in place.
    return null;
  }
}

/**
 * Ask the provider's llama-server how many slots it serves and how big they
 * are (`/props`). Live on purpose: the answer is the server's configuration.
 */
export async function fetchLocalSlotsProps(providerId: string): Promise<LocalSlotsProps | null> {
  const baseUrl = serverBaseUrl();
  if (!baseUrl || !providerId) return null;
  const res = await serverFetch(
    `${baseUrl}/api/backend/local-slots/props?providerId=${encodeURIComponent(providerId)}`,
  );
  if (!res.ok) throw new Error(`HTTP ${res.status}`);
  return (await res.json()) as LocalSlotsProps;
}

/**
 * Set (or clear, when `reasoningEffort` is undefined/empty) the reasoning
 * effort for a single model of a provider. Reasoning effort is stored
 * per-model on the server (a provider like OpenRouter hosts many models with
 * wildly different reasoning-effort support), so this is scoped by model
 * rather than being a flat per-provider patch like `updateBackendConfig`.
 */
export async function updateModelReasoningEffort(
  providerId: string,
  model: string,
  reasoningEffort: string | undefined,
): Promise<void> {
  const baseUrl = serverBaseUrl();
  if (!baseUrl || !providerId || !model) return;

  const res = await serverFetch(`${baseUrl}/api/backend/set-model-reasoning-effort`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({
      providerId,
      model,
      reasoningEffort: reasoningEffort || null,
    }),
    signal: AbortSignal.timeout(10000),
  });

  if (!res.ok) throw new Error(`HTTP ${res.status}`);
  const data = await res.json() as BackendState & { error?: string };
  if (data.error) throw new Error(data.error);
  conn.backend = data;
}

/**
 * The reasoning-effort levels the given provider/model combination actually
 * accepts (e.g. MiniMax documents none at all, so it answers an empty list;
 * DeepSeek collapses low/medium into "high" and only meaningfully distinguishes
 * none/high/max).
 *
 * An empty answer is an ANSWER: nobody describes levels for this model, and the
 * picker then offers «Auto» only. It used to be replaced by a hand-written
 * `none/low/medium/high`, so a model no catalogue and no endpoint describes
 * showed invented levels and picking one could send a rung it rejects (08-12).
 * `null` is the other case — the question could not be asked or not answered —
 * and the caller keeps its own idea of the ladder.
 */
export async function fetchValidEfforts(providerId: string, model: string): Promise<string[] | null> {
  const baseUrl = serverBaseUrl();
  if (!baseUrl || !providerId || !model) return null;

  try {
    const res = await serverFetch(
      `${baseUrl}/api/backend/valid-efforts?providerId=${encodeURIComponent(providerId)}&model=${encodeURIComponent(model)}`,
      { signal: AbortSignal.timeout(5000) },
    );
    if (!res.ok) return null;
    const data = await res.json() as { valid?: string[] };
    return Array.isArray(data.valid) ? data.valid : null;
  } catch {
    return null;
  }
}

export async function addBackendProvider(input: {
  id: string;
  label?: string;
  provider?: string;
  source?: 'local' | 'lan' | 'cloud';
  baseUrl?: string;
  modelName?: string;
  apiKey?: string;
  apiKeyEnv?: string;
  visionSupported?: boolean;
  audioSupported?: boolean;
  videoSupported?: boolean;
}): Promise<void> {
  const baseUrl = serverBaseUrl();
  if (!baseUrl) return;

  const payload: Record<string, string | boolean | string[]> = {
    id: input.id.trim(),
  };
  if (input.label?.trim()) payload.label = input.label.trim();
  if (input.provider?.trim()) payload.provider = input.provider.trim();
  if (input.source?.trim()) payload.source = input.source.trim();
  if (input.baseUrl?.trim()) payload.baseUrl = input.baseUrl.trim();
  if (input.modelName?.trim()) payload.modelName = input.modelName.trim();
  if (input.apiKey !== undefined) payload.apiKey = input.apiKey;
  if (input.apiKeyEnv !== undefined) payload.apiKeyEnv = input.apiKeyEnv;
  if (input.visionSupported) payload.visionSupported = true;
  // The full input list only when audio or video is declared: providers the
  // catalogue does not know (PrimaLabs) cannot get them any other way.
  if (input.audioSupported || input.videoSupported) {
    payload.inputModalities = [
      'text',
      ...(input.visionSupported ? ['image'] : []),
      ...(input.audioSupported ? ['audio'] : []),
      ...(input.videoSupported ? ['video'] : []),
    ];
  }

  const res = await serverFetch(`${baseUrl}/api/backend/add-provider`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(payload),
    signal: AbortSignal.timeout(10000),
  });

  if (!res.ok) throw new Error(await httpErrorMessage(res));
  const body = await res.json() as (Partial<BackendState> & { state?: BackendState | null; error?: string });
  if (body.error) throw new Error(body.error);
  const snapshot = snapshotFromAddProviderBody<BackendState>(body);
  if (!snapshot) {
    // An add always answers a snapshot; if it did not, read the real one
    // rather than leave `conn.backend` half-built. Bounded by its own 5 s.
    await fetchBackendState();
    return;
  }
  conn.backend = snapshot;
  persistServerSelectionFromBackend(snapshot);
  // No `probeServer()` here: saving is not checking. It used to chain
  // `/api/capabilities` + `/api/provider-catalog` + `/api/backend` (up to 15 s
  // more) behind a save that had already succeeded, and the form sat on
  // "Añadiendo…" for all of it. The model list is asked for separately, by
  // `checkProviderModels`; the capability flags follow on their own, unawaited
  // and only able to write `conn.caps`.
  void refreshCapabilities();
}

/**
 * The capability flags, on their own.
 *
 * Saving or removing a provider changes what the server can do, so `conn.caps`
 * has to be asked for again — but it is asked for in the background, by a
 * function that writes `conn.caps` and nothing else. It must not touch
 * `conn.status` (a failed refresh would put the whole connection in error) nor
 * `conn.backend` (it would wipe a provider list that is already correct).
 */
export async function refreshCapabilities(): Promise<void> {
  const baseUrl = serverBaseUrl();
  if (!baseUrl) return;

  await refreshCapabilitiesQuietly({
    fetchCaps: async (signal) => {
      const res = await serverFetch(`${baseUrl}/api/capabilities`, { signal });
      if (!res.ok) throw new Error(`HTTP ${res.status}`);
      return await res.json();
    },
    apply: (caps) => {
      conn.caps = caps;
    },
  });
}

/**
 * The model list of a provider, on demand and cancelable.
 *
 * Separate from the save on purpose: this is the request that can take long
 * (the provider answers `/models` through the server's 15 s budget), so a
 * failure here is a warning next to that provider, never a busy form. The
 * signal lets the settings modal drop it when it closes.
 */
export async function checkProviderModels(providerId: string, signal?: AbortSignal): Promise<void> {
  const baseUrl = serverBaseUrl();
  if (!baseUrl) return;

  const res = await serverFetch(`${baseUrl}/api/backend/refresh-models`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ providerId }),
    // The caller brings its own deadline; this is the backstop for a signal-less call.
    signal: signal ?? AbortSignal.timeout(15000),
  });

  if (!res.ok) throw new Error(await httpErrorMessage(res));
  const data = await res.json() as BackendState & { error?: string };
  if (data.error) throw new Error(data.error);
  conn.backend = data;
  persistServerSelectionFromBackend(data);
}

export async function removeProvider(id: string): Promise<void> {
  const baseUrl = serverBaseUrl();
  if (!baseUrl) return;

  const res = await serverFetch(`${baseUrl}/api/backend/remove-provider`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ id }),
    signal: AbortSignal.timeout(10000),
  });

  if (!res.ok) throw new Error(await httpErrorMessage(res));
  const data = await res.json() as BackendState & { error?: string };
  if (data.error) throw new Error(data.error);
  conn.backend = data;
  persistServerSelectionFromBackend(data);
  // Same as the add path: no `await probeServer()`. The snapshot is already
  // what the list renders, and the probe only made the row take seconds to
  // disappear. Removing a provider can drop roles (coder, fim, vision), so the
  // flags are refreshed behind the form, not in front of it.
  void refreshCapabilities();
  // The catalog is served without the ids the user has configured, so a
  // removal gives an id back to it. `probeServer` was the only caller of this,
  // and without it the "Catálogo" would miss that template until a reload.
  void refreshProviderCatalog().catch(() => {});
}

/**
 * Turn a configured provider off, or back on (lote 163).
 *
 * Nothing is deleted: the key and the settings stay in `providers.json` and the
 * provider simply stops being used. The answer is the WHOLE backend state, the
 * same shape `GET /api/backend` has, so the list renders what the server did —
 * including the `disabledRoutes` of the routes that fell back — instead of
 * guessing. Off is stored as `enabled: false`; on removes the field again.
 */
export async function setProviderEnabled(providerId: string, enabled: boolean): Promise<void> {
  const baseUrl = serverBaseUrl();
  if (!baseUrl || !providerId) return;

  const res = await serverFetch(`${baseUrl}/api/backend/set-provider-enabled`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ providerId, enabled }),
    signal: AbortSignal.timeout(10000),
  });

  if (!res.ok) throw new Error(await httpErrorMessage(res));
  const data = await res.json() as BackendState & { error?: string };
  if (data.error) throw new Error(data.error);
  conn.backend = data;
  persistServerSelectionFromBackend(data);
  // Switching a provider off moves the routes that pointed at it (vision, fim,
  // title…), so the capability flags are stale: refreshed behind the list, the
  // same way add and remove do it, never in front of the switch.
  void refreshCapabilities();
}

export async function removeBackendModel(providerId: string, model: string): Promise<void> {
  const baseUrl = serverBaseUrl();
  if (!baseUrl) return;

  const res = await serverFetch(`${baseUrl}/api/backend/remove-model`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ providerId, model }),
    signal: AbortSignal.timeout(10000),
  });

  if (!res.ok) throw new Error(`HTTP ${res.status}`);
  const data = await res.json() as BackendState & { error?: string };
  if (data.error) throw new Error(data.error);
  conn.backend = data;
  persistServerSelectionFromBackend(data);
}

export async function updateBackendRoutes(patch: {
  activeProviderId?: string;
  fimProviderId?: string;
  visionProviderId?: string;
  oracleProviderId?: string;
  ocrProviderId?: string;
  titleProviderId?: string;
  webFilterProviderId?: string;
  decisionProviderId?: string;
  fimModel?: string;
  visionModel?: string;
  oracleModel?: string;
  ocrModel?: string;
  titleModel?: string;
  webFilterModel?: string;
  decisionModel?: string;
  decisionThreshold?: number;
}): Promise<void> {
  const baseUrl = serverBaseUrl();
  if (!baseUrl) return;

  const res = await serverFetch(`${baseUrl}/api/backend/routes`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(patch),
    signal: AbortSignal.timeout(10000),
  });

  if (!res.ok) throw new Error(`HTTP ${res.status}`);
  const data = await res.json() as BackendState & { error?: string };
  if (data.error) throw new Error(data.error);
  conn.backend = data;
  await probeServer();
}

export interface ResearchSettingsPayload {
  research: {
    searcher_model: string;
    curator_model: string;
    reviewer_model: string;
    reviewer_enabled: boolean;
    max_tool_calls: number;
    max_searches_per_topic: number;
    snapshot_context_pct: number;
    retention_hours: number;
  };
  toolsWeb: {
    search_filter_enabled: boolean;
    filter_min_results: number;
    filter_keep: number;
    fetch_mode: string;
  };
}

/** Live Deep Research settings (`[research]` + `[tools.web]`). */
export async function fetchResearchSettings(): Promise<ResearchSettingsPayload | null> {
  const baseUrl = serverBaseUrl();
  if (!baseUrl) return null;
  const res = await serverFetch(`${baseUrl}/api/backend/research-settings`, {
    signal: AbortSignal.timeout(5000),
  });
  if (!res.ok) return null;
  return (await res.json()) as ResearchSettingsPayload;
}

/** Update live Deep Research settings (same backend-config update path). */
export async function updateResearchSettings(
  payload: ResearchSettingsPayload,
): Promise<ResearchSettingsPayload | null> {
  const baseUrl = serverBaseUrl();
  if (!baseUrl) return null;
  const res = await serverFetch(`${baseUrl}/api/backend/research-settings`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(payload),
    signal: AbortSignal.timeout(10000),
  });
  if (!res.ok) throw new Error(`HTTP ${res.status}`);
  return (await res.json()) as ResearchSettingsPayload;
}

export async function probeServer(): Promise<void> {
  if (conn.config.mode === 'direct') {
    if (!SUPPORTS_DIRECT_PROVIDER) {
      conn.config.mode = 'server';
      persistConfig();
      await probeServer();
      return;
    }
    conn.status = 'connecting';
    conn.statusMsg = '';
    conn.backend = null;
    conn.directModels = [];

    const baseUrl = directBaseUrl();
    const model = conn.config.model?.trim();
    if (!baseUrl || !model) {
      conn.caps = { ...DISCONNECTED_CAPS };
      conn.status = 'error';
      conn.statusMsg = 'Configura endpoint y modelo para el modo directo';
      return;
    }

    try {
      await refreshDirectModels();

      conn.caps = {
        chat: true, coder: false, fim: false,
        vision: false, webSearch: false, oracleCall: false,
        agentModel: model,
        providerId: conn.config.providerKind?.trim() || 'direct',
        providerLabel: conn.config.providerKind?.trim() || 'Direct API',
      };
      conn.status = 'connected';
      return;
    } catch (e) {
      conn.caps = { ...DISCONNECTED_CAPS };
      conn.directModels = [];
      conn.status = 'error';
      conn.statusMsg = (e as Error).message;
      return;
    }
  }

  conn.status    = 'connecting';
  conn.statusMsg = '';

  // By here the direct-mode branch above has already returned, so the mode is
  // always 'server' and the capabilities endpoint is the only target.
  const url = `${effectiveServerUrl()}/api/capabilities`;

  try {
    const res = await serverFetch(url, { signal: AbortSignal.timeout(5000) });
    if (!res.ok) throw new Error(`HTTP ${res.status}`);
    const data = await res.json() as ServerCapabilities;
    conn.caps   = data;
    conn.status = 'connected';
    conn.directModels = [];
    try {
      await refreshProviderCatalog(effectiveServerUrl());
    } catch {
      // Keep built-in web presets if the server does not expose the catalog.
    }
    await fetchBackendState();
  } catch (e) {
    conn.caps      = { ...DISCONNECTED_CAPS };
    conn.backend   = null;
    conn.directModels = [];
    conn.status    = 'error';
    conn.statusMsg = (e as Error).message;
  }
}
