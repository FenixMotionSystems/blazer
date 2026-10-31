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
 * True when `message` is the server saying the remembered temporary chat is
 * gone (swept after a day): it is forgotten and the error is not worth showing.
 */
export function forgetIfMissingTemporaryChat(storage: IdStorage, message: string): boolean {
  const id = storage.getItem(TEMPORARY_CHAT_STORAGE_KEY);
  if (!id || message !== `Session '${id}' not found`) return false;
  storage.removeItem(TEMPORARY_CHAT_STORAGE_KEY);
  return true;
}
