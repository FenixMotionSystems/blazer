// Cómo se lleva una conversación del chat web: el par proveedor/modelo con el
// que corre y el modo en que pregunta.
//
// Hasta el lote 192 el par vivía en el `localStorage` de cada navegador y el
// modo en memoria, así que el mismo chat abierto en el móvil salía con otro
// modelo y otro modo. Ahora los guarda el servidor con la conversación
// (`GET/POST /api/sessions/:id/prefs`) y aquí se leen y se escriben sin fiarse
// de lo que llegue: un campo vacío, un servidor viejo o un modo que la web ya
// no ofrece no pueden dejar la píldora ni el chip con un nombre imposible.

import { isChatMode, type ChatMode } from '$lib/chat/chatModes';
import type { SessionModelRef } from '$lib/sessionModel';

export interface SessionPrefs {
  providerId?: string;
  model?: string;
  /** El nombre tal cual se guardó: puede no ser un modo que la web ofrezca. */
  mode?: string;
}

function text(value: unknown): string | undefined {
  return typeof value === 'string' && value.trim() ? value.trim() : undefined;
}

/** Lo que el servidor contestó, con solo lo que se puede usar. */
export function parseSessionPrefs(raw: unknown): SessionPrefs {
  if (typeof raw !== 'object' || raw === null) return {};
  const { providerId, model, mode } = raw as Record<string, unknown>;
  const prefs: SessionPrefs = {};
  const provider = text(providerId);
  const chosenModel = text(model);
  const chosenMode = text(mode);
  if (provider) prefs.providerId = provider;
  if (chosenModel) prefs.model = chosenModel;
  if (chosenMode && isChatMode(chosenMode)) prefs.mode = chosenMode;
  return prefs;
}

/** El par que pone en la píldora, o `null` si la conversación no guarda uno. */
export function pairFromPrefs(prefs: SessionPrefs): SessionModelRef | null {
  if (!prefs.model) return null;
  return prefs.providerId
    ? { providerId: prefs.providerId, model: prefs.model }
    : { model: prefs.model };
}

/** El modo que pone en el chip, o `null` si no guarda uno que la web ofrezca. */
export function modeFromPrefs(prefs: SessionPrefs): ChatMode | null {
  return prefs.mode && isChatMode(prefs.mode) ? prefs.mode : null;
}

/** El cuerpo de la escritura: solo lo que cambia, para no reescribir el resto. */
export function prefsBody(prefs: SessionPrefs): Record<string, string> {
  const body: Record<string, string> = {};
  if (prefs.providerId) body.providerId = prefs.providerId;
  if (prefs.model) body.model = prefs.model;
  if (prefs.mode) body.mode = prefs.mode;
  return body;
}
