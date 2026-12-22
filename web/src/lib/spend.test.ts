import { describe, expect, test } from 'bun:test';
import {
  accountSay,
  formatUsd,
  parseAccounts,
  periodStartDay,
  entriesInPeriod,
  rowAmount,
  unpricedPairs,
  rootSession,
  sessionBreakdown,
  summarize,
  summarizeSessions,
  toCsv,
  totals,
  type LedgerEntry,
} from './spend';

function entry(over: Partial<LedgerEntry> = {}): LedgerEntry {
  return {
    id: 'e1',
    ts: '2026-11-03T10:00:00Z',
    session_id: 's1',
    subagent: false,
    provider: 'primalabs',
    model: 'mimo',
    modality: 'llm',
    input_tokens: 1000,
    cached_input_tokens: 900,
    output_tokens: 100,
    cost_usd: 0.02,
    ...over,
  };
}

describe('periods', () => {
  const previousTz = process.env.TZ;
  process.env.TZ = 'Europe/Madrid';
  const now = new Date('2026-11-03T12:00:00Z');

  test('the six periods start where the ledger says they do', () => {
    expect(periodStartDay('today', now)).toBe('2026-11-03');
    expect(periodStartDay('week', now)).toBe('2026-10-28'); // seven days, today included
    expect(periodStartDay('month', now)).toBe('2026-11-01');
    expect(periodStartDay('quarter', now)).toBe('2026-10-01');
    expect(periodStartDay('year', now)).toBe('2026-01-01');
    expect(periodStartDay('all', now)).toBe('0000-00-00');
    if (previousTz === undefined) delete process.env.TZ;
    else process.env.TZ = previousTz;
  });

  test('today uses the browser local date, not the UTC date', () => {
    process.env.TZ = 'Europe/Madrid';
    const afterMidnightInMadrid = new Date('2026-11-04T00:30:00+01:00');
    expect(afterMidnightInMadrid.toISOString().slice(0, 10)).toBe('2026-11-03');
    expect(periodStartDay('today', afterMidnightInMadrid)).toBe('2026-11-04');
    expect(periodStartDay('week', afterMidnightInMadrid)).toBe('2026-10-29');
    expect(periodStartDay('month', afterMidnightInMadrid)).toBe('2026-11-01');
    if (previousTz === undefined) delete process.env.TZ;
    else process.env.TZ = previousTz;
  });

  test('entries are selected and grouped by their local calendar day', () => {
    process.env.TZ = 'Europe/Madrid';
    const entries = [
      entry({ id: 'before', ts: '2026-11-03T22:59:00Z', cost_usd: 0.01 }),
      entry({ id: 'local-today', ts: '2026-11-03T23:30:00Z', cost_usd: 0.02 }),
      entry({ id: 'utc-today-local-tomorrow', ts: '2026-11-04T00:30:00Z', cost_usd: 0.04 }),
    ];
    const selected = entriesInPeriod(entries, 'today', new Date('2026-11-04T00:45:00+01:00'));
    expect(selected.map((item) => item.id)).toEqual(['local-today', 'utc-today-local-tomorrow']);
    expect(summarize(selected, 'days').map((row) => row.key)).toEqual(['2026-11-04']);
    if (previousTz === undefined) delete process.env.TZ;
    else process.env.TZ = previousTz;
  });

  test('a local month can start on a different UTC month', () => {
    process.env.TZ = 'Europe/Madrid';
    const firstLocalDay = new Date('2026-12-01T00:30:00+01:00');
    expect(firstLocalDay.toISOString().slice(0, 10)).toBe('2026-11-30');
    expect(periodStartDay('month', firstLocalDay)).toBe('2026-12-01');
    const entries = [
      entry({ id: 'november', ts: '2026-11-30T22:00:00Z' }),
      entry({ id: 'december', ts: '2026-11-30T23:30:00Z' }),
    ];
    expect(entriesInPeriod(entries, 'month', firstLocalDay).map((item) => item.id)).toEqual(['december']);
    if (previousTz === undefined) delete process.env.TZ;
    else process.env.TZ = previousTz;
  });

  test('each timestamp uses its own DST offset', () => {
    process.env.TZ = 'Europe/Madrid';
    const entries = [
      entry({ id: 'summer', ts: '2026-07-01T21:30:00Z' }),
      entry({ id: 'winter', ts: '2026-12-01T23:30:00Z' }),
    ];
    const days = summarize(entries, 'days').map((row) => row.key);
    expect(days).toContain('2026-07-01');
    expect(days).toContain('2026-12-02');
    expect(days).toHaveLength(2);
    if (previousTz === undefined) delete process.env.TZ;
    else process.env.TZ = previousTz;
  });
});

