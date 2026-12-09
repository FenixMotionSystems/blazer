// Lote 163: a provider that is off is not offered anywhere.
//
// The server says which ones those are with `enabled: false` on the entry (the
// field is absent on an enabled provider). This mounts the real model modal —
// the one surface that lists providers AND their models — and checks that a
// switched-off provider is not a tab and none of its models are rows.

import { test, expect, describe, beforeEach } from 'bun:test';
import { mount, flushSync, stubFetch, target } from '$lib/testing/svelte-client';
import ModelSelector from './ModelSelector.svelte';
import { conn } from '$lib/stores/connection.svelte';
import { app } from '$lib/stores/app.svelte';
import { modelUi } from '$lib/stores/modelSelection.svelte';
import { modelPrefs } from '$lib/stores/modelFavorites.svelte';
import type { BackendState } from '$lib/types';

function provider(id: string, models: string[], extra: Record<string, unknown> = {}) {
  return {
    id,
    label: id,
    provider: 'openai_compat',
    source: 'cloud' as const,
    baseUrl: `https://${id}.test/v1`,
    configured: true,
    chatSelectable: true,
    activeModel: models[0],
    models,
    ...extra,
  };
}

function backend(providers: ReturnType<typeof provider>[], active: string): BackendState {
  return {
    activeProviderId: active,
    activeProviderLabel: active,
    activeProviderKind: 'openai_compat',
    activeModel: providers.find((p) => p.id === active)?.activeModel ?? '',
    providers,
  } as unknown as BackendState;
}

function openWith(
  providers: ReturnType<typeof provider>[],
  active: string,
  favorites: { provider: string; model: string }[] = [],
): string {
  conn.config.mode = 'server';
  conn.backend = backend(providers, active);
  app.locale = 'es';
  modelPrefs.favorites = favorites;
  modelPrefs.recents = [];
  mount(ModelSelector, { target: target(), props: { tone: 'chat' } });
  flushSync();
  modelUi.focus = 'model';
  modelUi.modalOpen = true;
  flushSync();
  return document.body.innerHTML;
}

describe('the model modal with a provider that is off', () => {
  beforeEach(() => {
    stubFetch();
    modelUi.modalOpen = false;
  });

  const providers = () => [
    provider('home-box', ['qwen4-35b-a3b']),
    provider('old-cloud', ['legacy-chat-9'], { enabled: false }),
    provider('mistral', ['mistral-large-latest']),
  ];

  test('the switched-off provider is not a tab', () => {
    const html = openWith(providers(), 'home-box');
    expect(html).toContain('data-provider-tab="home-box"');
    expect(html).toContain('data-provider-tab="mistral"');
    expect(html).not.toContain('data-provider-tab="old-cloud"');
  });

  // The snapshot that names a switched-off provider as the active one is the
  // one taken right after the switch, before the server's fallback lands. Its
  // models must not be rows even then: nothing can be applied there.
  test('and none of its models are rows, not even as the active provider', () => {
    openWith(providers(), 'old-cloud');
    const rows = Array.from(document.querySelectorAll('[data-model-row]')).map((row) =>
      row.getAttribute('data-model-row'),
    );
    expect(rows).toEqual([]);
    expect(document.body.innerHTML).toContain('data-provider-tab="home-box"');
  });

  // The favourites column is a model list too: a starred model of a provider
  // that is off cannot be applied, so it is not offered either.
  test('a favourite model of a switched-off provider is not offered', () => {
    openWith(providers(), 'home-box', [
      { provider: 'old-cloud', model: 'legacy-chat-9' },
      { provider: 'home-box', model: 'qwen4-35b-a3b' },
    ]);
    const favourites = Array.from(document.querySelectorAll('.prov-tab')).find((tab) =>
      (tab.textContent ?? '').includes('★'),
    ) as HTMLElement | undefined;
    favourites?.click();
    flushSync();
    const html = document.body.innerHTML;
    expect(html).toContain('qwen4-35b-a3b');
    expect(html).not.toContain('legacy-chat-9');
  });
});
