/**
 * The filter behind a dropdown that holds a long list — `searchable` on
 * `Dropdown.svelte`.
 *
 * The rules are the settings screen's, not a second set of them:
 * `filterProviders` already narrows «Mis providers» and the catalogue by every
 * whitespace-separated word, folds the accents off a plain word, and reports a
 * broken regex instead of throwing. An agent's model field is the same problem
 * (a list of hundreds, searched by model or by provider label), so it uses the
 * same rules: a word that finds a model in Settings finds it here too.
 */
import { filterProviders } from './providerSearch';

export interface DropdownFilterOption {
  value: string;
  label: string;
}

export interface DropdownFilterResult<T> {
  matches: T[];
  /** Why nothing matched, when the filter itself is the problem. */
  error: string | null;
}

export function filterDropdownOptions<T extends DropdownFilterOption>(
  options: readonly T[],
  filter: string,
): DropdownFilterResult<T> {
  const result = filterProviders(
    options.map((option) => ({ ...option, id: option.value })),
    filter,
  );
  return { matches: result.matches as unknown as T[], error: result.error };
}
