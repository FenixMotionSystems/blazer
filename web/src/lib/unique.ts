// One row per thing, whatever the server sends.
//
// Svelte's keyed `{#each}` treats two equal keys as a fatal error: the whole
// page goes to the «500 Internal Error» screen. The server de-duplicates most
// of its lists, but not all of them, and a surface must not depend on that —
// `providers.json` is hand-editable, `agentSlots` is stored verbatim, a skill's
// name comes from its frontmatter, and an MCP server can be called `mail` like
// the built-in connector. So the list is de-duplicated where it is built,
// keeping the order the server sent: the first one wins.

/** Keeps the first item for each key, in the order they arrived. */
export function uniqueBy<T>(items: readonly T[], key: (item: T) => string): T[] {
  const seen = new Set<string>();
  const out: T[] = [];
  for (const item of items) {
    const id = key(item);
    if (seen.has(id)) continue;
    seen.add(id);
    out.push(item);
  }
  return out;
}

/** Keeps the first of each string, in order; blank strings never survive. */
export function uniqueStrings(values: readonly string[] | null | undefined): string[] {
  if (!values?.length) return [];
  const seen = new Set<string>();
  const out: string[] = [];
  for (const raw of values) {
    const value = typeof raw === 'string' ? raw.trim() : '';
    if (!value || seen.has(value)) continue;
    seen.add(value);
    out.push(value);
  }
  return out;
}
