// Lote 163: the chip's short model menu is a picker too.
//
// It offers the starred models (or the recent ones) without opening the whole
// modal, and a starred model can point at a provider that has since been
// switched off. Offering it would send the next turn to a provider the server
// no longer routes to, so it is not in the menu.

import { test, expect, describe, beforeEach } from 'bun:test';
import { mount, flushSync, stubFetch, target } from '$lib/testing/svelte-client';
import ModelChip from './ModelChip.svelte';
import { conn } from '$lib/stores/connection.svelte';
import { app } from '$lib/stores/app.svelte';
import { modelUi } from '$lib/stores/modelSelection.svelte';
import { modelPrefs } from '$lib/stores/modelFavorites.svelte';
import type { BackendState } from '$lib/types';

function backend(): BackendState {
  return {
    activeProviderId: 'home-box',
    activeProviderLabel: 'home-box',
    activeProviderKind: 'openai_compat',
    activeModel: 'qwen4-35b-a3b',
    providers: [
      {
        id: 'home-box',
        label: 'home-box',
        provider: 'openai_compat',
        source: 'local',
        baseUrl: 'http://127.0.0.1:8080/v1',
        configured: true,
        chatSelectable: true,
        activeModel: 'qwen4-35b-a3b',
        models: ['qwen4-35b-a3b'],
      },
      {
        id: 'old-cloud',
        label: 'old-cloud',
        provider: 'openai_compat',
        source: 'cloud',
        baseUrl: 'https://old-cloud.test/v1',
        configured: true,
        chatSelectable: true,
        activeModel: 'legacy-chat-9',
        models: ['legacy-chat-9'],
        // Switched off: the server keeps the entry but takes it out of every route.
        enabled: false,
      },
    ],
  } as unknown as BackendState;
}

/** The model names the chip's menu offers, opening it like a person would. */
function offered(): string[] {
  conn.config.mode = 'server';
  conn.backend = backend();
  app.locale = 'es';
  modelPrefs.favorites = [
    { provider: 'old-cloud', model: 'legacy-chat-9' },
    { provider: 'home-box', model: 'qwen4-35b-a3b' },
  ];
  modelPrefs.recents = [];
  modelUi.modalOpen = false;
  mount(ModelChip, { target: target(), props: {} });
  flushSync();
  (document.querySelector('.chip-model') as HTMLElement | null)?.click();
  flushSync();
  return Array.from(document.querySelectorAll('.pop .opt .name')).map(
    (name) => name.textContent?.trim() ?? '',
  );
}

describe('the chip menu with a provider that is off', () => {
  beforeEach(() => {
    stubFetch();
  });

  test('a starred model of a switched-off provider is not offered', () => {
    const names = offered();
    expect(names).toContain('qwen4-35b-a3b');
    expect(names).not.toContain('legacy-chat-9');
  });
});