describe('grouping', () => {
  test('models are provider/model, dearest first, with their calls and tokens', () => {
    const rows = summarize(
      [
        entry({ model: 'a', cost_usd: 0.01 }),
        entry({ model: 'a', cost_usd: 0.02, input_tokens: 500, output_tokens: 50 }),
        entry({ provider: 'otro', model: 'b', cost_usd: 0.5 }),
      ],
      'models',
    );
    expect(rows.map((r) => [r.key, r.calls, r.costUsd])).toEqual([
      ['otro/b', 1, 0.5],
      ['primalabs/a', 2, 0.03],
    ]);
    expect(rows[1].inputTokens).toBe(1500);
    expect(rows[1].outputTokens).toBe(150);
    expect(rows[1].cachedTokens).toBe(1800);
  });

  test('days group by the local date the ledger stamped, and kinds by modality', () => {
    const previousTz = process.env.TZ;
    process.env.TZ = 'UTC';
    const days = summarize(
      [
        entry({ ts: '2026-11-02T23:59:00Z' }),
        entry({ ts: '2026-11-03T00:01:00Z', cost_usd: 0.3 }),
      ],
      'days',
    );
    expect(days.map((r) => r.key)).toEqual(['2026-11-03', '2026-11-02']);

    const kinds = summarize(
      [
        entry({ modality: 'llm', cost_usd: 0.02 }),
        entry({ modality: 'image', cost_usd: 0.04 }),
        entry({ modality: 'video', cost_usd: 0.5 }),
      ],
      'kinds',
    );
    expect(kinds.map((r) => r.key)).toEqual(['video', 'image', 'llm']);
    if (previousTz === undefined) delete process.env.TZ;
    else process.env.TZ = previousTz;
  });

  test('a conversation view names sub-agents apart, and a call with no price is a floor', () => {
    const rows = summarize(
      [
        entry({ session_id: 's1', cost_usd: 0.1 }),
        entry({ session_id: 's1', cost_usd: null }),
        entry({ session_id: 's2', subagent: true, cost_usd: 0.2 }),
      ],
      'conversation',
    );
    expect(rows.map((r) => r.key)).toEqual(['s2 (sub-agent)', 's1']);
    const s1 = rows[1];
    expect(s1.calls).toBe(2);
    expect(s1.unpricedCalls).toBe(1);
    expect(rowAmount(s1)).toBe('$0.100+');
    expect(rowAmount(rows[0])).toBe('$0.200');
  });

  test('the total adds every entry of the period', () => {
    const total = totals([
      entry({ cost_usd: 0.02 }),
      entry({ cost_usd: 0.04, modality: 'image' }),
      entry({ cost_usd: null }),
    ]);
    expect(total.calls).toBe(3);
    expect(total.costUsd).toBeCloseTo(0.06, 6);
    expect(total.unpricedCalls).toBe(1);
    expect(rowAmount(total)).toBe('$0.0600+');
  });
});

