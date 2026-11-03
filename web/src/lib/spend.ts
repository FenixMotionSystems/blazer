// The spending ledger's breakdown, for the screen `/cost` opens in the TUI.
// Pure: grouping, totals, formatting and the CSV live here so the modal and
// its tests read the same rules. The wire is `GET /api/ledger?since=…`, whose
// entries are `blazer_common::ledger::LedgerEntry` as serde writes them.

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

function ymd(date: Date): string {
  return date.toISOString().slice(0, 10);
}

/**
 * The first day the period covers, as the ledger's own `Period::start_day`
 * computes it: the same figure has to come out on both surfaces, so the days
 * are UTC (which is what `ts` carries) and the week is the last seven days,
 * today included.
 */
export function periodStartDay(period: SpendPeriod, now: Date = new Date()): string {
  const day = ymd(now);
  const [year, month, date] = day.split('-').map(Number);
  switch (period) {
    case 'today':
      return day;
    case 'week':
      return ymd(new Date(Date.UTC(year, month - 1, date - 6)));
    case 'month':
      return ymd(new Date(Date.UTC(year, month - 1, 1)));
    case 'quarter':
      return ymd(new Date(Date.UTC(year, Math.floor((month - 1) / 3) * 3, 1)));
    case 'year':
      return ymd(new Date(Date.UTC(year, 0, 1)));
    case 'all':
      return '0000-00-00';
  }
}

/** The key an entry counts under, one view at a time (`GroupBy` in the core). */
export function groupKey(entry: LedgerEntry, view: SpendView): string {
  switch (view) {
    case 'models':
      return `${entry.provider ?? 'unknown'}/${entry.model ?? 'unknown'}`;
    case 'days':
      return entry.ts.slice(0, 10) || 'undated';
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
    inputTokens: 0,
    cachedTokens: 0,
    outputTokens: 0,
  };
}

function add(row: SpendRow, entry: LedgerEntry): void {
  row.calls += 1;
  row.inputTokens += entry.input_tokens ?? 0;
  row.cachedTokens += entry.cached_input_tokens ?? 0;
  row.outputTokens += entry.output_tokens ?? 0;
  if (typeof entry.cost_usd === 'number') row.costUsd += entry.cost_usd;
  else row.unpricedCalls += 1;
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
  /** True when the calls came from a sub-agent of that conversation. */
  subagent: boolean;
}

/**
 * The macro view: every conversation of the period, dearest first.
 *
 * Rows are named by title, never by the session id: the design (Javiju,
 * 2026-09-27) asks for «todas las sesiones por su título». A conversation that
 * this surface has never listed — one started in the TUI, or already deleted —
 * has no title to show, and gets a sentence saying so instead of an id.
 */
export function summarizeSessions(
  entries: LedgerEntry[],
  titleFor: (sessionId: string) => string | null | undefined,
  untitled: string,
): SessionSpend[] {
  const rows = new Map<string, SessionSpend>();
  for (const entry of entries) {
    const id = entry.session_id || '—';
    let row = rows.get(id);
    if (!row) {
      const title = titleFor(id)?.trim();
      row = { ...emptyRow(id), sessionId: id, title: title || untitled, subagent: false };
      rows.set(id, row);
    }
    row.subagent ||= Boolean(entry.subagent);
    add(row, entry);
  }
  return [...rows.values()].sort(
    (a, b) => b.costUsd - a.costUsd || b.calls - a.calls || a.title.localeCompare(b.title),
  );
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

/** The figure a row shows: a floor (marked `+`) when a call has no price. */
export function rowAmount(row: SpendRow): string {
  const amount = formatUsd(row.costUsd);
  return row.unpricedCalls > 0 ? `${amount}+` : amount;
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
