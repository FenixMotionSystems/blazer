/**
 * Modelo con el que se habló en una sesión de chat. `providerId` solo existe en
 * modo server; en directo basta con el modelo.
 */
export interface SessionModelRef {
  providerId?: string;
  model: string;
}

export type SessionModelMap = Record<string, SessionModelRef>;

/** Tope de sesiones recordadas: el mapa vive en localStorage y no debe crecer sin límite. */
export const SESSION_MODEL_LIMIT = 200;

function isNonEmptyString(value: unknown): value is string {
  return typeof value === 'string' && value.trim() !== '';
}

/** Parsea el mapa guardado. Cualquier cosa rara se descarta en vez de romper la app. */
export function parseSessionModelMap(raw: string | null | undefined): SessionModelMap {
  if (typeof raw !== 'string' || raw === '') return {};
  let data: unknown;
  try {
    data = JSON.parse(raw);
  } catch {
    return {};
  }
  if (typeof data !== 'object' || data === null || Array.isArray(data)) return {};

  const out: SessionModelMap = {};
  for (const [sessionId, entry] of Object.entries(data as Record<string, unknown>)) {
    if (typeof entry !== 'object' || entry === null) continue;
    const { providerId, model } = entry as Record<string, unknown>;
    if (!isNonEmptyString(model)) continue;
    out[sessionId] = isNonEmptyString(providerId)
      ? { providerId: providerId.trim(), model: model.trim() }
      : { model: model.trim() };
  }
  return out;
}

/**
 * Anota el modelo de una sesión. Devuelve un mapa nuevo: la sesión pasa al final
 * (la más reciente) y, si hay más de SESSION_MODEL_LIMIT, se caen las más antiguas.
 */
export function rememberSessionModel(
  map: SessionModelMap,
  sessionId: string | null | undefined,
  ref: SessionModelRef | null | undefined,
): SessionModelMap {
  if (!isNonEmptyString(sessionId) || !ref || !isNonEmptyString(ref.model)) return map;
  const next: SessionModelMap = {};
  for (const [id, entry] of Object.entries(map)) {
    if (id !== sessionId) next[id] = entry;
  }
  next[sessionId] = ref.providerId?.trim()
    ? { providerId: ref.providerId.trim(), model: ref.model.trim() }
    : { model: ref.model.trim() };

  const ids = Object.keys(next);
  if (ids.length <= SESSION_MODEL_LIMIT) return next;
  const trimmed: SessionModelMap = {};
  for (const id of ids.slice(ids.length - SESSION_MODEL_LIMIT)) trimmed[id] = next[id];
  return trimmed;
}

/** Quita una sesión borrada. Devuelve un mapa nuevo. */
export function forgetSessionModel(map: SessionModelMap, sessionId: string): SessionModelMap {
  if (!(sessionId in map)) return map;
  const next: SessionModelMap = {};
  for (const [id, entry] of Object.entries(map)) {
    if (id !== sessionId) next[id] = entry;
  }
  return next;
}

/**
 * Qué modelo aplicar al abrir una sesión, o null si no hay que hacer nada:
 * no hay recuerdo, el recuerdo es de otro modo (server/directo), ya está
 * seleccionado, o su proveedor ya no existe en el servidor.
 */
export function pickSessionModelToApply(
  remembered: SessionModelRef | undefined,
  current: { providerId?: string | null; model?: string | null },
  serverMode: boolean,
  availableProviderIds: readonly string[] | null,
): SessionModelRef | null {
  if (!remembered) return null;
  if (serverMode !== isNonEmptyString(remembered.providerId)) return null;
  if (serverMode && availableProviderIds && !availableProviderIds.includes(remembered.providerId as string)) {
    return null;
  }
  const sameProvider = !serverMode || remembered.providerId === current.providerId;
  if (sameProvider && remembered.model === current.model) return null;
  return remembered;
}
