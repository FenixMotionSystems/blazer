// The spending ledger's breakdown, for the screen `/cost` opens in the TUI.
// Pure: grouping, totals, formatting and the CSV live here so the modal and
// its tests read the same rules. The wire is `GET /api/ledger?since=…`, whose
// entries are `blazer_common::ledger::LedgerEntry` as serde writes them.

export interface LastCacheLoss {
  id: string;
  ts: string;
  /** Section names only; the server never returns prompt content. */
  sections: string[];
  rereadTokens: number | null;
  rereadTokensEstimated: boolean;
}

export interface LedgerEntry {
  id: string;
  ts: string;
  surface?: string;
  session_id: string;
  subagent?: boolean;
  provider?: string;
  model?: string;
  modality?: string;
  units?: number | null;
  unit?: string | null;
  endpoint?: string | null;
  input_tokens?: number;
  cached_input_tokens?: number | null;
  cache_write_tokens?: number | null;
  output_tokens?: number;
  latency_ms?: number | null;
  cost_usd?: number | null;
  cost_source?: string;
}

export interface LedgerResponse {
  enabled: boolean;
  entries: LedgerEntry[];
  /** More than the server sends at once: totals are a floor, not the whole. */
  truncated?: boolean;
  /** Sub-agent session -> the session that launched it, hops included. Absent
   *  on older servers, and a sub-agent whose parent is unknown is absent too. */
  subagentParents?: SubagentParents;
}

export type SubagentParents = Record<string, string>;

/**
 * One provider's account, as `GET /api/accounts` sends it: the answer of
 * `blazer_common::balance::for_provider` for the providers the server pays
 * with. `state` is the tag, and the provider's own figures sit beside it.
 * A key is never in it.
 */
export interface AccountRow {
  provider: string;
  /** `left`, `not_published`, `no_key`, `needs_admin_key` or `failed`. */
  state: string;
  remaining_usd?: number | null;
  used_usd?: number | null;
  note?: string;
  why?: string;
}

export interface AccountsResponse {
  accounts: AccountRow[];
}

/** What one row has to say, without a word of any language in it. */
export type AccountSay =
  | { kind: 'left'; amount: number; note: string }
  /** It said what is left, but not in dollars: the note is all there is. */
  | { kind: 'note'; note: string }
  | { kind: 'words'; word: 'notPublished' | 'noKey' | 'needsAdminKey' | 'asking' }
  | { kind: 'failed'; why: string }
  /** A state this web does not know: show it rather than hide the account. */
  | { kind: 'unknown'; state: string };

/**
 * Parse the server's accounts. The list arrives whole or not at all, so a
 * missing field is an error worth saying, not an empty table read as «nobody
 * has an account».
 */
export function parseAccounts(body: unknown): AccountRow[] {
  const accounts = (body as AccountsResponse | null)?.accounts;
  if (!Array.isArray(accounts)) throw new Error('the server answered without "accounts"');
  const rows: AccountRow[] = [];
  for (const row of accounts) {
    if (!row || typeof row.provider !== 'string') continue;
    rows.push({
      provider: row.provider,
      state: typeof row.state === 'string' ? row.state : 'unknown',
      remaining_usd: typeof row.remaining_usd === 'number' ? row.remaining_usd : null,
      used_usd: typeof row.used_usd === 'number' ? row.used_usd : null,
      note: typeof row.note === 'string' ? row.note : '',
      why: typeof row.why === 'string' ? row.why : '',
    });
  }
  return rows;
}

/**
 * The words a row needs, keyed the way the copy is: one place that decides
 * which state means which sentence, so the table and its test agree.
 */
export function accountSay(row: AccountRow): AccountSay {
  switch (row.state) {
    case 'left':
      // A balance in another currency is a note, not a dollar figure: showing
      // «$0.00 left» over it would be a lie the provider never told.
      if (typeof row.remaining_usd !== 'number') return { kind: 'note', note: row.note ?? '' };
      return { kind: 'left', amount: row.remaining_usd, note: row.note ?? '' };
    case 'not_published':
      return { kind: 'words', word: 'notPublished' };
    case 'no_key':
      return { kind: 'words', word: 'noKey' };
    case 'needs_admin_key':
      return { kind: 'words', word: 'needsAdminKey' };
    case 'loading':
      return { kind: 'words', word: 'asking' };
    case 'failed':
      return { kind: 'failed', why: row.why || '—' };
    default:
      return { kind: 'unknown', state: row.state };
  }
}

export type SpendPeriod = 'today' | 'week' | 'month' | 'quarter' | 'year' | 'all';
export const SPEND_PERIODS: SpendPeriod[] = [
  'today',
  'week',
  'month',
  'quarter',
  'year',
  'all',
];

