// Lote 163: Ajustes → Providers, with a provider that is off.
//
// This is the ONE list where a switched-off provider still has to be drawn: its
// key and settings are in `providers.json`, so the row is how it comes back.
// The row reads dimmed, says what is kept, says which routes fell back to
// another provider, and its switch is what turns it on again.

import { test, expect, describe, beforeEach } from 'bun:test';
import { mount, flushSync, target } from '$lib/testing/svelte-client';
import ProvidersSection from './ProvidersSection.svelte';
import { app } from '$lib/stores/app.svelte';
import { conn } from '$lib/stores/connection.svelte';
import type { BackendState } from '$lib/types';

interface Shape {
  id: string;
  models: string[];
  enabled?: boolean;
}

function backend(providers: Shape[], disabledRoutes?: Record<string, string>): BackendState {
  return {
    activeProviderId: 'home-box',
    activeProviderLabel: 'home-box',
    activeProviderKind: 'llamacpp',
    activeModel: 'qwen4-35b-a3b',
    providers: providers.map((provider) => ({
      label: provider.id,
      provider: 'llamacpp',
      source: 'local' as const,
      baseUrl: `http://${provider.id}.test/v1`,
      configured: true,
      chatSelectable: true,
      activeModel: provider.models[0],
      ...provider,
    })),
    ...(disabledRoutes ? { disabledRoutes } : {}),
  } as unknown as BackendState;
}

const BOTH: Shape[] = [
  { id: 'home-box', models: ['qwen4-35b-a3b'] },
  { id: 'old-cloud', models: ['legacy-chat-9'], enabled: false },
];

function show(state: BackendState, locale: 'es' | 'en' = 'es'): string {
  conn.config.mode = 'server';
  conn.config.serverUrl = 'http://localhost:8080';
  conn.backend = state;
  app.locale = locale;
  mount(ProvidersSection, { target: target(), props: {} });
  flushSync();
  return document.body.innerHTML;
}

function switchFor(id: string): HTMLInputElement | null {
  return document.querySelector(`[data-provider-switch="${id}"]`) as HTMLInputElement | null;
}

describe('the provider list with one provider switched off', () => {
  beforeEach(() => {
    // The section fires no request on mount, but the switch does: a 503 for
    // anything unexpected keeps a test order from depending on a real server.
    globalThis.fetch = (async () => new Response('{}', { status: 503 })) as unknown as typeof fetch;
  });

  test('the row is still there, and says it is off', () => {
    const html = show(backend(BOTH));
    expect(html).toContain('old-cloud');
    expect(switchFor('old-cloud')).not.toBeNull();
    expect(switchFor('old-cloud')?.checked).toBe(false);
    expect(html).toContain('Desactivado');
  });

  test('an enabled provider is on, with no note about its settings', () => {
    const html = show(backend(BOTH));
    expect(switchFor('home-box')?.checked).toBe(true);
    expect(html).toContain('Activo');
    // The dimmed class is what marks the off row; a single row has it.
    expect(html.match(/prov-off/g) ?? []).toHaveLength(1);
  });

  test('the off row says its key and settings are kept', () => {
    const html = show(backend(BOTH));
    expect(html).toContain('su clave y sus ajustes');
  });

  // Both languages, because the label is the switch's whole meaning: a person
  // reading English must not be told «Activo».
  test('the switch is labelled in English too', () => {
    const html = show(backend(BOTH), 'en');
    expect(html).toContain('Enabled');
    expect(html).toContain('Disabled');
    expect(html).toContain('its key and settings');
  });

  // The server already fell back: saying which routes used this provider is how
  // the person knows what changed while they were not looking.
  test('a row whose routes fell back to another provider says so, naming them', () => {
    show(
      backend(
        [...BOTH, { id: 'other-off', models: ['old-thing'], enabled: false }],
        { vision: 'old-cloud', title: 'old-cloud', ocr: 'other-off' },
      ),
    );
    const note = document.querySelector('[data-provider-routes="old-cloud"]')?.textContent ?? '';
    expect(note).toContain('Esta ruta usaba este proveedor; ahora contesta otro');
    expect(note).toContain('visión');
    expect(note).toContain('títulos');
    // The route that fell back from another provider is that row's business.
    expect(note).not.toContain('OCR');
    expect(document.querySelector('[data-provider-routes="other-off"]')?.textContent).toContain(
      'OCR',
    );
  });

  test('no fallen-back route leaves the row quiet about routes', () => {
    const html = show(backend(BOTH));
    expect(html).not.toContain('Esta ruta usaba este proveedor');
  });
});

describe('the switch asks the server to turn the provider off', () => {
  let asked: { url: string; body: unknown }[] = [];
  let status: number;

  /** The switch call, whichever order the background refreshes land in. */
  function switchCall(): { url: string; body: unknown } | undefined {
    return asked.find((call) => call.url.includes('/api/backend/set-provider-enabled'));
  }

  beforeEach(() => {
    asked = [];
    status = 200;
    conn.config.mode = 'server';
    conn.config.serverUrl = 'http://localhost:8080';
    globalThis.fetch = (async (input: RequestInfo | URL, init?: RequestInit) => {
      asked.push({
        url: String(input),
        body: init?.body ? JSON.parse(String(init.body)) : null,
      });
      return new Response(
        JSON.stringify(
          backend([
            { id: 'home-box', models: ['qwen4-35b-a3b'] },
            { id: 'old-cloud', models: ['legacy-chat-9'], enabled: true },
          ]),
        ),
        { status },
      );
    }) as unknown as typeof fetch;
  });

  /** The click plus every microtask the request and the re-render need. */
  async function flip(id: string): Promise<void> {
    switchFor(id)?.click();
    flushSync();
    await new Promise((resolve) => setTimeout(resolve, 0));
    flushSync();
    await new Promise((resolve) => setTimeout(resolve, 0));
    flushSync();
  }

  // Clicking the switch of a provider that is on turns it off, and that is the
  // body the contract fixes: the id and `false`.
  test('off goes out as {providerId, enabled:false}', async () => {
    show(backend(BOTH, { vision: 'old-cloud' }));
    await flip('home-box');
    expect(switchCall()?.url).toContain('/api/backend/set-provider-enabled');
    expect(switchCall()?.body).toEqual({ providerId: 'home-box', enabled: false });
  });

  test('and turning it back on goes out as true', async () => {
    show(backend(BOTH));
    await flip('old-cloud');
    expect(switchCall()?.body).toEqual({ providerId: 'old-cloud', enabled: true });
  });

  test('the whole snapshot it answers is what the list renders next', async () => {
    show(backend(BOTH));
    await flip('old-cloud');
    // The stub answers with `enabled: true`: the row must follow the server,
    // not the state the button was in.
    expect(switchFor('old-cloud')?.checked).toBe(true);
    expect(conn.backend?.providers.find((provider) => provider.id === 'old-cloud')?.enabled).toBe(
      true,
    );
  });

  test('a server that refuses leaves the switch where it was and says why', async () => {
    status = 500;
    show(backend(BOTH));
    await flip('old-cloud');
    expect(switchFor('old-cloud')?.checked).toBe(false);
    expect(document.body.innerHTML).toContain('HTTP 500');
  });
});
