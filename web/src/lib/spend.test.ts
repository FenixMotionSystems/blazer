import { describe, expect, test } from 'bun:test';
import {
  formatUsd,
  periodStartDay,
  rowAmount,
  summarize,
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
  const now = new Date('2026-11-03T12:00:00Z');

  test('the six periods start where the ledger says they do', () => {
    expect(periodStartDay('today', now)).toBe('2026-11-03');
    expect(periodStartDay('week', now)).toBe('2026-10-28'); // seven days, today included
    expect(periodStartDay('month', now)).toBe('2026-11-01');
    expect(periodStartDay('quarter', now)).toBe('2026-10-01');
    expect(periodStartDay('year', now)).toBe('2026-01-01');
    expect(periodStartDay('all', now)).toBe('0000-00-00');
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

  test('days group by the date the ledger stamped, and kinds by modality', () => {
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