describe('sessions by title', () => {
  test('conversations are named by their title, dearest first, never by their id', () => {
    const titles: Record<string, string> = { s1: 'Avisos de Nexus', s2: 'Arreglos de la TUI' };
    const rows = summarizeSessions(
      [
        entry({ session_id: 's1', cost_usd: 0.05 }),
        entry({ session_id: 's2', cost_usd: 1.5 }),
        entry({ session_id: 's2', cost_usd: 0.5, subagent: true }),
      ],
      (id) => titles[id],
      'Sesión de otra superficie',
    );
    expect(rows.map((r) => [r.title, r.calls, r.costUsd, r.subagent])).toEqual([
      // Only a row made entirely of sub-agent calls is tagged as one.
      ['Arreglos de la TUI', 2, 2, false],
      ['Avisos de Nexus', 1, 0.05, false],
    ]);
    // The id is kept for the per-session breakdown, but it is never the label.
    expect(rows[0].sessionId).toBe('s2');
    expect(rows.map((r) => r.title).join(' ')).not.toContain('s2');
  });

  test('a conversation this surface never listed says so instead of showing an id', () => {
    const rows = summarizeSessions(
      [entry({ session_id: '11111111-2222-4333-8444-555555555555', cost_usd: 0.3 })],
      () => undefined,
      'Sesión de otra superficie',
    );
    expect(rows[0].title).toBe('Sesión de otra superficie');
    expect(rows[0].title).not.toContain('11111111');
  });

  test('a blank title falls back to the sentence, and the period total still adds up', () => {
    const rows = summarizeSessions(
      [entry({ session_id: 's1' }), entry({ session_id: 's2', cost_usd: 0.1 })],
      () => '   ',
      'Sin título',
    );
    expect(rows.map((r) => r.title)).toEqual(['Sin título', 'Sin título']);
    expect(totals([entry({ cost_usd: 0.02 }), entry({ cost_usd: 0.04 })]).costUsd).toBeCloseTo(0.06);
  });
});

describe('sub-agents', () => {
  // Each sub-agent call carries the sub-agent's own session id; the server says
  // whose they are in `subagentParents` (child -> parent).
  const parents = { 'sub-1': 'conv', 'sub-2': 'sub-1', 'sub-x': 'sub-gone' };
  const titles: Record<string, string> = { conv: 'Arreglos de la TUI' };
  const run = (entries: LedgerEntry[], map: Record<string, string> = parents) =>
    summarizeSessions(entries, (id) => titles[id], 'Sesión de otra superficie', map);

  test('rootSession follows the chain and stops at the end, a loop or an unknown id', () => {
    expect(rootSession('sub-2', parents)).toBe('conv');
    expect(rootSession('sub-1', parents)).toBe('conv');
    expect(rootSession('conv', parents)).toBe('conv');
    expect(rootSession('lost', parents)).toBe('lost');
    expect(rootSession('a', { a: 'b', b: 'a' })).toMatch(/^[ab]$/);
  });

  test('sub-agent calls are added to their conversation, at any depth', () => {
    const rows = run([
      entry({ session_id: 'conv', cost_usd: 1 }),
      entry({ session_id: 'sub-1', subagent: true, cost_usd: 0.25 }),
      entry({ session_id: 'sub-2', subagent: true, cost_usd: 0.25 }),
    ]);
    expect(rows).toHaveLength(1);
    expect(rows[0]).toMatchObject({
      sessionId: 'conv',
      title: 'Arreglos de la TUI',
      calls: 3,
      subagent: false,
      subagentCalls: 2,
    });
    expect(rows[0].costUsd).toBeCloseTo(1.5);
    expect(rows[0].subagentCostUsd).toBeCloseTo(0.5);
  });

  test('a conversation seen only through its sub-agents still gets its title', () => {
    const rows = run([entry({ session_id: 'sub-1', subagent: true, cost_usd: 0.3 })]);
    expect(rows.map((r) => [r.title, r.calls, r.subagent, r.subagentCalls])).toEqual([
      ['Arreglos de la TUI', 1, false, 1],
    ]);
  });

  test('a sub-agent whose parent is unknown stays on its own, tagged, with nothing invented', () => {
    const rows = run([
      entry({ session_id: 'conv', cost_usd: 1 }),
      entry({ session_id: 'orphan', subagent: true, cost_usd: 0.4 }),
    ]);
    const orphan = rows.find((r) => r.sessionId === 'orphan')!;
    expect(orphan).toMatchObject({ subagent: true, calls: 1, subagentCalls: 0, title: 'Sesión de otra superficie' });
    expect(rows.find((r) => r.sessionId === 'conv')!.calls).toBe(1);
  });

  test('without a parents map (an older server) every sub-agent is its own row, as before', () => {
    const rows = summarizeSessions(
      [entry({ session_id: 'conv' }), entry({ session_id: 'sub-1', subagent: true })],
      (id) => titles[id],
      'Sesión de otra superficie',
    );
    expect(rows.map((r) => r.sessionId).sort()).toEqual(['conv', 'sub-1']);
  });

  test('the period total is the same whether or not sub-agents are folded in', () => {
    const entries = [
      entry({ session_id: 'conv', cost_usd: 1 }),
      entry({ session_id: 'sub-1', subagent: true, cost_usd: 0.25 }),
      entry({ session_id: 'sub-2', subagent: true, cost_usd: null }),
    ];
    const rows = run(entries);
    expect(rows.reduce((sum, r) => sum + r.costUsd, 0)).toBeCloseTo(totals(entries).costUsd);
    expect(rows[0].unpricedCalls).toBe(1);
    expect(rows[0].subagentUnpricedCalls).toBe(1);
  });

  test('the breakdown of a conversation splits its own models from its sub-agents', () => {
    const entries = [
      entry({ session_id: 'conv', model: 'big', cost_usd: 1 }),
      entry({ session_id: 'sub-1', subagent: true, model: 'small', cost_usd: 0.1 }),
      entry({ session_id: 'sub-2', subagent: true, model: 'small', cost_usd: 0.2 }),
      entry({ session_id: 'other', model: 'big', cost_usd: 9 }),
    ];
    const b = sessionBreakdown(entries, parents, 'conv');
    expect(b.own.map((r) => [r.key, r.calls])).toEqual([['primalabs/big', 1]]);
    expect(b.subagents.map((r) => [r.key, r.calls])).toEqual([['primalabs/small', 2]]);
    expect(b.subagentTotal.costUsd).toBeCloseTo(0.3);
    expect(b.subagentTotal.calls).toBe(2);
    expect(b.ownTotal.costUsd).toBeCloseTo(1);
  });
});

