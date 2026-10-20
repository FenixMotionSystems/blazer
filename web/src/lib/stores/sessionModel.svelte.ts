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
 * Anota el modelo que está seleccionado ahora como el de la sesión. Se llama
 * cuando sale un turno (lo que viaja en el mensaje) y al elegir modelo con la
 * sesión abierta. Sin sesión o sin modelo, no hace nada.
 */
export function rememberSessionModelFor(sessionId: string | null | undefined): void {
  if (!sessionId) return;
  const ref = currentSelectionRef();
  if (!ref) return;
  writeMap(rememberSessionModel(readMap(), sessionId, ref));
}

/** Lo que el turno enviaría ahora mismo: proveedor+modelo en server, modelo en directo. */
export function currentSelectionRef(): SessionModelRef | null {
  if (!isServerMode(conn.config)) {
    const model = conn.config.model?.trim();
    return model ? { model } : null;
  }
  const providerId = conn.config.serverProviderId?.trim();
  const model = conn.config.serverModel?.trim();
  return providerId && model ? { providerId, model } : null;
}

/** Olvida el modelo de una sesión borrada. */
export function forgetSessionModelFor(sessionId: string): void {
  const map = readMap();
  const next = forgetSessionModel(map, sessionId);
  if (next !== map) writeMap(next);
}
