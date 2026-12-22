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
import type { LastCacheLoss } from '$lib/spend';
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
  /**
   * How this server contains the commands of the conversation, when it says
   * (`SandboxStatus` on the server). Absent from a server older than this.
   *
   * `state` is one of `jailed`, `off`, `unusable` or `no-platform`, and the last
   * one is its own answer on purpose: a platform that never had a jail is not a
   * machine missing a package (lot 197, decision 12).
   */
  sandbox?: { state: string; platform: string };
}

const T = {
  es: {
    provider: 'Proveedor',
    model: 'Modelo',
    context: 'Contexto',
    messages: 'Mensajes',
    mode: 'Modo',
    sandbox: 'Jaula',
    sandboxJailed: 'bubblewrap (la jaula del runner)',
    sandboxOff: 'apagada a mano (BLAZER_AUTO_JAIL=off)',
    sandboxUnusable: 'no — aquí no arranca bwrap: los comandos corren sin aislar',
    sandboxNoPlatform: (platform: string) =>
      `no — en ${platform} no hay jaula: ni auto ni yolo aíslan, los comandos corren con tus permisos`,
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
    unpriced: (n: number, pairs: string[] = []) =>
      `${n} ${n === 1 ? 'llamada' : 'llamadas'} sin precio conocido${pairs.length ? ` (${pairs.join(', ')})` : ''}: el total real es algo mayor. Para poner un precio a mano, edita ~/.blazer/prices.json (o BLAZER_PRICE_BOOK); formato y ejemplo en docs/spending.md.`,
    subscription: (n: number) =>
      `${n} ${n === 1 ? 'llamada incluida' : 'llamadas incluidas'} en la suscripción: no tienen precio por token.`,
    included: 'incluido',
    tokenSplit: (input: number, cached: number, output: number) =>
      `${formatTokenCount(input)} de entrada (${formatTokenCount(cached)} en caché) · ${formatTokenCount(output)} de salida`,
    lastCacheLoss: 'Última pérdida de caché',
    changedSection: 'Sección modificada',
    rereadTokens: 'Tokens releídos',
    rereadEstimated: ' (estimación: entrada no servida desde caché)',
  },
  en: {
    provider: 'Provider',
    model: 'Model',
    context: 'Context',
    messages: 'Messages',
    mode: 'Mode',
    sandbox: 'Sandbox',
    sandboxJailed: "bubblewrap (the runner's jail)",
    sandboxOff: 'turned off by hand (BLAZER_AUTO_JAIL=off)',
    sandboxUnusable: 'no — bwrap does not start here: commands run unsandboxed',
    sandboxNoPlatform: (platform: string) =>
      `no — no jail on ${platform}: neither auto nor yolo sandboxes commands, they run with your permissions`,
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
    unpriced: (n: number, pairs: string[] = []) =>
      `${n} call${n === 1 ? '' : 's'} without a known price${pairs.length ? ` (${pairs.join(', ')})` : ''}: the real total is higher. To set a manual price, edit ~/.blazer/prices.json (or BLAZER_PRICE_BOOK); format and example in docs/spending.md.`,
    subscription: (n: number) =>
      `${n} call${n === 1 ? '' : 's'} included in the subscription: no per-token price.`,
    included: 'included',
    tokenSplit: (input: number, cached: number, output: number) =>
      `${formatTokenCount(input)} in (${formatTokenCount(cached)} cached) · ${formatTokenCount(output)} out`,
    lastCacheLoss: 'Last cache loss',
    changedSection: 'Changed section',
    rereadTokens: 'Tokens reread',
    rereadEstimated: ' (estimated: input not served from cache)',
  },
} as const;

/**
 * The sandbox row: how this server contains a command, and why it does not when
 * it does not.
 *
 * The four states are the four things a person can do about it — nothing, turn
 * it on, install `bwrap`, or nothing at all because the platform never had one —
 * so `no-platform` gets its own sentence instead of the generic "no jail" that
 * would send somebody looking for a package that cannot help. It is the same
 * distinction the TUI's `/status` makes (`crates/blazer-client/src/tui/jail_notice.rs`).
 */
