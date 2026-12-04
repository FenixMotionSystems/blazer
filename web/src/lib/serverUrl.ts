// Resolving which backend URL the web app talks to.
//
// The web is normally served BY the blazer server, so the correct default is
// same-origin: talk to whatever host:port served this page. A hardcoded
// `http://localhost:8080` default only ever made sense in local dev (where
// vite's `/api` + `/ws` proxy forwards same-origin calls to :8080 anyway) —
// baked into a server-served bundle it broke every non-localhost access
// (Tailscale, LAN IP, a host name), silently pointing the browser at its OWN
// localhost instead of the server it loaded from. Reported live 2026-07-12.

/** The old hardcoded default that predates same-origin resolution. Persisted
 *  configs still carry it; treat it as "unset" so same-origin wins. */
export const LEGACY_LOCALHOST_DEFAULT = 'http://localhost:8080';

/** Normalize a persisted `serverUrl`, mapping the legacy localhost default
 *  (and blank) to an empty string so the caller falls back to same-origin. */
export function migrateLegacyServerUrl(serverUrl: string | undefined | null): string {
  const trimmed = serverUrl?.trim() ?? '';
  return trimmed === LEGACY_LOCALHOST_DEFAULT ? '' : trimmed;
}

/** The effective backend base URL: an explicit, non-legacy override wins;
 *  otherwise the page origin (the server that served the web). */
export function pickServerUrl(
  override: string | undefined | null,
  origin: string | undefined | null,
): string {
  const resolved = migrateLegacyServerUrl(override);
  if (resolved) return resolved.replace(/\/+$/, '');
  return origin?.trim() ?? '';
}
