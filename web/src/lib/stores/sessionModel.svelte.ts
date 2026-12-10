import { conn, isServerMode } from '$lib/stores/connection.svelte';
import {
  forgetSessionModel,
  parseSessionModelMap,
  rememberSessionModel,
  type SessionModelMap,
  type SessionModelRef,
} from '$lib/sessionModel';

/** Mapa sesión → modelo con el que se habló. Clave aparte: no mezclar con la config de conexión. */
const STORAGE_KEY = 'blazer_session_models';

let cache: SessionModelMap | null = null;

/**
 * El par que esta pestaña manda en el próximo turno cuando no hay sesión
 * abierta (un chat nuevo, o uno que aún no tiene id). `sessionId` nulo = «el
 * chat que se está componiendo»: sigue valiendo hasta que se abra otro.
 *
 * No se guarda en `localStorage` a propósito: al recargar manda el defecto del
 * servidor, que es la fuente de verdad. Elegir un modelo aquí no escribe el
 * defecto de nadie (diseño `2026-11-14-modelo-por-sesion`, paso 7).
 */
let picked = $state<(SessionModelRef & { sessionId: string | null }) | null>(null);

function readMap(): SessionModelMap {
  if (cache) return cache;
  if (typeof localStorage === 'undefined') return (cache = {});
  try {
    cache = parseSessionModelMap(localStorage.getItem(STORAGE_KEY));
  } catch {
    cache = {};
  }
  return cache;
}

function writeMap(next: SessionModelMap): void {
  cache = next;
  if (typeof localStorage === 'undefined') return;
  try {
    localStorage.setItem(STORAGE_KEY, JSON.stringify(next));
  } catch {
    // Storage lleno o bloqueado: se pierde la memoria, no el chat.
  }
}

/** Modelo recordado para una sesión, si lo hay. */
export function rememberedSessionModel(sessionId: string): SessionModelRef | undefined {
  return readMap()[sessionId];
}

/**
 * El par de una sesión: el recordado, el elegido en esta pestaña para el chat
 * que se está componiendo, o el defecto que publica el servidor. En directo,
 * el modelo de la conexión.
 *
 * Es lo que pinta la píldora del modelo y lo que viaja en cada `message`: una
 * sesión que no ha elegido nada usa el defecto, pero elegir aquí no lo mueve.
 */
export function selectedPair(sessionId: string | null | undefined): SessionModelRef | null {
  if (!isServerMode(conn.config)) {
    const model = conn.config.model?.trim();
    return model ? { model } : null;
  }
  const key = sessionId?.trim() || null;
  // The pick made in this tab is the freshest answer: the memory is what a
  // previous run left, and it is read only until the person chooses again.
  if (picked && (picked.sessionId === null || picked.sessionId === key)) {
    return { providerId: picked.providerId, model: picked.model };
  }
  const remembered = key ? rememberedSessionModel(key) : undefined;
  if (remembered?.providerId && remembered.model) return remembered;
  const providerId = conn.backend?.activeProviderId?.trim();
  const model = conn.backend?.activeModel?.trim();
  return providerId && model ? { providerId, model } : null;
}

/** Elige el par con el que hablará la sesión indicada (nulo = un chat nuevo). */
export function selectPairForTurn(
  ref: SessionModelRef | null | undefined,
  sessionId: string | null | undefined,
): void {
  const model = ref?.model?.trim();
  if (!model) return;
  const providerId = ref?.providerId?.trim() || undefined;
  picked = { sessionId: sessionId?.trim() || null, providerId, model };
}

/** Vuelve al defecto del servidor para el próximo chat. */
export function clearSelectedPair(): void {
  picked = null;
}

/** Anota un par concreto como el de una sesión. Sin sesión o sin modelo, no hace nada. */
export function rememberSessionPairFor(
  sessionId: string | null | undefined,
  ref: SessionModelRef | null | undefined,
): void {
  if (!sessionId?.trim()) return;
  const map = readMap();
  const next = rememberSessionModel(map, sessionId, ref);
  if (next !== map) writeMap(next);
}

/**
 * Anota el modelo que está seleccionado ahora como el de la sesión. Se llama
 * cuando sale un turno (lo que viaja en el mensaje) y al elegir modelo con la
 * sesión abierta. Sin sesión o sin modelo, no hace nada.
 */
export function rememberSessionModelFor(sessionId: string | null | undefined): void {
  if (!sessionId?.trim()) return;
  rememberSessionPairFor(sessionId, selectedPair(sessionId));
}

/** Olvida el modelo de una sesión borrada. */
export function forgetSessionModelFor(sessionId: string): void {
  const map = readMap();
  const next = forgetSessionModel(map, sessionId);
  if (next !== map) writeMap(next);
}
