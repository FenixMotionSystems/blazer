// La web elige modelo para el chat, no para el servidor. `routes.json` guarda
// el par por defecto y solo lo mueve quien lo cambia a propósito; abrir una
// conversación o elegir un modelo en ella es cosa de esa sesión, y el par viaja
// en cada mensaje (diseño `2026-11-14-modelo-por-sesion`, paso 7).

import { beforeEach, describe, expect, test } from 'bun:test';
import { stubFetch } from '$lib/testing/svelte-client';
import { app } from '$lib/stores/app.svelte';
import { conn } from '$lib/stores/connection.svelte';
import {
  applyModelSelection,
  applyProviderSelection,
  restoreSessionModel,
} from '$lib/stores/modelSelection.svelte';
import {
  clearSelectedPair,
  rememberSessionPairFor,
  selectedPair,
} from '$lib/stores/sessionModel.svelte';
import type { BackendState } from '$lib/types';

const SNAPSHOT = {
  activeProviderId: 'local',
  activeProviderLabel: 'Local',
  activeModel: 'ornith',
  allowOutboundApi: true,
  providers: [
    { id: 'local', label: 'Local', models: ['ornith', 'mimo'], activeModel: 'ornith' },
    { id: 'openrouter', label: 'OpenRouter', models: ['ember'], activeModel: 'ember' },
  ],
} as unknown as BackendState;

let calls: string[] = [];

/** Un servidor falso que apunta cada petición y contesta la foto de siempre. */
function recordFetch(): void {
  calls = [];
  globalThis.fetch = (async (input: RequestInfo | URL, init?: RequestInit) => {
    calls.push(`${init?.method ?? 'GET'} ${String(input)}`);
    return new Response(JSON.stringify(SNAPSHOT), { status: 200 });
  }) as unknown as typeof fetch;
}

function writesToTheDefaultPair(): string[] {
  return calls.filter(
    (call) => call.includes('/api/backend/select') || call.includes('/api/backend/default'),
  );
}

beforeEach(() => {
  stubFetch();
  localStorage.clear();
  calls = [];
  clearSelectedPair();
  conn.config.mode = 'server';
  conn.config.serverUrl = '';
  conn.backend = SNAPSHOT;
  app.activeChatId = null;
});

describe('la web no mueve el par por defecto del servidor', () => {
  test('abrir un chat con un modelo recordado no llama a select', async () => {
    rememberSessionPairFor('una-sesion', { providerId: 'openrouter', model: 'ember' });
    recordFetch();

    await restoreSessionModel('una-sesion');

    expect(writesToTheDefaultPair()).toEqual([]);
    expect(selectedPair('una-sesion')).toEqual({ providerId: 'openrouter', model: 'ember' });
  });

  test('elegir modelo en un chat no llama a select y el par queda en la sesión', async () => {
    app.activeChatId = 'otra-sesion';
    recordFetch();

    await applyModelSelection('mimo', 'local');

    expect(writesToTheDefaultPair()).toEqual([]);
    expect(selectedPair('otra-sesion')).toEqual({ providerId: 'local', model: 'mimo' });
  });

  test('un chat sin modelo propio usa el par por defecto que publica el servidor', () => {
    clearSelectedPair();

    expect(selectedPair('sin-recuerdo')).toEqual({ providerId: 'local', model: 'ornith' });
  });

  test('elegir otro modelo en un chat con recuerdo pisa el recordado', async () => {
    rememberSessionPairFor('cuarta-sesion', { providerId: 'local', model: 'ornith' });
    app.activeChatId = 'cuarta-sesion';
    await restoreSessionModel('cuarta-sesion');
    recordFetch();

    await applyModelSelection('mimo', 'local');

    // The pick just made, not the one the session had remembered before it.
    expect(selectedPair('cuarta-sesion')).toEqual({ providerId: 'local', model: 'mimo' });
    expect(writesToTheDefaultPair()).toEqual([]);
  });

  test('/provider cambia el proveedor del chat sin llamar a select', async () => {
    app.activeChatId = 'tercera-sesion';
    recordFetch();

    await applyProviderSelection('openrouter');

    expect(writesToTheDefaultPair()).toEqual([]);
    // OpenRouter no sirve «ornith», así que entra su propio modelo.
    expect(selectedPair('tercera-sesion')).toEqual({ providerId: 'openrouter', model: 'ember' });
  });
});
