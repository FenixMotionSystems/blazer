// Lote 222, punto 3: «Añadir con ayuda» dice con qué modelo contesta, y se
// cambia ahí mismo.
//
// La elección de la ruta sigue siendo del servidor (`designer_provider_handle`:
// la ruta propia, si no el modelo local, si no el activo). Lo que cambia es el
// panel: la pareja con la que va a contestar, a la vista, y dos campos para
// moverla sin salir a Ajustes → Enrutado.

import { test, expect, describe, beforeEach } from 'bun:test';
import { mount, flushSync, target } from '$lib/testing/svelte-client';
import ConfigDesignerPanel from './ConfigDesignerPanel.svelte';
import { app } from '$lib/stores/app.svelte';
import { conn } from '$lib/stores/connection.svelte';
import type { BackendState } from '$lib/types';

/** One call the test saw going out: where, and what body it carried. */
let calls: Array<{ url: string; body: unknown }> = [];

const designerRoute = {
  route: 'designer',
  configuredProviderId: 'local',
  providerId: 'local',
  providerLabel: 'Local',
  providerKind: 'llamacpp',
  baseUrl: 'http://local.test/v1',
  model: 'inkling-30b',
};

function backend(): BackendState {
  return {
    activeProviderId: 'local',
    activeProviderLabel: 'Local',
    configuredDesignerProviderId: 'local',
    configuredDesignerModel: 'inkling-30b',
    providers: [
      {
        id: 'local',
        label: 'Local',
        provider: 'llamacpp',
        source: 'local',
        baseUrl: 'http://local.test/v1',
        configured: true,
        enabled: true,
        chatSelectable: true,
        activeModel: 'inkling-30b',
        models: ['inkling-30b', 'qwen4-35b'],
      },
      {
        id: 'groq',
        label: 'Groq',
        provider: 'groq',
        source: 'local',
        baseUrl: 'http://groq.test/v1',
        configured: true,
        enabled: true,
        chatSelectable: true,
        activeModel: 'llama-x',
        models: ['llama-x'],
      },
    ],
    routes: { designer: designerRoute },
  } as unknown as BackendState;
}

function serve(state: BackendState): void {
  globalThis.fetch = (async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = String(input);
    const body = init?.body ? JSON.parse(String(init.body)) : null;
    calls.push({ url, body });
    if (url === '/api/backend/routes') {
      return new Response(JSON.stringify(state), { status: 200, headers: { 'content-type': 'application/json' } });
    }
    if (url === '/api/config-designer-sessions') {
      return new Response(JSON.stringify({ session_id: 's1' }), { status: 200, headers: { 'content-type': 'application/json' } });
    }
    if (url === '/api/config-designer-sessions/s1/draft') {
      return new Response(JSON.stringify({ draft: null, before: null, key_present: false }), { status: 200, headers: { 'content-type': 'application/json' } });
    }
    return new Response('{}', { status: 503 });
  }) as unknown as typeof fetch;
}

/** Lets the panel's own onMount settle: open, then the first draft read. */
async function settle(): Promise<void> {
  flushSync();
  await new Promise((resolve) => setTimeout(resolve, 0));
  flushSync();
  await new Promise((resolve) => setTimeout(resolve, 0));
  flushSync();
}

async function render(state: BackendState): Promise<void> {
  conn.backend = state;
  app.locale = 'es';
  mount(ConfigDesignerPanel, {
    target: target(),
    props: { kind: 'generation_model', onclose: () => {} },
  });
  await settle();
}

/** Opens one of the route's dropdowns (provider or model) and picks a row. */
function pick(scope: string, label: string): void {
  const wrap = document.querySelector(`[data-route-${scope}]`) as HTMLElement | null;
  if (!wrap) throw new Error(`no route field for ${scope}`);
  (wrap.querySelector('.dropdown-trigger') as HTMLButtonElement).click();
  flushSync();
  const row = [...document.querySelectorAll('.dropdown-option')].find(
    (option) => option.textContent?.trim() === label,
  );
  if (!row) throw new Error(`no dropdown row ${label}`);
  (row as HTMLElement).click();
  flushSync();
}

describe('«Añadir con ayuda»: quién contesta', () => {
  beforeEach(() => {
    calls = [];
    conn.config.mode = 'server';
    serve(backend());
  });

  test('el panel enseña la pareja con la que contesta el diseñador', async () => {
    await render(backend());
    const html = document.body.innerHTML;
    // The resolved route, in the words the person reads.
    expect(html).toContain('Quién contesta');
    expect(html).toContain('Local');
    expect(html).toContain('inkling-30b');
    // The fields start from what is in force, so a change starts there.
    const provider = document.querySelector('[data-route-provider] .dropdown-trigger');
    expect(provider?.textContent).toContain('Local');
    const model = document.querySelector('[data-route-model] .dropdown-trigger');
    expect(model?.textContent).toContain('inkling-30b');
  });

  test('cambiarlo ahí guarda la ruta del diseñador, sin salir del panel', async () => {
    await render(backend());
    pick('provider', 'Groq');
    pick('model', 'llama-x');
    const apply = document.querySelector('[data-route-apply]') as HTMLButtonElement | null;
    expect(apply, 'no apply button').not.toBeNull();
    apply!.click();
    await settle();
    const last = calls[calls.length - 1];
    // `updateBackendRoutes` prefixes the server's base url; the endpoint is
    // what tells the save apart from the panel's own reads.
    expect(last.url.endsWith('/api/backend/routes')).toBe(true);
    expect(last.body).toEqual({ designerProviderId: 'groq', designerModel: 'llama-x' });
  });

  test('la pareja que enseña es la resuelta, no la configurada a secas', async () => {
    // Nothing configured: the server fell back to the local model. The panel
    // has to say THAT one — the whole point of showing the route (lote 40:
    // «puede contestar un modelo local sin decirte cuál»).
    const state = backend();
    (state as unknown as { routes: { designer: Record<string, unknown> } }).routes.designer = {
      ...designerRoute,
      configuredProviderId: undefined,
    };
    await render(state);
    const html = document.body.innerHTML;
    expect(html).toContain('inkling-30b');
  });
});
