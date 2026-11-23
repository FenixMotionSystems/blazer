import type { ServerCapabilities } from '$lib/types';

/** The flags are a small payload: five seconds or the old ones stay. */
export const CAPABILITIES_TIMEOUT_MS = 5_000;

export interface CapabilitiesRefresh {
  /** `GET /api/capabilities`; must honour the signal. */
  fetchCaps(signal: AbortSignal): Promise<unknown>;
  /** Only called with a body that really is a capabilities payload. */
  apply(caps: ServerCapabilities): void;
  timeoutMs?: number;
}

/**
 * Refresh the capability flags without letting the refresh break anything.
 *
 * They go stale when a provider is saved or removed, so they have to be asked
 * for again — but this call must touch the flags and nothing else. A refresh
 * that fails right after a good save may not put the connection in error or
 * blank the provider list that was just filled in, so the caller applies the
 * result itself and every failure here is only a `false`.
 */
export async function refreshCapabilitiesQuietly(refresh: CapabilitiesRefresh): Promise<boolean> {
  try {
    const body = await refresh.fetchCaps(
      AbortSignal.timeout(refresh.timeoutMs ?? CAPABILITIES_TIMEOUT_MS),
    );
    const caps = readCapabilities(body);
    if (!caps) return false;
    refresh.apply(caps);
    return true;
  } catch {
    return false;
  }
}

/**
 * `/api/capabilities` answers a `ServerCapabilities`. Anything else — an error
 * envelope, a half-written body — is refused here rather than assigned, because
 * a shapeless `conn.caps` is how a settings screen loses its model.
 */
export function readCapabilities(body: unknown): ServerCapabilities | null {
  if (!body || typeof body !== 'object') return null;
  const value = body as Partial<ServerCapabilities>;
  if (typeof value.chat !== 'boolean' || typeof value.agentModel !== 'string') return null;
  return value as ServerCapabilities;
}
