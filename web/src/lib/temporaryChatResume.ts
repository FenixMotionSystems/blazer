// Una conversación temporal (incógnito) vive lo que vive la pestaña: puedes
// tener varias a la vez, salen en «Recientes» y te mueves entre ellas y las
// guardadas sin perderlas, pero recargar la página las olvida — pantalla, barra
// de direcciones y memoria (diseño 09-12).
//
// El servidor sí las guarda, marcadas `ephemeral` y fuera de la lista y del
// índice, un día después de su última actividad. Por eso la página es la que
// tiene que asegurarse de que no queda nada de una: un id suyo que sobreviva a
// la recarga acaba recibiendo el primer turno de la siguiente, y el servidor
// pone las palabras de hoy debajo del transcript de ayer (el «empalme» que
// contó Javiju el 09-12; la cadena, en temporaryChatResume.test.ts).
//
// Antes de esto la compilación guardaba el id de la temporal abierta y la
// reabría al recargar, que era cómo una conversación sobrevivía a la pestaña.

const TEMPORARY_CHAT_STORAGE_KEY = 'blazer_active_temporary_chat_v1';

type IdStorage = Pick<Storage, 'getItem' | 'setItem' | 'removeItem'>;

/** Sweep the slot the previous build left behind.
 *
 *  Nothing reads it any more: the id of a temporary conversation is not worth
 *  keeping outside the page. It is removed on load so an upgraded tab does not
 *  start with one already written. */
export function forgetTemporaryChatSlot(storage: IdStorage): void {
  storage.removeItem(TEMPORARY_CHAT_STORAGE_KEY);
}

/**
 * The id of the open conversation as it may be written OUTSIDE this tab: the
 * memory slot and the address bar. `null` for a temporary one.
 *
 *  Two places can call a conversation temporary — the incognito flag (what the
 *  composer draws) and the session's own `ephemeral` mark (what the sidebar and
 *  the server know) — and reading only the flag is how a temporary ended up in
 *  `blazer_active_chat_id_v1`: the next load opened it with the flag off and no
 *  row behind it (Ember, 08-12). Two fields say the same thing, so the answer is
 *  the OR of them.
 *
 *  The address is the other half: `/chat/<id>` survives a reload, so naming a
 *  temporary there is exactly what made one survive the page (Javiju, 09-12).
 */
export function chatIdOutsideTheTab(input: {
  activeChatId: string | null;
  incognito: boolean;
  sessions: readonly { id: string; ephemeral?: boolean }[];
}): string | null {
  const id = input.activeChatId?.trim() || null;
  if (!id) return null;
  const temporary = input.incognito || input.sessions.some(
    (session) => session.id === id && session.ephemeral,
  );
  return temporary ? null : id;
}

/**
 * The conversation a turn may be written into, or `null` when this tab has to
 * mint a new one.
 *
 *  A temporary conversation exists in this tab and nowhere else, so an id with
 *  no row and no transcript here is not ours: it is what a reload left in the
 *  active slot, or a link someone pasted. Writing into it puts today's words
 *  under that transcript — the server saves them there because the id is all it
 *  gets. A saved conversation is named as it always was, even before its row
 *  arrives (a shared link lands on the id the address names).
 */
export function chatIdForTurn(input: {
  activeChatId: string | null;
  incognito: boolean;
  knownIds: readonly string[];
}): string | null {
  const id = input.activeChatId?.trim() || null;
  if (!id) return null;
  if (!input.incognito) return id;
  return input.knownIds.includes(id) ? id : null;
}

/**
 * True when the server just described a temporary conversation this tab never
 * had: a `session_loaded` for one must be dropped instead of adopted.
 *
 *  The server keeps the file for a day, so the answer can arrive for the address
 *  a reload left behind or for a link someone pasted. Loading it is what put one
 *  reload's transcript in front of the next one's words.
 */
export function isLeftoverTemporaryChat(input: {
  ephemeral: boolean;
  id: string;
  knownIds: readonly string[];
}): boolean {
  return input.ephemeral && !input.knownIds.includes(input.id);
}

/** Whether «Incógnito» is offered here: a conversation with nothing in it yet
 *  and no turn running.
 *
 *  «New» is not the same as «has no id»: a brand-new chat gets one the moment a
 *  file is attached (`ensureActiveChatSessionId`), before a single message
 *  exists, and demanding `activeChatId === null` took the button away as soon
 *  as the person attached anything (Ember, 08-12: the audio). The same mint
 *  also leaves a «Nueva conversación» row in the sidebar, so a row nobody has
 *  written in does not count as a saved conversation either. An id no row backs
 *  is a new chat too, which is the state a reload leaves when the remembered id
 *  is gone. */
export function incognitoAvailable(state: {
  activeChatId: string | null;
  messageCount: number;
  isGenerating: boolean;
  sessions: readonly { id: string; ephemeral?: boolean; messageCount?: number }[];
}): boolean {
  if (state.isGenerating || state.messageCount > 0) return false;
  const id = state.activeChatId?.trim();
  if (!id) return true;
  const saved = state.sessions.find((session) => session.id === id);
  if (!saved) return true;
  return Boolean(saved.ephemeral) || (saved.messageCount ?? 0) === 0;
}
