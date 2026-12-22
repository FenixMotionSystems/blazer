import { describe, expect, test } from 'bun:test';
import { costCard, fetchSessionStatus, statusCard } from './statusCard';
import type { SessionCost } from '$lib/sessionCost';

/** A fetch that answers one body, and remembers what it was asked. */
function answering(body: unknown, init: { status?: number } = {}) {
  const seen: string[] = [];
  const doFetch = async (input: string) => {
    seen.push(input);
    return new Response(JSON.stringify(body), { status: init.status ?? 200 });
  };
  return { seen, doFetch };
}

const STATUS = {
  mode: 'chat',
  messages: 12,
  usedTokens: 12_345,
  real: true,
  estimatedTokens: 12_345,
  maxContextTokens: 200_000,
  autoCompactAtTokens: 180_000,
  lastInputTokens: 12_345,
  sandbox: { state: 'jailed', platform: 'linux' },
};

describe('fetchSessionStatus', () => {
  test('asks for the session status with the pair the next turn will use', async () => {
    const { seen, doFetch } = answering(STATUS);
    const status = await fetchSessionStatus('http://localhost:8090', 's1', { providerId: 'primalabs', model: 'mimo-v2.6-pro' }, doFetch);
    expect(status).toEqual(STATUS);
    expect(seen[0]).toBe('http://localhost:8090/api/sessions/s1/status?provider_id=primalabs&model=mimo-v2.6-pro');
  });

  test('a server that does not answer is null, not an exception', async () => {
    const status = await fetchSessionStatus('http://localhost:8090', 's1', { providerId: null, model: null }, async () => {
      throw new Error('offline');
    });
    expect(status).toBeNull();
  });

  test('an error status is null too, and the card says nothing was read', async () => {
    const { doFetch } = answering({ error: 'no' }, { status: 500 });
    expect(await fetchSessionStatus('http://x', 's1', { providerId: null, model: null }, doFetch)).toBeNull();
  });
});

describe('statusCard', () => {
  test('names the pair, the context, the mode and the containment, in Spanish', () => {
    const card = statusCard(STATUS, { providerId: 'primalabs', model: 'mimo-v2.6-pro' }, 'es');
    const labels = card.rows.map((row) => row.label);
    expect(labels).toEqual(['Proveedor', 'Modelo', 'Contexto', 'Mensajes', 'Modo', 'Jaula']);
    const context = card.rows.find((row) => row.label === 'Contexto')!.value;
    // Used, the window it is a share of, and that share.
    expect(context).toContain('12k');
    expect(context).toContain('200k');
    expect(context).toContain('6 %');
    // The provider counted it, so the card is not guessing.
    expect(card.note ?? '').not.toContain('estimado');
    // And the mode reads as contained only because it is.
    expect(card.rows.find((row) => row.label === 'Jaula')!.value).toContain('bubblewrap');
  });

  test('a platform with no jail is its own state, and it names both modes', () => {
    const card = statusCard(
      { ...STATUS, sandbox: { state: 'no-platform', platform: 'windows' } },
      { providerId: 'primalabs', model: 'mimo-v2.6-pro' },
      'es',
    );
    const jail = card.rows.find((row) => row.label === 'Jaula')!.value;
    expect(jail).toContain('Windows');
    expect(jail).toContain('auto');
    expect(jail).toContain('yolo');
    // Not the sentence a Linux box without bwrap gets: that one is fixable.
    expect(jail).not.toContain('bwrap');

    const english = statusCard(
      { ...STATUS, sandbox: { state: 'no-platform', platform: 'windows' } },
      { providerId: null, model: null },
      'en',
    );
    const row = english.rows.find((row) => row.label === 'Sandbox')!;
    expect(row.value).toContain('Windows');
    expect(row.value).not.toBe(
      statusCard(
        { ...STATUS, sandbox: { state: 'unusable', platform: 'linux' } },
        { providerId: null, model: null },
        'en',
      ).rows.find((row) => row.label === 'Sandbox')!.value,
    );
  });

  test('a server that does not say how it contains anything gets no row', () => {
    const { sandbox: _drop, ...without } = STATUS;
    const card = statusCard(without, { providerId: 'primalabs', model: 'mimo-v2.6-pro' }, 'es');
    expect(card.rows.map((row) => row.label)).not.toContain('Jaula');
  });

  test('says when the figure is an estimate instead of a count', () => {
    const card = statusCard({ ...STATUS, real: false, lastInputTokens: null }, { providerId: null, model: null }, 'es');
    expect(card.note ?? '').toContain('Estimado');
  });

  test('a session nobody could measure still answers, and says why', () => {
    const card = statusCard(null, { providerId: 'primalabs', model: 'mimo-v2.6-pro' }, 'es');
    expect(card.rows.map((row) => row.label)).toEqual(['Proveedor', 'Modelo']);
    expect(card.note).toContain('No se pudo leer');
  });

  test('the same card in English', () => {
    const card = statusCard(STATUS, { providerId: 'primalabs', model: 'mimo-v2.6-pro' }, 'en');
    expect(card.rows.map((row) => row.label)).toEqual(['Provider', 'Model', 'Context', 'Messages', 'Mode', 'Sandbox']);
    expect(card.rows[0].value).toBe('primalabs');
  });
});

