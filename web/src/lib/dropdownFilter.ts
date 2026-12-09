/**
 * The filter behind a dropdown that holds a long list — the Coder's repository
 * field, a model catalogue, a provider's models.
 *
 * It is plain text, not a pattern: the box sits in a form and a repo name may
 * hold `(` or `.`, so a half-typed regex would empty the list and report an
 * error nobody asked for. What it does promise:
 *
 *  - accents and case do not matter (`fenix` finds `Fénix`, `SUSCRIPCION` finds
 *    `Suscripción`);
 *  - a word may sit anywhere in the row, not at its start;
 *  - `owner/repo` is also found by the repo alone, which is how people remember
 *    it — the test says so out loud even though `includes` already allows it;
 *  - every whitespace-separated word has to match, in any order.
 */
export interface DropdownFilterOption {
  value: string;
  label: string;
}

/** A list this short is read faster than filtered. More than this gets a box. */
export const DROPDOWN_FILTER_THRESHOLD = 8;

export function dropdownNeedsFilter(optionCount: number): boolean {
  return optionCount > DROPDOWN_FILTER_THRESHOLD;
}

/**
 * Lowercase and no accents. Punctuation STAYS: `orbit-api` is a repo name and
 * has to be typeable, and dropping the `/` would make `acme` match inside
 * `acme/nexus` in a way nobody typed.
 */
export function foldDropdownText(value: string): string {
  return value
    .normalize('NFD')
    .replace(/[\u0300-\u036f]/g, '')
    .toLowerCase();
}

export function filterDropdownOptions<T extends DropdownFilterOption>(
  options: readonly T[],
  filter: string,
): T[] {
  const words = filter
    .trim()
    .split(/\s+/)
    .filter(Boolean)
    .map(foldDropdownText);
  if (words.length === 0) return [...options];

  return options.filter((option) => {
    // The label is what the row says; the value is what the caller stores, and
    // a caller may shorten one and not the other.
    const haystack = foldDropdownText(`${option.label}\n${option.value}`);
    return words.every((word) => haystack.includes(word));
  });
}