export type SpendView = 'models' | 'days' | 'kinds' | 'providers' | 'conversation';
export const SPEND_VIEWS: SpendView[] = [
  'models',
  'days',
  'kinds',
  'providers',
  'conversation',
];

/** A timestamp's calendar day in the browser's local zone. */
export function localDay(ts: string): string {
  const at = new Date(ts);
  if (Number.isNaN(at.getTime())) return 'undated';
  const year = at.getFullYear();
  const month = String(at.getMonth() + 1).padStart(2, '0');
  const day = String(at.getDate()).padStart(2, '0');
  return `${year}-${month}-${day}`;
}

function shiftLocalDay(day: string, delta: number): string {
  const [year, month, date] = day.split('-').map(Number);
  const shifted = new Date(year, month - 1, date + delta, 12);
  const y = shifted.getFullYear();
  const m = String(shifted.getMonth() + 1).padStart(2, '0');
  const d = String(shifted.getDate()).padStart(2, '0');
  return `${y}-${m}-${d}`;
}

/** The first day the period covers in the browser's local zone. */
export function periodStartDay(period: SpendPeriod, now: Date = new Date()): string {
  const day = localDay(now.toISOString());
  const [year, month] = day.split('-').map(Number);
  switch (period) {
    case 'today':
      return day;
    case 'week':
      return shiftLocalDay(day, -6);
    case 'month':
      return `${year}-${String(month).padStart(2, '0')}-01`;
    case 'quarter':
      return `${year}-${String(Math.floor((month - 1) / 3) * 3 + 1).padStart(2, '0')}-01`;
    case 'year':
      return `${year}-01-01`;
    case 'all':
      return '0000-00-00';
  }
}

/** Entries whose timestamp falls in `period` in the browser's local zone. */
export function entriesInPeriod(
  entries: LedgerEntry[],
  period: SpendPeriod,
  now: Date = new Date(),
): LedgerEntry[] {
  if (period === 'all') return entries;
  const start = periodStartDay(period, now);
  const end = localDay(now.toISOString());
  return entries.filter((entry) => {
    const day = localDay(entry.ts);
    return day >= start && day <= end;
  });
}

/** The key an entry counts under, one view at a time (`GroupBy` in the core). */
export function groupKey(entry: LedgerEntry, view: SpendView): string {
  switch (view) {
    case 'models':
      return `${entry.provider ?? 'unknown'}/${entry.model ?? 'unknown'}`;
    case 'days':
      return localDay(entry.ts);
    case 'kinds':
      return entry.modality ?? 'llm';
    case 'providers':
      return entry.provider ?? 'unknown';
    case 'conversation':
      return `${entry.session_id}${entry.subagent ? ' (sub-agent)' : ''}`;
  }
}

export interface SpendRow {
  key: string;
  calls: number;
  costUsd: number;
  /** Calls with no published price: the figure is a floor. */
  unpricedCalls: number;
  /** Calls included in a subscription plan: no per-token price, not a hole. */
  subscriptionCalls: number;
  inputTokens: number;
  cachedTokens: number;
  outputTokens: number;
}

function emptyRow(key: string): SpendRow {
  return {
    key,
    calls: 0,
    costUsd: 0,
    unpricedCalls: 0,
    subscriptionCalls: 0,
    inputTokens: 0,
    cachedTokens: 0,
    outputTokens: 0,
  };
}

/**
 * How a call with no stamped price reads on a screen. Mirrors
 * `blazer_common::ledger::unpriced_kind`: only `unknown` is a hole in the
 * total — a local endpoint, a subscription plan and an OpenRouter `:free`
 * variant are known facts, not missing prices (encargo 269).
 */
export type UnpricedKind = 'local' | 'subscription' | 'free' | 'unknown';

export function unpricedKind(provider: string | undefined, model: string | undefined): UnpricedKind {
  const p = (provider ?? '').trim().toLowerCase();
  const m = (model ?? '').trim().toLowerCase();
  if (p === 'local') return 'local';
  if (p === 'chatgpt') return 'subscription';
  if (m.endsWith(':free')) return 'free';
  return 'unknown';
}

/** The distinct `provider/model` pairs whose missing price is a real hole. */
export function unpricedPairs(entries: LedgerEntry[]): string[] {
  const pairs = new Set<string>();
  for (const entry of entries) {
    if (typeof entry.cost_usd === 'number') continue;
    if (unpricedKind(entry.provider, entry.model) !== 'unknown') continue;
    pairs.add(`${entry.provider ?? 'unknown'}/${entry.model ?? 'unknown'}`);
  }
  return [...pairs].sort();
}