function sandboxValue(
  sandbox: { state: string; platform: string },
  locale: 'es' | 'en',
): string {
  const platform = platformName(sandbox.platform);
  const t = T[locale] ?? T.es;
  switch (sandbox.state) {
    case 'jailed':
      return t.sandboxJailed;
    case 'off':
      return t.sandboxOff;
    case 'no-platform':
      return t.sandboxNoPlatform(platform);
    case 'unusable':
    default:
      return t.sandboxUnusable;
  }
}

/** The name a person writes for the OS string the server sent. */
function platformName(platform: string): string {
  switch (platform.toLowerCase()) {
    case 'linux':
      return 'Linux';
    case 'windows':
      return 'Windows';
    case 'macos':
      return 'macOS';
    default:
      return platform || 'unknown';
  }
}

function tokensRow(used: number, max: number): string {
  const pct = max > 0 ? Math.round((used / max) * 100) : 0;
  return `${formatTokenCount(used)} / ${formatTokenCount(max)} (${pct} %)`;
}

/** Rows for the latest system-prompt cache loss on the `/cost` card. */
export function cacheLossRows(loss: LastCacheLoss, locale: 'es' | 'en'): CommandCardRow[] {
  const t = T[locale] ?? T.es;
  const when = new Date(loss.ts);
  const date = Number.isNaN(when.getTime())
    ? loss.ts
    : when.toLocaleString(locale === 'es' ? 'es-ES' : 'en-GB', {
        year: 'numeric',
        month: '2-digit',
        day: '2-digit',
        hour: '2-digit',
        minute: '2-digit',
        second: '2-digit',
        hour12: false,
        timeZone: 'UTC',
      });
  const tokens = loss.rereadTokens === null
    ? t.none
    : `${loss.rereadTokens.toLocaleString(locale === 'es' ? 'es-ES' : 'en-US')}${loss.rereadTokensEstimated ? t.rereadEstimated : ''}`;
  return [
    { label: t.lastCacheLoss, value: date },
    { label: t.changedSection, value: loss.sections.join(', ') },
    { label: t.rereadTokens, value: tokens },
  ];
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
  // A mode is a permission answer, not a containment one: «auto» with no jail
  // behind it is exactly the case this row exists for, so it is drawn from what
  // the server says and left out when the server says nothing.
  if (status.sandbox) {
    rows.push({ label: t.sandbox, value: sandboxValue(status.sandbox, locale) });
  }
  return { kind: 'status', rows, note: status.real ? t.real : t.estimated };
}

/** `/cost`: this conversation's row of the ledger, and why a total may be low. */
export function costCard(cost: SessionCost | null, locale: 'es' | 'en' = 'es'): CommandCard {
  const t = T[locale] ?? T.es;
  if (!cost) return { kind: 'cost', rows: [], note: t.costUnreadable };
  if (!cost.enabled) return { kind: 'cost', rows: [], note: t.noLedger };
  if (!cost.calls) return { kind: 'cost', rows: [], note: t.noCalls };
  const unpriced = cost.unpricedCalls ?? 0;
  const subscription = cost.subscriptionCalls ?? 0;
  // Encargo 269: a session whose calls are all plan-covered has no per-token
  // figure; the row says so in words and the note explains it.
  const spend = formatSessionCost(cost) || (subscription > 0 ? t.included : t.none);
  const rows: CommandCardRow[] = [
    { label: t.calls, value: String(cost.calls) },
    { label: t.spend, value: spend },
    {
      label: t.tokens,
      value: t.tokenSplit(cost.inputTokens ?? 0, cost.cachedTokens ?? 0, cost.outputTokens ?? 0),
    },
  ];
  if (cost.lastCacheLoss) rows.push(...cacheLossRows(cost.lastCacheLoss, locale));
  const note =
    unpriced > 0
      ? t.unpriced(unpriced, cost.unpricedPairs ?? [])
      : subscription > 0
        ? t.subscription(subscription)
        : undefined;
  return { kind: 'cost', rows, note };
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
