import { serverFetch, effectiveServerUrl, conn, isServerMode } from '$lib/stores/connection.svelte';
import type { SessionCost } from '$lib/sessionCost';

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
    const res = await serverFetch(
      `${effectiveServerUrl()}/api/ledger/session/${encodeURIComponent(id)}`,
      { signal: AbortSignal.timeout(5000) },
    );
    if (!res.ok) throw new Error(`HTTP ${res.status}`);
    const cost = (await res.json()) as SessionCost;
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
