// The model modal against the data a real server sends.
//
// 07-12: the web fell to SvelteKit's «500 Internal Error» with
// `each_key_duplicate` — a keyed `{#each}` got two items with the same key — as
// soon as the model modal (or Ajustes) opened. The modal trusts every list it
// receives: `row.capabilities` is drawn with the capability itself as the key,
// and a provider that announces one twice is enough to take the whole page
// down, because an error inside a keyed each is fatal for the app.
//
// These tests mount the REAL component with the shape of the production
// payload (a local llama.cpp with `servedModels`, per-model overrides and
// context sizes, and two Mistral accounts carrying the same model ids) and
// check that a repeated entry in any of them costs one row, not the screen.

import { test, expect, describe, beforeEach } from 'bun:test';
import { mount, flushSync, stubFetch, target } from '$lib/testing/svelte-client';
import ModelSelector from './ModelSelector.svelte';
import { conn, fetchBackendState } from '$lib/stores/connection.svelte';
import { app } from '$lib/stores/app.svelte';
import { modelUi } from '$lib/stores/modelSelection.svelte';
import { modelPrefs } from '$lib/stores/modelFavorites.svelte';
import type { BackendState } from '$lib/types';

interface ProviderShape {
  id: string;
  label?: string;
  provider?: string;
  models: string[];
  servedModels?: string[];
  modelCapabilities?: Record<string, string[]>;
  modelContextSizes?: Record<string, number>;
  contextSize?: number;
  contextIsDefault?: boolean;
  modelPricing?: Record<string, { input?: number; output?: number }>;
  modelTypes?: Record<string, string>;
  untypedModels?: string[];
  modelMetadataSource?: Record<string, string>;
  modelReasoningEfforts?: Record<string, string>;
  activeModel?: string;
  visionSupported?: boolean;
  baseUrl?: string;
  configured?: boolean;
  chatSelectable?: boolean;
}

/** The production shape, with every list it can repeat repeated on purpose. */
function backend(providers: ProviderShape[], active = providers[0]?.id ?? ''): BackendState {
  return {
    activeProviderId: active,
    activeProviderLabel: active,
    activeProviderKind: 'openai_compat',
    activeModel: providers.find((p) => p.id === active)?.activeModel ?? providers.find((p) => p.id === active)?.models[0] ?? '',
    providers: providers.map((provider) => ({
      source: 'local',
      baseUrl: 'http://127.0.0.1:8080/v1',
      configured: true,
      chatSelectable: true,
      ...provider,
    })),
  } as unknown as BackendState;
}

/** The local provider of the production incident. */
function homeBox(extra: Partial<ProviderShape> = {}): ProviderShape {
  return {
    id: 'home-box',
    label: 'home-box',
    provider: 'llamacpp',
    activeModel: 'qwen4-35b-a3b',
    models: ['qwen4-35b-a3b', 'inkling-2-mini'],
    // llama-server answers /v1/models with both shapes at once; the server
    // flattens them today, and the web must not depend on that.
    servedModels: ['qwen4-35b-a3b', 'qwen4-35b-a3b'],
    modelContextSizes: { 'qwen4-35b-a3b': 262144, 'inkling-2-mini': 131072 },
    modelCapabilities: { 'qwen4-35b-a3b': ['vision', 'vision', 'tools', 'tools'] },
    modelReasoningEfforts: { 'qwen4-35b-a3b': 'medium' },
    modelTypes: { 'qwen4-35b-a3b': 'chat' },
    ...extra,
  };
}

function mistral(id: string): ProviderShape {
  return {
    id,
    label: id,
    provider: 'openai_compat',
    models: ['mistral-large-latest', 'codestral-latest', 'codestral-latest'],
    activeModel: 'mistral-large-latest',
    modelCapabilities: { 'codestral-latest': ['tools', 'tools'] },
  };
}

function openWith(providers: ProviderShape[], active?: string): string {
  conn.config.mode = 'server';
  conn.backend = backend(providers, active ?? providers[0]?.id);
  app.locale = 'es';
  modelPrefs.favorites = [];
  modelPrefs.recents = [];
  const host = target();
  mount(ModelSelector, { target: host, props: { tone: 'chat' } });
  flushSync();
  modelUi.focus = 'model';
  modelUi.modalOpen = true;
  flushSync();
  return document.body.innerHTML;
}