function add(row: SpendRow, entry: LedgerEntry): void {
  row.calls += 1;
  row.inputTokens += entry.input_tokens ?? 0;
  row.cachedTokens += entry.cached_input_tokens ?? 0;
  row.outputTokens += entry.output_tokens ?? 0;
  if (typeof entry.cost_usd === 'number') {
    row.costUsd += entry.cost_usd;
    return;
  }
  const kind = unpricedKind(entry.provider, entry.model);
  if (kind === 'subscription') row.subscriptionCalls += 1;
  else if (kind === 'unknown') row.unpricedCalls += 1;
  // 'local' and 'free' are known zeros: they add nothing and are not holes.
}

/** Entries grouped by `view`, dearest first, the way `/cost` lists them. */
export function summarize(entries: LedgerEntry[], view: SpendView): SpendRow[] {
  const rows = new Map<string, SpendRow>();
  for (const entry of entries) {
    const key = groupKey(entry, view);
    let row = rows.get(key);
    if (!row) {
      row = emptyRow(key);
      rows.set(key, row);
    }
    add(row, entry);
  }
  return [...rows.values()].sort(
    (a, b) => b.costUsd - a.costUsd || b.calls - a.calls || a.key.localeCompare(b.key),
  );
}

/** The whole period in one row. */
export function totals(entries: LedgerEntry[]): SpendRow {
  const row = emptyRow('');
  for (const entry of entries) add(row, entry);
  return row;
}

export interface SessionSpend extends SpendRow {
  sessionId: string;
  /** The conversation's title, or a sentence when this surface never saw it. */
  title: string;
  /** True when this row is a sub-agent whose conversation could not be found. */
  subagent: boolean;
  /** The part of the row that came from sub-agents launched from it. */
  subagentCalls: number;
  subagentCostUsd: number;
  subagentUnpricedCalls: number;
  subagentSubscriptionCalls: number;
}

const MAX_PARENT_HOPS = 16;

/**
 * The conversation a session belongs to: itself unless `parents` says it was
 * launched from another session, in which case the chain is followed to its
 * end. A loop or an over-long chain stops where it is.
 */
export function rootSession(sessionId: string, parents: SubagentParents = {}): string {
  let current = sessionId;
  const seen = new Set<string>();
  for (let hop = 0; hop < MAX_PARENT_HOPS; hop += 1) {
    seen.add(current);
    const parent = Object.hasOwn(parents, current) ? parents[current] : undefined;
    if (!parent || seen.has(parent)) break;
    current = parent;
  }
  return current;
}

/**
 * The macro view: every conversation of the period, dearest first.
 *
 * Rows are named by title, never by the session id: the design (2026-09-27)
 * asks for «todas las sesiones por su título». A conversation that
 * this surface has never listed — one started in the TUI, or already deleted —
 * has no title to show, and gets a sentence saying so instead of an id.
 *
 * Every sub-agent call is stamped with the sub-agent's own session id, so
 * `parents` (what the server knows of who launched whom) folds it into its
 * conversation. One whose parent is unknown keeps its own row.
 */
export function summarizeSessions(
  entries: LedgerEntry[],
  titleFor: (sessionId: string) => string | null | undefined,
  untitled: string,
  parents: SubagentParents = {},
): SessionSpend[] {
  const rows = new Map<string, SessionSpend>();
  // Per row: calls stamped with the row's own id, and how many of them are sub-agent's.
  const own = new Map<string, { calls: number; subagent: number }>();
  for (const entry of entries) {
    const sessionId = entry.session_id || '—';
    const id = entry.subagent ? rootSession(sessionId, parents) : sessionId;
    let row = rows.get(id);
    if (!row) {
      const title = titleFor(id)?.trim();
      row = {
        ...emptyRow(id),
        sessionId: id,
        title: title || untitled,
        subagent: false,
        subagentCalls: 0,
        subagentCostUsd: 0,
        subagentUnpricedCalls: 0,
        subagentSubscriptionCalls: 0,
      };
      rows.set(id, row);
      own.set(id, { calls: 0, subagent: 0 });
    }
    add(row, entry);
    if (sessionId === id) {
      const mine = own.get(id)!;
      mine.calls += 1;
      if (entry.subagent) mine.subagent += 1;
    } else {
      row.subagentCalls += 1;
      if (typeof entry.cost_usd === 'number') {
        row.subagentCostUsd += entry.cost_usd;
      } else {
        const kind = unpricedKind(entry.provider, entry.model);
        if (kind === 'subscription') row.subagentSubscriptionCalls += 1;
        else if (kind === 'unknown') row.subagentUnpricedCalls += 1;
      }
    }
  }
  for (const [id, row] of rows) {
    const mine = own.get(id)!;
    row.subagent = mine.calls > 0 && mine.calls === mine.subagent;
  }
  return [...rows.values()].sort(
    (a, b) => b.costUsd - a.costUsd || b.calls - a.calls || a.title.localeCompare(b.title),
  );
}

