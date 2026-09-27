/** Provider filter for the settings screen.
 *
 *  Same rules as the TUI picker (`refilter_provider_picker`,
 *  crates/blazer-client/src/tui/app_provider_picker.rs), because both surfaces
 *  filter the same catalogue and a word that finds a provider in one has to
 *  find it in the other:
 *
 *  - every whitespace-separated word is a filter, and ALL of them must match;
 *  - each word is a case-insensitive regular expression, so `^oll|host` works;
 *  - a word that is plain text is ALSO matched with the accents folded off, so
 *    `suscripcion` finds `Suscripción` and `francais` finds `Français`;
 *  - a word that is not a valid regex is reported, not thrown: the caller shows
 *    the error and lists nothing, which is what the TUI does.
 *
 *  Folding is Unicode normalisation (decompose, drop the combining marks)
 *  rather than a hand-written table of accented letters: a table is a list of
 *  the mistakes someone has already made, and `ç` was the last one standing.
 */

export interface ProviderSearchEntry {
  id: string;
  label: string;
  baseUrl?: string;
  /** Model names, in display order. A provider is findable by any of them. */
  models?: string[];
}

export interface ProviderSearchResult<T> {
  matches: T[];
  /** Why nothing matched, when the filter itself is the problem. */
  error: string | null;
}

/** What a plain word may contain before it stops being one. */
const REGEX_META = new Set([
  '\\', '.', '^', '$', '*', '+', '?', '(', ')', '[', ']', '{', '}', '|',
]);

function fragmentIsPlain(fragment: string): boolean {
  return ![...fragment].some((ch) => REGEX_META.has(ch));
}

/** Lowercase, no accents, letters and digits of any script only. */
export function foldProviderSearchText(value: string): string {
  return value
    .normalize('NFD')
    .replace(/[\u0300-\u036f]/g, '')
    .toLowerCase()
    .replace(/[^\p{L}\p{N}]+/gu, '');
}

/** Everything a provider can be searched by, in one string. */
export function providerSearchText(entry: ProviderSearchEntry): string {
  return [entry.label, entry.id, entry.baseUrl ?? '', ...(entry.models ?? [])].join(' ');
}

export function filterProviders<T extends ProviderSearchEntry>(
  entries: readonly T[],
  filter: string,
): ProviderSearchResult<T> {
  const words = filter.trim().split(/\s+/).filter(Boolean);
  if (words.length === 0) {
    return { matches: [...entries], error: null };
  }

  const compiled: { pattern: RegExp; folded: RegExp | null }[] = [];
  for (const word of words) {
    let pattern: RegExp;
    try {
      pattern = new RegExp(word, 'i');
    } catch (error) {
      return { matches: [], error: (error as Error).message };
    }
    let folded: RegExp | null = null;
    if (fragmentIsPlain(word)) {
      const normalized = foldProviderSearchText(word);
      if (normalized) {
        try {
          folded = new RegExp(normalized, 'i');
        } catch {
          // The folded form is punctuation-free by construction, so this cannot
          // happen; a word that folds to nothing is simply not folded.
          folded = null;
        }
      }
    }
    compiled.push({ pattern, folded });
  }

  const matches = entries.filter((entry) => {
    const haystack = providerSearchText(entry);
    const foldedHaystack = foldProviderSearchText(haystack);
    return compiled.every(
      ({ pattern, folded }) =>
        pattern.test(haystack) || (folded !== null && folded.test(foldedHaystack)),
    );
  });
  return { matches, error: null };
}
