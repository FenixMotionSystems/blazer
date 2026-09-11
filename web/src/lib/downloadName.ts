/** Filename slug for a downloaded canvas/report.
 *
 *  Diacritics are folded to their base letter BEFORE the ASCII filter runs.
 *  Skipping that step is what produced `origen-historia-y-evoluci-n-...`: "ó"
 *  is not in `[a-z0-9._-]`, so it fell through to the catch-all dash and the
 *  word lost its vowel. NFD decomposes "ó" into "o" + a combining accent, so
 *  dropping the combining range leaves the plain letter a reader expects.
 *
 *  "ñ" folds to "n" for the same reason — deliberate: a filename is an ASCII
 *  handle, not the title. The title itself is untouched.
 */
export function downloadBaseName(title: string | null | undefined, fallback = 'canvas'): string {
  return (
    (title || fallback)
      .normalize('NFD')
      .replace(/[\u0300-\u036f]/g, '')
      .toLowerCase()
      .replace(/[^a-z0-9._-]+/g, '-')
      // A dash is itself allowed, so "a -- b" keeps its own dashes and gains
      // one per space: "a---b". Collapse runs before trimming the ends.
      .replace(/-{2,}/g, '-')
      .replace(/^-+|-+$/g, '') || fallback
  );
}
