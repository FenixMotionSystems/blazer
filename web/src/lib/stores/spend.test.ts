import { beforeEach, afterEach, describe, expect, test } from 'bun:test';
import { stubFetch } from '$lib/testing/svelte-client';
import { conn } from '$lib/stores/connection.svelte';
import { loadSpend, spend } from './spend.svelte';

const previousTz = process.env.TZ;
let asked: string[] = [];

beforeEach(() => {
  stubFetch();
  asked = [];
  process.env.TZ = 'Europe/Madrid';
  conn.config.mode = 'server';
  conn.config.serverUrl = 'http://localhost:8080';
  conn.config.apiToken = undefined;
  spend.entries = [];
  spend.error = '';
  spend.period = 'month';
});

afterEach(() => {
  if (previousTz === undefined) delete process.env.TZ;
  else process.env.TZ = previousTz;
});

function entry(id: string, ts: string): Record<string, unknown> {
  return {
    id,
    ts,
    session_id: 's1',
    provider: 'mistral-1',
    model: 'mistral-5-flash',
    input_tokens: 1,
    output_tokens: 1,
    cost_usd: null,
  };
}

describe('loadSpend local period', () => {
  test('asks a day early and keeps only calls from today in the browser zone', async () => {
    globalThis.fetch = (async (input: RequestInfo | URL) => {
      asked.push(String(input));
      return new Response(JSON.stringify({
        enabled: true,
        truncated: false,
        entries: [
          entry('before', '2026-11-03T22:59:00Z'),
          entry('today', '2026-11-03T23:30:00Z'),
          entry('future', '2026-11-05T00:30:00Z'),
        ],
      }), { status: 200, headers: { 'content-type': 'application/json' } });
    }) as unknown as typeof fetch;

    await loadSpend('today', new Date('2026-11-04T00:45:00+01:00'));

    expect(asked[0]).toContain('/api/ledger?since=2026-11-03');
    expect(spend.error).toBe('');
    expect(spend.period).toBe('today');
    expect(spend.entries.map((item) => item.id)).toEqual(['today']);
  });
});
