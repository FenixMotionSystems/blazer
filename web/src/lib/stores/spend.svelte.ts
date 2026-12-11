import { conn, effectiveServerUrl, isServerMode, serverFetch } from '$lib/stores/connection.svelte';
import { parseAccounts, type AccountRow, type LedgerEntry, type LedgerResponse, type SubagentParents } from '$lib/spend';

/**
 * The spending ledger as the `/cost` screen reads it: the entries of a period,
 * straight from `GET /api/ledger?since=`. `since` only bounds the start — the
 * server sends everything after it — so a period that ends today needs no
 * `until`.
 */
export const spend = $state({
  loading: false,
  /** False when the server runs without `BLAZER_LEDGER_DIR`: nothing is kept. */
  enabled: false,
  /** The server stopped at its entry cap: the totals are a floor. */
  truncated: false,
  entries: [] as LedgerEntry[],
  /** Sub-agent session -> the session that launched it (see LedgerResponse). */
  subagentParents: {} as SubagentParents,
  error: '',
  since: '',
});

// Only the newest ask may land: switching periods quickly used to leave the
// previous one's entries under the new heading.
let inFlight = 0;

export async function loadSpend(since: string): Promise<void> {
  if (!isServerMode(conn.config)) {
    spend.loading = false;
    spend.error = '';
    spend.entries = [];
    spend.subagentParents = {};
    spend.enabled = false;
    spend.since = since;
    return;
  }
  const ticket = ++inFlight;
  spend.loading = true;
  spend.error = '';
  try {
    const res = await serverFetch(
      `${effectiveServerUrl()}/api/ledger?since=${encodeURIComponent(since)}`,
      { signal: AbortSignal.timeout(8000) },
    );
    if (!res.ok) throw new Error(`HTTP ${res.status}`);
    const body = (await res.json()) as LedgerResponse;
    if (ticket !== inFlight) return;
    spend.enabled = body.enabled !== false;
    spend.truncated = Boolean(body.truncated);
    spend.entries = Array.isArray(body.entries) ? body.entries : [];
    spend.subagentParents =
      body.subagentParents && typeof body.subagentParents === 'object' ? body.subagentParents : {};
    spend.since = since;
  } catch (error) {
    if (ticket !== inFlight) return;
    spend.entries = [];
    spend.subagentParents = {};
    spend.error = error instanceof Error ? error.message : String(error);
  } finally {
    if (ticket === inFlight) spend.loading = false;
  }
}

/**
 * What is left in the accounts this server pays with, straight from
 * `GET /api/accounts`. Asked when the screen is opened and when the person
 * asks again — never on a timer: a balance is a request to somebody else's
 * service, made by the server with the keys that only it holds.
 */
export const accounts = $state({
  loading: false,
  rows: [] as AccountRow[],
  error: '',
});

let accountsInFlight = 0;

export async function loadAccounts(): Promise<void> {
  if (!isServerMode(conn.config)) {
    accounts.loading = false;
    accounts.error = '';
    accounts.rows = [];
    return;
  }
  const ticket = ++accountsInFlight;
  accounts.loading = true;
  accounts.error = '';
  try {
    const res = await serverFetch(`${effectiveServerUrl()}/api/accounts`, {
      signal: AbortSignal.timeout(30000),
    });
    if (!res.ok) throw new Error(`HTTP ${res.status}`);
    const rows = parseAccounts(await res.json());
    if (ticket !== accountsInFlight) return;
    accounts.rows = rows;
  } catch (error) {
    if (ticket !== accountsInFlight) return;
    accounts.rows = [];
    accounts.error = error instanceof Error ? error.message : String(error);
  } finally {
    if (ticket === accountsInFlight) accounts.loading = false;
  }
}
