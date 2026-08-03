/**
 * Detect that this tab is running a stale build and reload it.
 *
 * The SPA ships hashed assets (`_app/immutable/...`). After a redeploy the old
 * files are gone, so a tab opened on the previous build 404s the moment it
 * lazy-imports a chunk ("Failed to fetch dynamically imported module") and the
 * app dies mid-navigation. Patching the 404 is pointless — the whole build is
 * outdated — so the fix is to notice and reload once, letting the server hand
 * over the current index.html.
 *
 * Two triggers, one guarded reload:
 *  - SvelteKit's `updated` state (version poll against `_app/version.json`),
 *    which catches a stale tab before it ever touches a dead chunk.
 *  - The dynamic-import failure itself, for tabs that were already stale when
 *    they hit a lazy route.
 *
 * The guard bounds reloads: if the freshly deployed build is itself broken,
 * an unguarded reload-on-error would spin forever. One reload per cooldown
 * window (tracked in sessionStorage, so it resets with the tab) is enough to
 * pick up a good deploy and stops the loop on a bad one.
 */

export const STALE_RELOAD_KEY = 'blazer:stale-reload-at';
export const STALE_RELOAD_COOLDOWN_MS = 15_000;

const STALE_CHUNK_PATTERNS = [
  /failed to fetch dynamically imported module/i, // Chrome / Edge
  /error loading dynamically imported module/i, // Firefox
  /importing a module script failed/i, // Safari
];

/** True when the message is a dead-chunk dynamic import, not a real bug. */
export function isStaleChunkError(message: string): boolean {
  if (!message) return false;
  return STALE_CHUNK_PATTERNS.some((pattern) => pattern.test(message));
}

type StorageLike = Pick<Storage, 'getItem' | 'setItem'>;

/**
 * One reload per cooldown window. A missing or corrupt record counts as "no
 * attempt yet" — never let a poisoned value block the recovery reload.
 */
export function shouldReloadForStaleClient(
  storage: StorageLike,
  now: number,
  cooldownMs: number = STALE_RELOAD_COOLDOWN_MS,
): boolean {
  const last = Number(storage.getItem(STALE_RELOAD_KEY));
  if (!Number.isFinite(last)) return true;
  return now - last >= cooldownMs;
}

export function markStaleReload(storage: StorageLike, now: number): void {
  storage.setItem(STALE_RELOAD_KEY, String(now));
}

/** Reload once, guarded. Callers pass the real `location.reload`. */
export function reloadForStaleClient(storage: StorageLike, now: number, reload: () => void): void {
  if (!shouldReloadForStaleClient(storage, now)) return;
  markStaleReload(storage, now);
  reload();
}
