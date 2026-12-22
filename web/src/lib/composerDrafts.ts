import type { Attachment } from '$lib/types';
import type { QuoteBlock } from '$lib/chat/quotes';

/** Key for the composer of a chat that has no session id yet. A session gets its
 *  id on first send or first upload, so until then there is nothing to key by. */
export const NEW_CHAT_DRAFT_KEY = '__new__';

/** Drafts are kept in memory only, so the cap just bounds how many half-written
 *  messages a long sitting can accumulate. Least recently saved goes first. */
export const MAX_COMPOSER_DRAFTS = 50;

export interface ComposerDraft {
  text: string;
  pending: Attachment[];
  /** Selections waiting above the text (encargo 268). They travel with the
   *  draft exactly like the text does. */
  quotes: QuoteBlock[];
}

/** Every composer draft, not yet sent, keyed by session. Lives for the whole page,
 *  so a draft survives ChatPane being remounted. Not persisted: a reload drops it,
 *  as it always has. */
export const composerDrafts = new Map<string, ComposerDraft>();

export function draftKeyFor(activeChatId: string | null | undefined): string {
  return activeChatId?.trim() || NEW_CHAT_DRAFT_KEY;
}

/** Takes the draft out of the map. The live composer owns it while the session is
 *  open, and it goes back in through storeDraft when the user leaves. */
export function takeDraft(drafts: Map<string, ComposerDraft>, key: string): ComposerDraft {
  const draft = drafts.get(key);
  drafts.delete(key);
  return draft ?? { text: '', pending: [], quotes: [] };
}

/** Saves a draft under its session. An empty draft — no text, no files, no
 *  quotes — is dropped instead, which is how a sent message clears its draft.
 *  Uploads still in flight are not kept: their
 *  request outlives the switch, and the finished file is added back to the draft
 *  through the same key. */
export function storeDraft(
  drafts: Map<string, ComposerDraft>,
  key: string,
  draft: ComposerDraft,
): void {
  drafts.delete(key);
  const pending = draft.pending.filter((att) => !att.uploading);
  if (!draft.text.trim() && pending.length === 0 && draft.quotes.length === 0) return;
  drafts.set(key, { text: draft.text, pending, quotes: draft.quotes });
  while (drafts.size > MAX_COMPOSER_DRAFTS) {
    const oldest = drafts.keys().next().value;
    if (oldest === undefined) break;
    drafts.delete(oldest);
  }
}