describe('money', () => {
  test('never rounds a cheap call to zero and keeps the TUI thresholds', () => {
    expect(formatUsd(0)).toBe('$0.00');
    expect(formatUsd(12.3456)).toBe('$12.35');
    expect(formatUsd(0.1234)).toBe('$0.123');
    expect(formatUsd(0.00052)).toBe('$0.0005');
    expect(formatUsd(0.0000064)).toBe('$0.0000064');
  });
});

describe('csv', () => {
  test('one line per call, unknown cost empty, commas and quotes quoted', () => {
    const csv = toCsv([
      entry({ id: 'a', model: 'x,y', cost_usd: null }),
      entry({ id: 'b', model: 'q"z', cost_usd: 0.5 }),
    ]);
    const [header, first, second] = csv.trimEnd().split('\n');
    expect(header).toContain('time,surface,session,subagent,provider,model');
    expect(first).toContain('"x,y"');
    expect(first.endsWith(',a')).toBe(true);
    expect(second).toContain('"q""z"');
    expect(second).toContain(',0.500000,');
    // The columns of the entry with no price: cost_usd empty.
    expect(first.split(',')[15]).toBe('');
  });
});

describe('accounts', () => {
  test('the server answer is read row by row, and its absence is an error', () => {
    const rows = parseAccounts({
      accounts: [
        {
          provider: 'openrouter',
          state: 'left',
          remaining_usd: 14.75,
          used_usd: 10.25,
          note: '25.00 credited in total',
        },
        { provider: 'mistral', state: 'not_published' },
        { provider: 'deepseek', state: 'failed', why: 'the provider answered 401' },
      ],
    });
    expect(rows.map((row) => row.provider)).toEqual(['openrouter', 'mistral', 'deepseek']);
    expect(rows[0].remaining_usd).toBe(14.75);
    expect(rows[1].note).toBe('');
    expect(rows[2].why).toContain('401');
    // An answer with no accounts is a reason to say so, not an empty table.
    expect(() => parseAccounts({ error: 'no' })).toThrow();
    expect(() => parseAccounts(null)).toThrow();
  });

  test('each state becomes the sentence it was decided to be', () => {
    expect(accountSay({ provider: 'a', state: 'left', remaining_usd: 3.5, note: 'x' })).toEqual({
      kind: 'left',
      amount: 3.5,
      note: 'x',
    });
    expect(accountSay({ provider: 'a', state: 'not_published' })).toEqual({
      kind: 'words',
      word: 'notPublished',
    });
    expect(accountSay({ provider: 'a', state: 'no_key' })).toEqual({ kind: 'words', word: 'noKey' });
    expect(accountSay({ provider: 'a', state: 'needs_admin_key' })).toEqual({
      kind: 'words',
      word: 'needsAdminKey',
    });
    expect(accountSay({ provider: 'a', state: 'loading' })).toEqual({
      kind: 'words',
      word: 'asking',
    });
    expect(accountSay({ provider: 'a', state: 'failed', why: 'boom' })).toEqual({
      kind: 'failed',
      why: 'boom',
    });
    // Something this web has never heard of is shown, not hidden.
    expect(accountSay({ provider: 'a', state: 'someday' })).toEqual({
      kind: 'unknown',
      state: 'someday',
    });
  });

  test('a balance in another currency never reads as zero dollars', () => {
    // The provider said something, and not in dollars: the note is all there is.
    expect(accountSay({ provider: 'a', state: 'left', remaining_usd: null, note: '50.00 CNY' })).toEqual(
      { kind: 'note', note: '50.00 CNY' },
    );
  });
});

