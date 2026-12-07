import { uniqueBy } from '$lib/unique';

/** The provider catalogue the "Añadir provider" form browses.
 *
 *  `/api/provider-catalog` answers with templates, but the list behind it is a
 *  merged one: on the server, models.dev and the user's own providers files are
 *  folded into a single catalog (`load_direct_provider_catalog`), because
 *  resolving a configured provider by id needs every entry. That merge is the
 *  right answer to "what can this machine dial" and the wrong answer to "what
 *  templates can I add": the id someone typed (`mistral-1`) came back as a
 *  second template next to the real `Mistral`, offering to add a provider that
 *  already existed. The endpoint serves templates only now; this module keeps
 *  the form honest even when it is handed a merged list (an older server, a
 *  provider configured outside the providers file).
 *
 *  Two rules, no guessing:
 *
 *  - a template whose id is already configured is never a row — it already has
 *    its row in "Mis providers", and a second entry is how the duplicate
 *    appeared;
 *  - the search still names what it found among the configured providers, so
 *    the form explains the absence instead of saying "no matches".
 */

import { filterProviders, type ProviderSearchEntry } from './providerSearch';

export interface CatalogView<T extends ProviderSearchEntry> {
  /** Templates to offer. Never an id the user already configured. */
  rows: T[];
  /** Configured providers the search matched; they live in "Mis providers". */
  alreadyAdded: ProviderSearchEntry[];
  /** Why nothing matched, when the filter itself is the problem. */
  error: string | null;
}

/** Ids are the same provider whatever the case or the stray spaces around it. */
function catalogKey(id: string): string {
  return id.trim().toLowerCase();
}

export function browseCatalog<T extends ProviderSearchEntry>(
  templates: readonly T[],
  configured: readonly ProviderSearchEntry[],
  filter: string,
): CatalogView<T> {
  const configuredIds = new Set(configured.map((entry) => catalogKey(entry.id)));
  // One row per provider: the section draws each template with its id as the
  // key, and the catalogue's ids are normalised by case, so two templates that
  // differ only in case (or spacing) are the same provider. The first wins.
  const addable = uniqueBy(
    templates.filter((entry) => !configuredIds.has(catalogKey(entry.id))),
    (entry) => catalogKey(entry.id),
  );

  const result = filterProviders(addable, filter);
  if (result.error) {
    // A broken filter is a filter problem, not "you already have everything":
    // the hint would be a guess about what the user meant.
    return { rows: [], alreadyAdded: [], error: result.error };
  }

  return {
    rows: result.matches,
    alreadyAdded: filterProviders(configured, filter).matches,
    error: null,
  };
}
