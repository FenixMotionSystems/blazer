import type { ApiKeyInfo } from '$lib/stores/auth.svelte';

/** What can still be added to a key: each owner as a whole, then the
 *  repositories, without what is already in (by name or through its owner). */
export function keyRepoOptions(
  repos: string[],
  picked: string[],
  allOf: string,
): { value: string; label: string }[] {
  const ownerOf = (repo: string) => repo.split('/')[0];
  const free = repos.filter((repo) => !picked.includes(`${ownerOf(repo)}/*`));
  const owners = [...new Set(free.map(ownerOf))].sort((a, b) => a.localeCompare(b));
  return [
    ...owners.map((owner) => ({ value: `${owner}/*`, label: allOf.replace('{owner}', owner) })),
    ...free.filter((repo) => !picked.includes(repo)).map((repo) => ({ value: repo, label: repo })),
  ];
}

/** When a key was last used or, with no use known, since when that is known:
 *  the server only writes uses down since some day, and the key may be newer.
 *  `null` with a server that does not keep them. */
export function lastUseOf(
  key: Pick<ApiKeyInfo, 'createdAt' | 'lastUsedAt'>,
  usesSince: string | undefined,
): { used: boolean; at: string } | null {
  if (key.lastUsedAt) return { used: true, at: key.lastUsedAt };
  if (!usesSince) return null;
  const newer = Date.parse(key.createdAt) > Date.parse(usesSince);
  return { used: false, at: newer ? key.createdAt : usesSince };
}
