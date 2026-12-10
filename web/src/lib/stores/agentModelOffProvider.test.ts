// Lote 163: the agent's recommended model is not applied to a provider that is
// switched off.
//
// An agent file can name `provider/model`, and the provider may have been
// switched off since. The server keeps the entry (its key and settings) but
// routes nothing to it, so moving the pill there would ask for a pair it
// refuses. The recommendation is kept — it is just not applied.

import { beforeEach, describe, expect, test } from 'bun:test';
// Registers the DOM (`localStorage` and friends) the stores write to.
import '$lib/testing/svelte-client';
import { conn } from '$lib/stores/connection.svelte';
import { applyAgentModelForNewChat } from '$lib/stores/modelSelection.svelte';
import { clearSelectedPair, selectedPair } from '$lib/stores/sessionModel.svelte';
import { app } from '$lib/stores/app.svelte';
import type { BackendState } from '$lib/types';

const SNAPSHOT = {
  activeProviderId: 'home-box',
  activeProviderLabel: 'home-box',
  activeProviderKind: 'llamacpp',
  activeModel: 'qwen4-35b-a3b',
  providers: [
    {
      id: 'home-box',
      label: 'home-box',
      provider: 'llamacpp',
      source: 'local',
      baseUrl: 'http://127.0.0.1:8080/v1',
      configured: true,
      chatSelectable: true,
      activeModel: 'qwen4-35b-a3b',
      models: ['qwen4-35b-a3b', 'qwen4-4b'],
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
      enabled: false,
    },
  ],
} as unknown as BackendState;

let selects: unknown[] = [];

beforeEach(() => {
  selects = [];
  localStorage.clear();
  clearSelectedPair();
  conn.config.mode = 'server';
  conn.config.serverUrl = 'http://localhost:8080';
  conn.backend = SNAPSHOT;
  app.locale = 'es';
  app.activeProjectSlug = 'plan';
  app.projects = [
    {
      slug: 'plan',
      name: 'Plan',
      agents: [
        { slug: 'reader', recommendedModel: 'old-cloud/legacy-chat-9' },
        { slug: 'writer', recommendedModel: 'home-box/qwen4-4b' },
      ],
      // A project the app can walk: `hydrateServerChatSession` reads its
      // sessions, and a fixture without them crashes a later test file that
      // runs in the same worker (lote 167).
      sessions: [],
    },
  ] as never;
  globalThis.fetch = (async (input: RequestInfo | URL, init?: RequestInit) => {
    if (String(input).includes('/api/backend/select')) {
      selects.push(init?.body ? JSON.parse(String(init.body)) : null);
    }
    return new Response(JSON.stringify(SNAPSHOT), {
      status: 200,
      headers: { 'content-type': 'application/json' },
    });
  }) as unknown as typeof fetch;
});

/** The select request plus what the call does after it. */
async function settle(): Promise<void> {
  await new Promise((resolve) => setTimeout(resolve, 0));
}

describe('an agent whose model lives on a switched-off provider', () => {
  test('the pill is not moved there', async () => {
    await applyAgentModelForNewChat('reader');
    await settle();
    expect(selects).toEqual([]);
    // Still the server's default: an off provider is not somewhere to go.
    expect(selectedPair(null)).toEqual({ providerId: 'home-box', model: 'qwen4-35b-a3b' });
  });

  // The guard is about off providers only: an enabled one is still applied.
  // Since step 7 of the per-session model, applying it is the tab's choice and
  // never a `select`: the server's default pair is not touched.
  test('an agent on a provider that is on still moves the pill', async () => {
    await applyAgentModelForNewChat('writer');
    await settle();

    expect(selectedPair(null)).toEqual({ providerId: 'home-box', model: 'qwen4-4b' });
    expect(selects).toEqual([]);
  });
});
