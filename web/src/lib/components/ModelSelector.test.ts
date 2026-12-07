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
import { conn } from '$lib/stores/connection.svelte';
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
  modelPricing?: Record<string, { input?: number; output?: number }>;
  modelTypes?: Record<string, string>;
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