describe('el modal de modelos con datos repetidos del servidor', () => {
  beforeEach(() => {
    stubFetch();
    modelUi.modalOpen = false;
  });

  test('una capacidad que el proveedor anuncia dos veces se pinta una vez', () => {
    const html = openWith([homeBox(), mistral('mistral-1'), mistral('mistral-2')]);
    // `row.capabilities` is the keyed each: two «vision» are two equal keys.
    expect(html).toContain('selector-modal');
    expect(html.match(/data-capability="vision"/g) ?? []).toHaveLength(1);
    expect(html.match(/data-capability="tools"/g) ?? []).toHaveLength(1);
  });

  test('un modelo repetido en la lista del proveedor es una fila', () => {
    const html = openWith([homeBox({ models: ['qwen4-35b-a3b', 'inkling-2-mini', 'qwen4-35b-a3b'] })]);
    expect(html.match(/data-model-row="qwen4-35b-a3b"/g) ?? []).toHaveLength(1);
    expect(html).not.toContain('each_key_duplicate');
  });

  test('un proveedor repetido en /api/backend es una pestaña', () => {
    const html = openWith([homeBox(), homeBox()]);
    expect(html.match(/data-provider-tab="home-box"/g) ?? []).toHaveLength(1);
  });
});

// 08-12: Ember compactó la conversación tras un «hola» porque nadie declaraba su
// ventana y se usaba la del proveedor por defecto, en silencio: 32 768 tokens
// desde la decisión del 10-12 (antes 16 384). El selector lo dice ahora, y el
// aviso sigue a lo que diga el servidor: un proveedor que sí sabe su techo (un
// llama.cpp a 350k) no está «desconocido».
describe('la ventana de contexto que nadie declara', () => {
  beforeEach(() => {
    stubFetch();
    modelUi.modalOpen = false;
  });

  test('el modal avisa y dice cuántos tokens se usan por defecto', () => {
    const html = openWith([
      homeBox({
        modelContextSizes: {},
        modelCapabilities: { 'qwen4-35b-a3b': ['tools'] },
        contextSize: 32768,
        contextIsDefault: true,
      }),
    ]);
    expect(html).toContain('ventana de contexto desconocida');
    expect(html).toContain('32.768 tokens por defecto');
    // La celda de contexto también lo marca, no solo el aviso.
    expect(html).toContain('is-unknown-window');
  });

  test('un techo que el servidor conoce no avisa de nada', () => {
    const html = openWith([
      homeBox({ modelContextSizes: {}, contextSize: 350_000, contextIsDefault: false }),
    ]);
    expect(html).not.toContain('ventana de contexto desconocida');
  });
});

// 08-12: Ember tenía herramientas, razona, audio y vídeo en «sí» en Routing →
// Datos del modelo, y el selector solo pintaba el ojo. La cadena entera: la
// foto que da `/api/backend` después de guardar (el servidor ya compuso
// `modelCapabilities` con lo escrito a mano) y lo que el modal dibuja de ella.
describe('lo que dicen los datos del modelo', () => {
  beforeEach(() => {
    stubFetch();
    modelUi.modalOpen = false;
  });

  test('las capacidades de la foto llegan pintadas al selector', async () => {
    const MODEL = 'meta/muse-ember-1.1:free';
    const answers = ['vision', 'audio', 'video', 'tools', 'reasoning'];
    globalThis.fetch = (async () =>
      new Response(
        JSON.stringify({
          activeProviderId: 'openrouter',
          providers: [
            {
              id: 'openrouter',
              label: 'OpenRouter',
              provider: 'openrouter',
              source: 'cloud',
              baseUrl: 'https://openrouter.test/api/v1',
              models: [MODEL],
              activeModel: MODEL,
              configured: true,
              chatSelectable: true,
              modelCapabilities: { [MODEL]: answers },
            },
          ],
        }),
        { status: 200 },
      )) as unknown as typeof fetch;

    conn.config.mode = 'server';
    await fetchBackendState();
    app.locale = 'es';
    modelPrefs.favorites = [];
    modelPrefs.recents = [];
    const host = target();
    mount(ModelSelector, { target: host, props: { tone: 'chat' } });
    flushSync();
    modelUi.focus = 'model';
    modelUi.modalOpen = true;
    flushSync();

    const html = document.body.innerHTML;
    for (const cap of answers) {
      expect(html).toContain(`data-capability="${cap}"`);
    }
  });
});

// 195: el servidor dice qué ids no describe nadie. Se quedan en la lista de
// chat —esconder uno que probablemente charle es peor— y la fila lo dice en
// vez de presentar la suposición como un hecho. El nombre no manda: un id que
// suena a transcripción sigue estando ahí, porque lo que falta es justo la
// palabra que el nombre finge tener.
describe('el modelo que nadie describe', () => {
  beforeEach(() => {
    stubFetch();
    modelUi.modalOpen = false;
  });

  test('sale en el chat marcado, aunque su nombre suene a otra cosa', () => {
    const html = openWith([
      homeBox({
        models: ['qwen4-35b-a3b', 'acme/whisper-mini'],
        // The endpoint serves it: a row it says it does not serve is another
        // rule, not this one.
        servedModels: ['qwen4-35b-a3b', 'acme/whisper-mini'],
        modelTypes: { 'qwen4-35b-a3b': 'chat' },
        untypedModels: ['acme/whisper-mini'],
      }),
    ]);
    expect(html).toContain('data-model-row="acme/whisper-mini"');
    expect(html).toContain('tipo desconocido');
  });
});
