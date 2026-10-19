// What a session has cost so far, as the server's spending ledger reports it
// (`GET /api/ledger/session/{id}`). Pure formatting here; the fetch lives in
// stores/sessionCost.svelte.ts.

export interface SessionCost {
  enabled: boolean;
  calls?: number;
  costUsd?: number;
  /** Calls nobody publishes a price for: the real total is higher. */
  unpricedCalls?: number;
  inputTokens?: number;
  outputTokens?: number;
  cachedTokens?: number;
}

/** The figure shown in the header, or '' when there is nothing to show. */
export function formatSessionCost(cost: SessionCost | null): string {
  if (!cost?.enabled || !cost.calls) return '';
  const usd = cost.costUsd ?? 0;
  const priced = cost.calls - (cost.unpricedCalls ?? 0);
  if (priced === 0) return '';
  const amount = usd > 0 && usd < 0.01 ? '<$0.01' : `$${usd.toFixed(usd >= 10 ? 1 : 2)}`;
  return (cost.unpricedCalls ?? 0) > 0 ? `${amount}+` : amount;
}

function tokens(n: number | undefined): string {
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
    `${tokens(cost.inputTokens)} de entrada (${tokens(cost.cachedTokens)} en caché) · ${tokens(cost.outputTokens)} de salida`,
  ];
  if ((cost.unpricedCalls ?? 0) > 0) {
    parts.push(`${cost.unpricedCalls} sin precio conocido: el total real es algo mayor`);
  }
  return parts.join('\n');
}
