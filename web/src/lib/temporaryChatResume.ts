// A temporary chat is not in the server's session list, so after a reload the
// page had no way back to it. The server keeps it for a day after its last
// activity (it used to delete it, mid-work, as soon as the socket closed:
// 2026-10-31), so the page remembers the open one and asks for it again.
// Only the id is stored, never the conversation.

const TEMPORARY_CHAT_STORAGE_KEY = 'blazer_active_temporary_chat_v1';

type IdStorage = Pick<Storage, 'getItem' | 'setItem' | 'removeItem'>;

/** Remember the temporary chat on screen, or forget it with `null`. */
export function rememberTemporaryChat(storage: IdStorage, id: string | null): void {
  if (id) {
    storage.setItem(TEMPORARY_CHAT_STORAGE_KEY, id);
  } else {
    storage.removeItem(TEMPORARY_CHAT_STORAGE_KEY);
  }
}

/** The temporary chat to load after a reload, unless the list already has it. */
export function temporaryChatToReopen(storage: IdStorage, listedIds: string[]): string | null {
  const id = storage.getItem(TEMPORARY_CHAT_STORAGE_KEY);
  if (!id || listedIds.includes(id)) return null;
  return id;
}

/**
 * What the page remembers about the conversation on screen, from BOTH places
 * that can call it temporary: the incognito flag (what the composer draws) and
 * the session's own `ephemeral` mark (what the sidebar and the server know).
 *
 * Reading only the flag is how a temporary conversation came back after a
 * reload as an ORDINARY chat: its id was written to the active-chat slot, and
 * the next load opened it with the flag off and no session row behind it — the
 * header fell back to «Nueva conversación», the Incognito button was gone
 * (`activeChatId` was not null) and the next turn was written into the
 * temporary conversation's id (Ember, 08-12 21:10). Two fields say the same
 * thing, so the answer is the OR of them, and only one of the two slots is
 * ever written.
 */
export function activeChatMemory(input: {
  activeChatId: string | null;
  incognito: boolean;
  ephemeralSessionIds: readonly string[];
}): { activeChatId: string | null; temporaryChatId: string | null } {
  const id = input.activeChatId?.trim() || null;
  const temporary =
    id !== null && (input.incognito || input.ephemeralSessionIds.includes(id));
  return temporary
    ? { activeChatId: null, temporaryChatId: id }
    : { activeChatId: id, temporaryChatId: null };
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

/**
 * True when `message` is the server saying the remembered temporary chat is
 * gone (swept after a day): it is forgotten and the error is not worth showing.
 */
export function forgetIfMissingTemporaryChat(storage: IdStorage, message: string): boolean {
  const id = storage.getItem(TEMPORARY_CHAT_STORAGE_KEY);
  if (!id || message !== `Session '${id}' not found`) return false;
  storage.removeItem(TEMPORARY_CHAT_STORAGE_KEY);
  return true;
}
