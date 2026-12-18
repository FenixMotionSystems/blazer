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
/** What GET /api/backend answers now; a successful routes POST moves it. */
let served: BackendState;
/** What the next POST /api/backend/routes answers; null = the served state. */
let postAnswer: unknown = null;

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
  served = state;
  postAnswer = null;
  globalThis.fetch = (async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = String(input);
    const body = init?.body ? JSON.parse(String(init.body)) : null;
    calls.push({ url, body });
    if (url.endsWith('/api/backend/routes')) {
      const answer = postAnswer ?? served;
      if (answer && typeof answer === 'object' && 'error' in answer) {
        return Response.json(answer);
      }
      served = answer as BackendState;
      return Response.json(served);
    }
    if (url.endsWith('/api/backend')) return Response.json(served);
    if (url.endsWith('/api/capabilities')) return Response.json({ chat: true });
    if (url.endsWith('/api/provider-catalog')) return Response.json({ providers: [] });
    if (url.endsWith('/api/config-designer-sessions')) {
      return Response.json({ session_id: 's1' });
    }
    if (url.includes('/api/config-designer-sessions/s1/draft')) {
      return Response.json({ draft: null, before: null, key_present: false });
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
    conn.config.serverUrl = 'http://server.test';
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
    // `updateBackendRoutes` prefixes the server's base url; the endpoint is
    // what tells the save apart from the panel's own reads. The probe that
    // follows the save makes more calls, so the routes one is searched for.
    const routeCall = [...calls].reverse().find((call) => call.url.endsWith('/api/backend/routes'));
    expect(routeCall?.body).toEqual({ designerProviderId: 'groq', designerModel: 'llama-x' });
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

/** The shape 21.png showed: the stored designer route points at Mistral-1,
 *  which is switched off, so the server answers with its automatic choice —
 *  the configured provider that serves a model with «inkling» in its name. */
function backendWithSwitchedOffRoute(): BackendState {
  return {
    activeProviderId: 'openrouter',
    activeProviderLabel: 'OpenRouter',
    configuredDesignerProviderId: 'mistral-1',
    configuredDesignerModel: 'deepseek-v4-1-flash-1017',
    providers: [
      {
        id: 'mistral-1',
        label: 'Mistral-1',
        provider: 'openai_compat',
        source: 'lan',
        baseUrl: 'http://mistral.test/v1',
        configured: true,
        enabled: false,
        chatSelectable: false,
        activeModel: 'deepseek-v4-1-flash-1017',
        models: ['deepseek-v4-1-flash-1017'],
      },
      {
        id: 'openrouter',
        label: 'OpenRouter',
        provider: 'openrouter',
        source: 'cloud',
        baseUrl: 'http://openrouter.test/v1',
        configured: true,
        enabled: true,
        chatSelectable: true,
        activeModel: 'thinkingmachines/inkling-2-mini',
        models: ['thinkingmachines/inkling-2-mini'],
      },
    ],
    routes: {
      designer: {
        route: 'designer',
        configuredProviderId: 'mistral-1',
        providerId: 'openrouter',
        providerLabel: 'OpenRouter',
        providerKind: 'openrouter',
        baseUrl: 'http://openrouter.test/v1',
        model: 'thinkingmachines/inkling-2-mini',
      },
    },
  } as unknown as BackendState;
}

/** The state after a save that took: the stored route and the resolved one
 *  are the pair that was picked. */
function backendAfterSave(providerId: string, model: string): BackendState {
  const state = backend();
  (state as unknown as Record<string, unknown>).configuredDesignerProviderId = providerId;
  (state as unknown as Record<string, unknown>).configuredDesignerModel = model;
  (state as unknown as { routes: { designer: Record<string, unknown> } }).routes.designer = {
    ...designerRoute,
    configuredProviderId: providerId,
    providerId,
    providerLabel: providerId === 'groq' ? 'Groq' : 'Local',
    model,
  };
  return state;
}

describe('«Añadir con ayuda»: la ruta guardada y la que contesta', () => {
  beforeEach(() => {
    calls = [];
    conn.config.mode = 'server';
    conn.config.serverUrl = 'http://server.test';
    app.locale = 'es';
  });

  test('la cabecera dice la que contesta y el panel explica por qué no es la guardada', async () => {
    const state = backendWithSwitchedOffRoute();
    serve(state);
    await render(state);
    const html = document.body.innerHTML;
    // The header stays truthful: that pair is the one that answers.
    expect(html).toContain('OpenRouter');
    expect(html).toContain('thinkingmachines/inkling-2-mini');
    // The stored route is named, with the reason it does not answer.
    expect(html).toContain('Mistral-1');
    expect(html).toContain('desactivado');
    // The provider field is not left blank: it shows the stored route and
    // the state it is in.
    const provider = document.querySelector('[data-route-provider] .dropdown-trigger');
    expect(provider?.textContent).toContain('Mistral-1');
  });

  test('el campo del modelo enseña el modelo del proveedor cuando la ruta no fija uno', async () => {
    const state = backend();
    (state as unknown as Record<string, unknown>).configuredDesignerModel = null;
    serve(state);
    await render(state);
    const model = document.querySelector('[data-route-model] .dropdown-trigger');
    expect(model?.textContent).toContain('inkling-30b');
  });

  test('una recarga del estado no borra lo que está a medio elegir', async () => {
    const state = backend();
    serve(state);
    await render(state);
    pick('provider', 'Groq');
    // A background refresh that carries the SAME stored route (another tab
    // saved something unrelated) must not wipe the half-made choice.
    conn.backend = backend();
    flushSync();
    const provider = document.querySelector('[data-route-provider] .dropdown-trigger');
    expect(provider?.textContent).toContain('Groq');
  });

  test('Aplicar guarda y la cabecera pasa a decir la pareja nueva', async () => {
    const state = backend();
    serve(state);
    postAnswer = backendAfterSave('groq', 'llama-x');
    await render(state);
    pick('provider', 'Groq');
    pick('model', 'llama-x');
    (document.querySelector('[data-route-apply]') as HTMLButtonElement).click();
    await settle();
    const header = document.querySelector('.route-v');
    expect(header?.textContent).toContain('Groq');
    expect(header?.textContent).toContain('llama-x');
  });

  test('si el servidor se niega, el panel dice por qué con palabras', async () => {
    const state = backend();
    serve(state);
    postAnswer = {
      error: 'Proveedor desactivado: actívalo en Ajustes → Proveedores o elige otro (groq).',
    };
    await render(state);
    pick('provider', 'Groq');
    pick('model', 'llama-x');
    (document.querySelector('[data-route-apply]') as HTMLButtonElement).click();
    await settle();
    const msg = document.querySelector('.route-msg');
    expect(msg?.textContent).toContain('desactivado');
    expect(msg?.className).toContain('is-err');
  });

  test('guardar con «Automático» dice quién contesta, no «el que has puesto»', async () => {
    const state = backendWithSwitchedOffRoute();
    serve(state);
    // The save clears the route: the server answers with its automatic choice.
    const cleared = backendWithSwitchedOffRoute();
    (cleared as unknown as Record<string, unknown>).configuredDesignerProviderId = null;
    (cleared as unknown as Record<string, unknown>).configuredDesignerModel = null;
    postAnswer = cleared;
    await render(state);
    pick('provider', 'Automático (el modelo local; si no, el activo)');
    (document.querySelector('[data-route-apply]') as HTMLButtonElement).click();
    await settle();
    const msg = document.querySelector('.route-msg');
    expect(msg?.textContent).toContain('OpenRouter');
    expect(msg?.textContent).not.toContain('el que has puesto');
  });

  test('si tras guardar la que contesta no es la elegida, el mensaje lo dice', async () => {
    const state = backend();
    serve(state);
    // The server took the save but its resolution still fell back: the panel
    // must not claim «the one you picked answers now».
    const fellBack = backendAfterSave('groq', 'llama-x');
    (fellBack as unknown as { routes: { designer: Record<string, unknown> } }).routes.designer = {
      ...designerRoute,
      configuredProviderId: 'groq',
      providerId: 'openrouter',
      providerLabel: 'OpenRouter',
      model: 'thinkingmachines/inkling-2-mini',
    };
    postAnswer = fellBack;
    await render(state);
    pick('provider', 'Groq');
    pick('model', 'llama-x');
    (document.querySelector('[data-route-apply]') as HTMLButtonElement).click();
    await settle();
    const msg = document.querySelector('.route-msg');
    expect(msg?.textContent).toContain('OpenRouter');
    expect(msg?.className).toContain('is-err');
  });
});
