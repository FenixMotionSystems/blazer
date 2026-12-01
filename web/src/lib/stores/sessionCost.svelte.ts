import { serverFetch, effectiveServerUrl, conn, isServerMode } from '$lib/stores/connection.svelte';
import { fetchSessionCost, type SessionCost } from '$lib/sessionCost';

/** The active session's cost, refreshed on load and after every reply. */
export const sessionCost = $state({ id: '', cost: null as SessionCost | null });

export async function refreshSessionCost(sessionId: string | null | undefined): Promise<void> {
  const id = sessionId?.trim() ?? '';
  if (!id || !isServerMode(conn.config)) {
    sessionCost.id = id;
    sessionCost.cost = null;
    return;
  }
  try {
    const cost = await fetchSessionCost(
      effectiveServerUrl(),
      id,
      serverFetch as unknown as (input: string, init: RequestInit) => Promise<Response>,
    );
    if (!cost) throw new Error('no figures');
    sessionCost.id = id;
    sessionCost.cost = cost;
  } catch {
    // The figure is a nicety: keep the last one rather than flash it away.
    if (sessionCost.id !== id) {
      sessionCost.id = id;
      sessionCost.cost = null;
    }
  }
}