export interface SessionBreakdown {
  /** The conversation's own calls, by model. */
  own: SpendRow[];
  /** The calls of the sub-agents launched from it, by model. */
  subagents: SpendRow[];
  ownTotal: SpendRow;
  subagentTotal: SpendRow;
}

/** What one conversation cost, split into its own models and its sub-agents'. */
export function sessionBreakdown(
  entries: LedgerEntry[],
  parents: SubagentParents,
  sessionId: string,
): SessionBreakdown {
  const own: LedgerEntry[] = [];
  const subagents: LedgerEntry[] = [];
  for (const entry of entries) {
    const id = entry.subagent ? rootSession(entry.session_id, parents) : entry.session_id;
    if (id !== sessionId) continue;
    (entry.session_id === sessionId ? own : subagents).push(entry);
  }
  return {
    own: summarize(own, 'models'),
    subagents: summarize(subagents, 'models'),
    ownTotal: totals(own),
    subagentTotal: totals(subagents),
  };
}

/**
 * `$0.0526`, with a trailing `+` when some call had no price — the same
 * figure and the same rule as the TUI's `money()`.
 */
export function formatUsd(usd: number): string {
  if (!(usd > 0)) return '$0.00';
  if (usd >= 1) return `$${usd.toFixed(2)}`;
  if (usd >= 0.1) return `$${usd.toFixed(3)}`;
  if (usd >= 0.0001) return `$${usd.toFixed(4)}`;
  return `$${usd.toFixed(8).replace(/0+$/, '')}`;
}

/** The figure a row shows: a floor (marked `+`) when a call has no price.
 *  A row whose every call is plan-covered says so in words when the caller
 *  passes the word (encargo 269). */
export function rowAmount(row: SpendRow, included?: string): string {
  if (included !== undefined && row.calls > 0 && row.subscriptionCalls === row.calls) {
    return included;
  }
  const amount = formatUsd(row.costUsd);
  return row.unpricedCalls > 0 ? `${amount}+` : amount;
}

/** The sub-agents' share of a conversation row, priced like `rowAmount`. */
export function subagentAmount(
  row: Pick<SessionSpend, 'subagentCostUsd' | 'subagentUnpricedCalls' | 'subagentCalls' | 'subagentSubscriptionCalls'>,
  included?: string,
): string {
  if (included !== undefined && row.subagentCalls > 0 && row.subagentSubscriptionCalls === row.subagentCalls) {
    return included;
  }
  const amount = formatUsd(row.subagentCostUsd);
  return row.subagentUnpricedCalls > 0 ? `${amount}+` : amount;
}

export function formatTokens(n: number): string {
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(1)}M`;
  if (n >= 1_000) return `${Math.round(n / 1_000)}k`;
  return String(n);
}

function csvField(value: string): string {
  return value.includes(',') || value.includes('"') || value.includes('\n')
    ? `"${value.replace(/"/g, '""')}"`
    : value;
}

/** One line per call, the same columns `ledger::to_csv` writes. */
export function toCsv(entries: LedgerEntry[]): string {
  const header =
    'time,surface,session,subagent,provider,model,modality,units,unit,endpoint,input_tokens,cached_tokens,cache_write_tokens,output_tokens,latency_ms,cost_usd,cost_source,cache_note,id\n';
  const lines = entries.map((e) => {
    const cells = [
      e.ts,
      e.surface ?? '',
      e.session_id,
      String(e.subagent ?? false),
      e.provider ?? '',
      e.model ?? '',
      e.modality ?? '',
      e.units != null ? String(e.units) : '',
      e.unit ?? '',
      e.endpoint ?? '',
      String(e.input_tokens ?? 0),
      e.cached_input_tokens != null ? String(e.cached_input_tokens) : '',
      e.cache_write_tokens != null ? String(e.cache_write_tokens) : '',
      String(e.output_tokens ?? 0),
      e.latency_ms != null ? String(e.latency_ms) : '',
      typeof e.cost_usd === 'number' ? e.cost_usd.toFixed(6) : '',
      e.cost_source ?? '',
      '',
      e.id,
    ];
    return cells.map((cell) => csvField(cell)).join(',');
  });
  return header + (lines.length ? `${lines.join('\n')}\n` : '');
}
