// What a session has cost so far, as the server's spending ledger reports it
// (`GET /api/ledger/session/{id}`). Pure formatting here; the fetch lives in
// stores/sessionCost.svelte.ts.

import type { LastCacheLoss } from './spend';

export interface SessionCost {
  enabled: boolean;
  calls?: number;
  costUsd?: number;
  /** Calls nobody publishes a price for: the real total is higher. */
  unpricedCalls?: number;
  /** Calls included in a subscription plan: no per-token price, not a hole
   *  (encargo 269). Absent on an older server. */
  subscriptionCalls?: number;
  /** The `provider/model` pairs of the real holes, so the card can name them. */
  unpricedPairs?: string[];
  inputTokens?: number;
  outputTokens?: number;
  cachedTokens?: number;
  lastCacheLoss?: LastCacheLoss | null;
}

/** The figure shown in the header, or '' when there is nothing to show. */
export function formatSessionCost(cost: SessionCost | null): string {
  if (!cost?.enabled || !cost.calls) return '';
  const usd = cost.costUsd ?? 0;
  // Plan-covered calls carry no per-token price and are not holes: they are
  // left out of the count of calls that have a figure (encargo 269). Local
  // and `:free` calls are known zeros and stay in it.
  const priced = cost.calls - (cost.unpricedCalls ?? 0) - (cost.subscriptionCalls ?? 0);
  if (priced <= 0) return '';
  const amount = usd > 0 && usd < 0.01 ? '<$0.01' : `$${usd.toFixed(usd >= 10 ? 1 : 2)}`;
  return (cost.unpricedCalls ?? 0) > 0 ? `${amount}+` : amount;
}

/** A token count as the surfaces print it: `900`, `12k`, `1.2M`. Exported so
 *  `/status` and the cost card print the same figure the header does. */
export function formatTokenCount(n: number | undefined): string {
  const v = n ?? 0;
  if (v >= 1_000_000) return `${(v / 1_000_000).toFixed(1)}M`;
  if (v >= 1_000) return `${Math.round(v / 1_000)}k`;
  return String(v);
}

/** The tooltip: calls, tokens, cache share, and why a figure ends in «+». */
export function describeSessionCost(cost: SessionCost | null): string {
  if (!cost?.enabled || !cost.calls) return '';
  const parts = [
    `Gasto de esta conversación: ${cost.calls} llamada${cost.calls === 1 ? '' : 's'}`,
    `${formatTokenCount(cost.inputTokens)} de entrada (${formatTokenCount(cost.cachedTokens)} en caché) · ${formatTokenCount(cost.outputTokens)} de salida`,
  ];
  if ((cost.unpricedCalls ?? 0) > 0) {
    parts.push(`${cost.unpricedCalls} sin precio conocido: el total real es algo mayor`);
  }
  if ((cost.subscriptionCalls ?? 0) > 0) {
    parts.push(`${cost.subscriptionCalls} incluidas en la suscripción: sin precio por token`);
  }
  return parts.join('\n');
}

/**
 * `GET /api/ledger/session/{id}`: the session's row of the ledger, asked by
 * whoever needs the figures now (`/cost` in the chat, and the header through
 * `stores/sessionCost`). `null` when the server does not answer, which is not
 * the same as a session that spent nothing: the card says nothing was read.
 */
export async function fetchSessionCost(
  baseUrl: string,
  id: string,
  doFetch: (input: string, init: RequestInit) => Promise<Response>,
): Promise<SessionCost | null> {
  if (!id.trim()) return null;
  try {
    const res = await doFetch(`${baseUrl}/api/ledger/session/${encodeURIComponent(id)}`, {
      signal: AbortSignal.timeout(5000),
    });
    if (!res.ok) return null;
    return (await res.json()) as SessionCost;
  } catch {
    return null;
  }
}
