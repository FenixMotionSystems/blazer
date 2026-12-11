// El par y el modo de una conversación, guardados donde se ven desde cualquier
// aparato: en el servidor, con la propia conversación (lote 192).
//
// Antes vivían aquí al lado — el par en `blazer_session_models` y el modo en
// `blazer.chatMode` — y eso hacía que el mismo chat saliera distinto en el
// móvil. El navegador solo guarda ahora la caché de lo último que vio, para
// pintar algo antes de que el servidor conteste.

import { app, setChatMode } from '$lib/stores/app.svelte';
import { effectiveServerUrl, isServerMode, conn, serverFetch } from '$lib/stores/connection.svelte';
import { parseSessionPrefs, prefsBody, type SessionPrefs } from '$lib/sessionPrefs';
import type { ChatMode } from '$lib/chat/chatModes';

/** Lo que el servidor contestó en esta pestaña, por conversación. */
const cache = new Map<string, SessionPrefs>();

function prefsUrl(sessionId: string): string | null {
  if (!isServerMode(conn.config)) return null;
  const base = effectiveServerUrl();
  const id = sessionId.trim();
  if (!base || !id) return null;
  return `${base}/api/sessions/${encodeURIComponent(id)}/prefs`;
}

/**
 * Lo que el servidor guarda de una conversación, o `null` cuando no la conoce
 * (un id que el navegador acaba de inventar) o no se puede preguntar.
 */
export async function fetchSessionPrefs(sessionId: string): Promise<SessionPrefs | null> {
  const url = prefsUrl(sessionId);
  if (!url) return null;
  try {
    const res = await serverFetch(url, { signal: AbortSignal.timeout(5000) });
    if (!res.ok) return null;
    const prefs = parseSessionPrefs(await res.json());
    cache.set(sessionId, prefs);
    return prefs;
  } catch {
    // A server that is away answers nothing; the chat still opens with what
    // this browser remembers.
    return null;
  }
}

/**
 * Escribe en la conversación lo que cambió — el par cuando se elige modelo, el
 * modo cuando se cambia el chip — y nunca el resto.
 *
 * Es best-effort a propósito: la píldora y el chip ya se han movido, y un
 * servidor que no contesta no puede deshacer eso ni romper el chat. Una
 * conversación temporal no se guarda en ninguna parte.
 */
export async function saveSessionPrefs(sessionId: string, prefs: SessionPrefs): Promise<void> {
  const id = sessionId.trim();
  const url = prefsUrl(id);
  if (!url || app.incognito) return;
  const body = prefsBody(prefs);
  if (Object.keys(body).length === 0) return;
  try {
    await serverFetch(url, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify(body),
      signal: AbortSignal.timeout(5000),
    });
    cache.set(id, { ...cache.get(id), ...prefs });
  } catch {
    // Not saved: the next turn carries the pair and the mode anyway, and the
    // server records them then.
  }
}

/** Lo que esta pestaña ya sabe de la conversación, sin preguntar. */
export function cachedSessionPrefs(sessionId: string | null | undefined): SessionPrefs {
  const id = sessionId?.trim();
  return (id && cache.get(id)) || {};
}

/**
 * Cambia el modo del chat abierto y lo guarda con él. El modo es de la
 * conversación, no del navegador: abrir otro chat trae el suyo.
 */
export function setChatModeForChat(mode: ChatMode): void {
  setChatMode(mode);
  if (app.activeChatId) void saveSessionPrefs(app.activeChatId, { mode });
}
