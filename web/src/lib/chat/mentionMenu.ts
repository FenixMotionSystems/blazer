/**
 * The `@` menu of the web composer: what is being typed after an `@`, and what
 * happens to the sentence when something is picked.
 *
 * Pure, like `slashMenu.ts`, so the rules can be tested without a browser. The
 * rules themselves come from the design of 03-12 and from what goes wrong in
 * every editor that gets this wrong:
 *
 *  - the menu opens on an `@` at the **start of a word**, so `user@example.com`
 *    does not open it in the middle of an address;
 *  - it follows the cursor: in `@informe y luego @foto` the filter is the one
 *    the cursor is in, not the last `@` in the line;
 *  - picking removes exactly `@…` and nothing else, so a sentence keeps its
 *    words and spaces;
 *  - a message carries at most ten picked files, which is the same limit the
 *    core applies to citations.
 */
import type { LibraryItem } from '$lib/artifactLibrary';

/** How many things the library can add to one message. */
export const MAX_LIBRARY_ATTACHMENTS = 10;

export interface MentionQuery {
  /** Index of the `@` that opened the menu. */
  start: number;
  /** Where the mention ends: the cursor. */
  end: number;
  /** What has been typed after the `@`, possibly empty. */
  query: string;
}

const isSpace = (ch: string | undefined) => ch === undefined || /\s/.test(ch);

/**
 * The mention the cursor is inside, or null when the menu should stay shut.
 *
 * The token being typed starts at the `@` and runs to the cursor; if there is
 * any whitespace between them, the person has moved on to another word.
 */
export function mentionQuery(input: string, cursor: number): MentionQuery | null {
  const at = Math.max(0, Math.min(cursor, input.length));
  const before = input.slice(0, at);
  const open = before.lastIndexOf('@');
  if (open < 0) return null;
  // Word start: nothing, or a space, before the `@`. This is what keeps an
  // email address from opening the menu.
  if (!isSpace(before[open - 1])) return null;
  const query = before.slice(open + 1);
  if (/\s/.test(query)) return null;
  return { start: open, end: at, query };
}

/** The sentence with the `@…` the menu opened on taken out, cursor included. */
export function applyMentionPick(input: string, mention: MentionQuery): string {
  const head = input.slice(0, mention.start);
  const tail = input.slice(mention.end).replace(/^\s+/, '');
  // Nothing after the mention: the space that separated it goes too, so the
  // sentence does not end in a stray blank.
  if (tail === '') return head.trimEnd();
  return head === '' || head.endsWith(' ') ? head + tail : `${head} ${tail}`;
}

/** Whether the library may add another file to this message. */
export function canAddMore(taken: number): boolean {
  return taken < MAX_LIBRARY_ATTACHMENTS;
}

/**
 * The `Attachment` the composer shows for a picked library item, minus the id:
 * the server mints one when the item is adopted, and until then the chip is
 * the same one an upload shows.
 */
export function attachmentFromItem(item: LibraryItem): {
  type: 'img' | 'pdf' | 'aud' | 'doc' | 'xls' | 'ppt' | 'code' | 'md';
  name: string;
  size: string;
  mimeType: string;
  kind: string;
} {
  const kind = (item.kind || '').toLowerCase();
  const type =
    kind === 'image'
      ? 'img'
      : kind === 'audio'
        ? 'aud'
        : kind === 'pdf'
          ? 'pdf'
          : kind === 'docx'
            ? 'doc'
            : kind === 'spreadsheet'
              ? 'xls'
              : kind === 'presentation'
                ? 'ppt'
                : kind === 'markdown'
                  ? 'md'
                  : 'code';
  return {
    type,
    name: item.name,
    size: `${item.sizeBytes} B`,
    mimeType: item.mimeType,
    kind: item.kind,
  };
}