describe('costCard', () => {
  const counted: SessionCost = {
    enabled: true,
    calls: 12,
    costUsd: 0.0432,
    unpricedCalls: 0,
    inputTokens: 120_000,
    outputTokens: 8_000,
    cachedTokens: 40_000,
  };

  test('the session spend, as the ledger books it', () => {
    const card = costCard(counted, 'es');
    const rows = Object.fromEntries(card.rows.map((row) => [row.label, row.value]));
    expect(rows['Llamadas']).toBe('12');
    expect(rows['Gasto']).toBe('$0.04');
    expect(rows['Tokens']).toContain('120k');
    expect(rows['Tokens']).toContain('40k');
    expect(card.note ?? '').not.toContain('sin precio');
  });

  test('a figure with calls nobody priced says the total is higher', () => {
    const card = costCard({ ...counted, unpricedCalls: 2, costUsd: 0.02 }, 'en');
    expect(card.note ?? '').toContain('2');
    expect(card.note ?? '').toContain('higher');
  });

  test('unpriced calls explain where to set a manual price, in both languages', () => {
    const spanish = costCard({ ...counted, unpricedCalls: 1 }, 'es');
    expect(spanish.note).toContain('~/.blazer/prices.json');
    expect(spanish.note).toContain('docs/spending.md');
    const english = costCard({ ...counted, unpricedCalls: 1 }, 'en');
    expect(english.note).toContain('~/.blazer/prices.json');
    expect(english.note).toContain('docs/spending.md');
    expect(english.note).toContain('manual');
  });

  test('the last cache loss adds when, changed section and reread tokens, in both languages', () => {
    const loss = {
      id: 'loss',
      ts: '2026-12-20T14:35:42Z',
      sections: ['memory: project', 'runtime: date'],
      rereadTokens: 11_400,
      rereadTokensEstimated: false,
    };
    const spanish = costCard({ ...counted, lastCacheLoss: loss }, 'es');
    const esRows = Object.fromEntries(spanish.rows.map((row) => [row.label, row.value]));
    expect(esRows['Última pérdida de caché']).toContain('20/12/2026');
    expect(esRows['Sección modificada']).toBe('memory: project, runtime: date');
    expect(esRows['Tokens releídos']).toBe('11.400');
    const english = costCard({ ...counted, lastCacheLoss: loss }, 'en');
    const enRows = Object.fromEntries(english.rows.map((row) => [row.label, row.value]));
    expect(enRows['Last cache loss']).toBeDefined();
    expect(enRows['Changed section']).toBe('memory: project, runtime: date');
    expect(enRows['Tokens reread']).toBe('11,400');
  });

  test('no ledger, no figures: the card says so instead of showing $0.00', () => {
    const card = costCard({ enabled: false }, 'es');
    expect(card.rows).toEqual([]);
    expect(card.note).toContain('libro de gastos');
  });

  test('a chat that has spent nothing says nothing was recorded', () => {
    const card = costCard({ enabled: true, calls: 0 }, 'es');
    expect(card.rows).toEqual([]);
    expect(card.note).toContain('No hay');
  });
});

describe('costCard (encargo 269)', () => {
  const counted: SessionCost = {
    enabled: true,
    calls: 12,
    costUsd: 0.0432,
    unpricedCalls: 0,
    inputTokens: 120_000,
    outputTokens: 8_000,
    cachedTokens: 40_000,
  };

  test('the note names the pairs that are real holes', () => {
    const card = costCard(
      { ...counted, unpricedCalls: 1, unpricedPairs: ['mistral-1/mistral-5-flash'] },
      'es',
    );
    expect(card.note).toContain('mistral-1/mistral-5-flash');
  });

  test('plan-covered calls are not holes: the card says so in words, both languages', () => {
    const plan = { ...counted, calls: 2, costUsd: 0, unpricedCalls: 0, subscriptionCalls: 2 };
    const spanish = costCard(plan, 'es');
    expect(spanish.note).toContain('suscripción');
    const rowsEs = Object.fromEntries(spanish.rows.map((row) => [row.label, row.value]));
    expect(rowsEs['Gasto']).toBe('incluido');

    const english = costCard(plan, 'en');
    expect(english.note).toContain('subscription');
    const rowsEn = Object.fromEntries(english.rows.map((row) => [row.label, row.value]));
    expect(rowsEn['Spend']).toBe('included');
  });
});
