// La tarjeta de generación montada de verdad (lote 247).
//
// Live 2026-12-18 (web chat, session 5350f559): a `generate_image` call ran
// with nobody's yes. The card is the last word, so this test pins its half of
// the promise: PAINTING the card answers nothing. The price ask
// (`POST /api/generation/card`) is not an approval, the debounced re-ask is
// not an approval, and neither is a slow answer arriving late. Only the click
// on «Generar» approves, and only the click on «Cancelar» rejects.

import { afterEach, beforeEach, describe, expect, test } from 'bun:test';
import { flushSync, mount, target, unmount } from '$lib/testing/svelte-client';
import { app } from '$lib/stores/app.svelte';
import { conn } from '$lib/stores/connection.svelte';
import GenerationCard from './GenerationCard.svelte';

const ARGS = JSON.stringify({
  prompt: 'a fox',
  output_path: 'media/fox.png',
  model: 'muse',
  quality: 'high',
});

/** What `POST /api/generation/card` answers for the call above. */
const CARD_VIEW = {
  kind: 'image',
  tool: 'generate_image',
  operation: 'text-to-image',
  description: 'Generar cuesta dinero, así que siempre pregunta.',
  prompt: 'a fox',
  output_path: 'media/fox.png',
  model: 'muse',
  effort_key: 'quality',
  effort: 'high',
  aspect_ratio: null,
  duration: null,
  count: 1,
  count_max: 4,
  models: [{ value: 'muse', label: 'Muse', enabled: true }],
  efforts: ['high', 'medium'],
  aspects: ['16:9'],
  durations: [],
  resolved: {
    display_name: 'Muse',
    provider: 'fal',
    endpoint: 'meta/muse-image-2',
    tier_label: null,
    default_effort: 'high',
  },
  warnings: [],
  payload: { prompt: 'a fox', output_path: 'media/fox.png', model: 'muse', quality: 'high' },
  can_cancel: true,
  price: {
    state: 'estimated',
    cost: { usd: 0.011, basis: 'rate', how: '1 image × $0.011' },
  },
};

type Mounted = ReturnType<typeof mount> | null;
let mounted: Mounted = null;

let asked: string[] = [];
let approved: { id: string; payload?: Record<string, unknown> }[] = [];
let rejected: string[] = [];

function serve(): void {
  asked = [];
  globalThis.fetch = (async (url: unknown) => {
    asked.push(String(url));
    return new Response(JSON.stringify(CARD_VIEW), {
      status: 200,
      headers: { 'content-type': 'application/json' },
    });
  }) as unknown as typeof fetch;
}

function render(): HTMLElement {
  const host = target();
  mounted = mount(GenerationCard, {
    target: host,
    props: {
      id: 'call-gen-1',
      name: 'generate_image',
      args: ARGS,
      onapprove: (id: string, payload?: Record<string, unknown>) =>
        approved.push({ id, payload }),
      onreject: (id: string) => rejected.push(id),
    },
  });
  flushSync();
  return host;
}

/** Lets the debounced price ask fire and its answer land. */
async function settle(): Promise<void> {
  for (let i = 0; i < 6; i += 1) {
    await new Promise((resolve) => setTimeout(resolve, 120));
    flushSync();
  }
}

describe('la tarjeta de generación no responde sola', () => {
  beforeEach(() => {
    serve();
    approved = [];
    rejected = [];
    app.locale = 'es';
    app.theme = 'fenix';
    conn.config.apiToken = '';
  });

  afterEach(() => {
    if (mounted) unmount(mounted);
    mounted = null;
  });

  test('pintarla y cobrarle el precio no aprueba nada', async () => {
    const host = render();
    await settle();
    // The price ask happened — it is a question about the price, not a yes.
    expect(asked.some((url) => url.includes('/api/generation/card'))).toBe(true);
    expect(host.querySelector('.gen-cost-text')?.textContent).toContain('0.011');
    // …and still nobody answered the call.
    expect(approved).toEqual([]);
    expect(rejected).toEqual([]);
  });

  test('solo el clic en «Generar» aprueba, con el payload que la tarjeta cobró', async () => {
    const host = render();
    await settle();
    const button = host.querySelector('.gen-btn.primary') as HTMLButtonElement;
    expect(button).not.toBeNull();
    expect(button.disabled).toBe(false);
    button.click();
    await settle();
    expect(approved.length).toBe(1);
    expect(approved[0].id).toBe('call-gen-1');
    expect(approved[0].payload).toEqual(CARD_VIEW.payload);
    expect(rejected).toEqual([]);
  });

  test('solo el clic en «Cancelar» rechaza', async () => {
    const host = render();
    await settle();
    const buttons = host.querySelectorAll('.gen-btn');
    const cancel = buttons[buttons.length - 1] as HTMLButtonElement;
    cancel.click();
    await settle();
    expect(rejected).toEqual(['call-gen-1']);
    expect(approved).toEqual([]);
  });
});