describe('priceless calls (encargo 269)', () => {
  test('local, :free and subscription calls are not holes', () => {
    const rows = summarize(
      [
        entry({ provider: 'local', model: 'qwen', cost_usd: null }),
        entry({ provider: 'openrouter', model: 'm:free', cost_usd: null }),
        entry({ provider: 'chatgpt', model: 'gpt-5.2-codex', cost_usd: null }),
        entry({ provider: 'mistral-1', model: 'mistral-5-flash', cost_usd: null }),
        entry({ cost_usd: 0.02 }),
      ],
      'models',
    );
    const byKey = new Map(rows.map((r) => [r.key, r]));
    expect(byKey.get('local/qwen')!.unpricedCalls).toBe(0);
    expect(byKey.get('local/qwen')!.subscriptionCalls).toBe(0);
    expect(byKey.get('openrouter/m:free')!.unpricedCalls).toBe(0);
    expect(byKey.get('chatgpt/gpt-5.2-codex')!.unpricedCalls).toBe(0);
    expect(byKey.get('chatgpt/gpt-5.2-codex')!.subscriptionCalls).toBe(1);
    expect(byKey.get('mistral-1/mistral-5-flash')!.unpricedCalls).toBe(1);
  });

  test('a pure subscription row says so in words instead of a bare $0.00', () => {
    const rows = summarize(
      [
        entry({ provider: 'chatgpt', model: 'gpt-5.2-codex', cost_usd: null }),
        entry({ provider: 'local', model: 'qwen', cost_usd: null }),
      ],
      'models',
    );
    const plan = rows.find((r) => r.key === 'chatgpt/gpt-5.2-codex')!;
    expect(rowAmount(plan, 'incluido')).toBe('incluido');
    expect(rowAmount(plan)).toBe('$0.00');
    const local = rows.find((r) => r.key === 'local/qwen')!;
    expect(rowAmount(local, 'incluido')).toBe('$0.00');
  });

  test('unpricedPairs names the real holes, distinct and sorted', () => {
    const pairs = unpricedPairs([
      entry({ provider: 'prima', model: 'b', cost_usd: null }),
      entry({ provider: 'prima', model: 'b', cost_usd: null }),
      entry({ provider: 'mistral-1', model: 'mistral-5-flash', cost_usd: null }),
      entry({ provider: 'local', model: 'qwen', cost_usd: null }),
      entry({ provider: 'chatgpt', model: 'm', cost_usd: null }),
      entry({ provider: 'openrouter', model: 'm:free', cost_usd: null }),
      entry({ cost_usd: 0.01 }),
    ]);
    expect(pairs).toEqual(['mistral-1/mistral-5-flash', 'prima/b']);
  });
});
