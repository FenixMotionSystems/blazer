/**
 * The two cards a slash command draws in the chat: `/status` and `/cost`.
 *
 * Pure formatting plus one fetch, so the wording and the arithmetic are pinned
 * by tests instead of by a screenshot. The figures are the server's: `/status`
 * reads `GET /api/sessions/{id}/status` (measured with the same function every
 * other surface uses), and `/cost` reads the session's row of the spending
 * ledger. Neither reaches the model, and neither changes anything.
 */

import { formatSessionCost, formatTokenCount, type SessionCost } from '$lib/sessionCost';
import type { CommandCard, CommandCardRow } from '$lib/types';

export interface SessionPair {
  providerId: string | null;
  model: string | null;
}

/** What `GET /api/sessions/{id}/status` answers (crates/blazer-server/src/sessions.rs). */
export interface SessionStatus {
  /** The mode the session was created in, when its transcript says. */
  mode: string | null;
  /** Messages of the conversation, from the last compaction on. */
  messages: number;
  /** The context the session holds: the provider's own count when there is one. */
  usedTokens: number;
  /** true = the provider counted it, false = estimated over the transcript. */
  real: boolean;
  estimatedTokens: number;
  maxContextTokens: number;
  autoCompactAtTokens: number;
  lastInputTokens: number | null;
}

const T = {
  es: {
    provider: 'Proveedor',
    model: 'Modelo',
    context: 'Contexto',
    messages: 'Mensajes',
    mode: 'Modo',
    calls: 'Llamadas',
    spend: 'Gasto',
    tokens: 'Tokens',
    none: '—',
    real: 'La cifra es la que contó el proveedor en la última llamada.',
    estimated:
      'Estimado a partir de la conversación: el proveedor todavía no ha contado este turno.',
    unreadable: 'No se pudo leer el estado de esta sesión: el servidor no respondió.',
    costUnreadable: 'No se pudo leer el gasto de esta conversación.',
    noLedger: 'El servidor no lleva libro de gastos: no hay nada que sumar.',
    noCalls: 'No hay llamadas apuntadas en esta conversación todavía.',
    unpriced: (n: number) =>
      `${n} ${n === 1 ? 'llamada' : 'llamadas'} sin precio conocido: el total real es algo mayor.`,
    tokenSplit: (input: number, cached: number, output: number) =>
      `${formatTokenCount(input)} de entrada (${formatTokenCount(cached)} en caché) · ${formatTokenCount(output)} de salida`,
  },
  en: {
    provider: 'Provider',
    model: 'Model',
    context: 'Context',
    messages: 'Messages',
    mode: 'Mode',
    calls: 'Calls',
    spend: 'Spend',
    tokens: 'Tokens',
    none: '—',
    real: "The figure is the provider's own count from the last call.",
    estimated: 'Estimated from the conversation: the provider has not counted this turn yet.',
    unreadable: 'Could not read this session status: the server did not answer.',
    costUnreadable: "Could not read this conversation's spend.",
    noLedger: 'The server keeps no spending ledger: nothing to add up.',
    noCalls: 'No calls recorded in this conversation yet.',
    unpriced: (n: number) =>
      `${n} call${n === 1 ? '' : 's'} without a known price: the real total is higher.`,
    tokenSplit: (input: number, cached: number, output: number) =>
      `${formatTokenCount(input)} in (${formatTokenCount(cached)} cached) · ${formatTokenCount(output)} out`,
  },
} as const;

function tokensRow(used: number, max: number): string {
  const pct = max > 0 ? Math.round((used / max) * 100) : 0;
  return `${formatTokenCount(used)} / ${formatTokenCount(max)} (${pct} %)`;
}

/** `/status`: the pair this chat's next turn goes with, what it holds, its mode. */
export function statusCard(
  status: SessionStatus | null,
  pair: SessionPair,
  locale: 'es' | 'en' = 'es',
): CommandCard {
  const t = T[locale] ?? T.es;
  const rows: CommandCardRow[] = [
    { label: t.provider, value: pair.providerId || t.none },
    { label: t.model, value: pair.model || t.none },
  ];
  if (!status) {
    return { kind: 'status', rows, note: t.unreadable };
  }
  rows.push(
    { label: t.context, value: tokensRow(status.usedTokens, status.maxContextTokens) },
    { label: t.messages, value: String(status.messages) },
    { label: t.mode, value: status.mode || t.none },
  );
  return { kind: 'status', rows, note: status.real ? t.real : t.estimated };
}

/** `/cost`: this conversation's row of the ledger, and why a total may be low. */
export function costCard(cost: SessionCost | null, locale: 'es' | 'en' = 'es'): CommandCard {
  const t = T[locale] ?? T.es;
  if (!cost) return { kind: 'cost', rows: [], note: t.costUnreadable };
  if (!cost.enabled) return { kind: 'cost', rows: [], note: t.noLedger };
  if (!cost.calls) return { kind: 'cost', rows: [], note: t.noCalls };
  const rows: CommandCardRow[] = [
    { label: t.calls, value: String(cost.calls) },
    { label: t.spend, value: formatSessionCost(cost) || t.none },
    {
      label: t.tokens,
      value: t.tokenSplit(cost.inputTokens ?? 0, cost.cachedTokens ?? 0, cost.outputTokens ?? 0),
    },
  ];
  const unpriced = cost.unpricedCalls ?? 0;
  return { kind: 'cost', rows, note: unpriced > 0 ? t.unpriced(unpriced) : undefined };
}

/**
 * `GET /api/sessions/{id}/status?provider_id=…&model=…`: the session's figures,
 * measured for the pair the next turn will be sent with. `null` when the server
 * does not answer, which the card says instead of drawing zeroes.
 */
export async function fetchSessionStatus(
  baseUrl: string,
  id: string,
  pair: SessionPair,
  doFetch: (input: string, init: RequestInit) => Promise<Response>,
): Promise<SessionStatus | null> {
  if (!id.trim()) return null;
  const query = new URLSearchParams();
  if (pair.providerId) query.set('provider_id', pair.providerId);
  if (pair.model) query.set('model', pair.model);
  const qs = query.toString();
  const url = `${baseUrl}/api/sessions/${encodeURIComponent(id)}/status${qs ? `?${qs}` : ''}`;
  try {
    const res = await doFetch(url, { signal: AbortSignal.timeout(5000) });
    if (!res.ok) return null;
    return (await res.json()) as SessionStatus;
  } catch {
    return null;
  }
}
