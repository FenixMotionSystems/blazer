/** A conversation's title, typed in when it arrives (Javiju, 30-11: like
 *  ChatGPT's). The model writes the title in one go, so the typing is only on
 *  screen: a pace of its own, never longer than `TYPEWRITER_TOTAL_MS`. */

/** The longest a title takes to type, whatever its length. */
export const TYPEWRITER_TOTAL_MS = 700;
/** The slowest pace, so a short title does not crawl. */
const SLOWEST_MS_PER_LETTER = 60;

/** Type only a NEW title for something already on screen: not the first
 *  paint, not the same text again, not an empty one. */
export function shouldTypeOn(previous: string | undefined, next: string): boolean {
  return previous !== undefined && previous !== next && next.length > 0;
}

/** What is on screen `elapsedMs` after the title arrived. Counts letters as
 *  the person sees them (an emoji is one), so none is ever cut in half. */
export function typedPrefix(text: string, elapsedMs: number): string {
  const letters = Array.from(text);
  if (letters.length === 0) return '';
  const msPerLetter = Math.min(SLOWEST_MS_PER_LETTER, TYPEWRITER_TOTAL_MS / letters.length);
  const shown = Math.min(letters.length, Math.floor(elapsedMs / msPerLetter));
  return letters.slice(0, Math.max(0, shown)).join('');
}
