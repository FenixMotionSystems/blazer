// Lote 192: abrir el mismo chat en «otra pestaña» —sin nada en el navegador—
// tiene que enseñar el modelo y el modo con los que se dejó allí. Lo que el
// servidor guardó con la conversación manda; lo que el navegador recuerda es
// solo la caché que contesta antes, o cuando el servidor no sabe nada.

import { beforeEach, describe, expect, test } from 'bun:test';
import { stubFetch } from '$lib/testing/svelte-client';
import { app, startNewChat } from '$lib/stores/app.svelte';
import { conn } from '$lib/stores/connection.svelte';
import {
  fetchSessionPrefs,
  saveSessionPrefs,
  setChatModeForChat,
} from '$lib/stores/sessionPrefs.svelte';
import { restoreSessionPrefs } from '$lib/stores/modelSelection.svelte';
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
let bodies: unknown[] = [];

/** Un servidor falso que apunta cada petición a `/prefs` y contesta lo que se
 *  le diga. */
function serverAnswers(prefs: Record<string, unknown> | number): void {
  calls = [];
  bodies = [];
  globalThis.fetch = (async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = String(input);
    calls.push(`${init?.method ?? 'GET'} ${url}`);
    if (init?.body) bodies.push(JSON.parse(String(init.body)));
    if (url.includes('/prefs')) {
      if (typeof prefs === 'number') return new Response('{}', { status: prefs });
      return new Response(JSON.stringify(prefs), { status: 200 });
    }
    return new Response(JSON.stringify(SNAPSHOT), { status: 200 });
  }) as unknown as typeof fetch;
}

beforeEach(() => {
  stubFetch();
  localStorage.clear();
  calls = [];
  bodies = [];
  clearSelectedPair();
  conn.config.mode = 'server';
  conn.config.serverUrl = 'http://localhost:8097';
  conn.backend = SNAPSHOT;
  app.activeChatId = null;
  app.chatMode = 'auto';
});

describe('el modelo y el modo de cada conversación, en el servidor', () => {
  test('una pestaña limpia abre el chat con el modelo y el modo que guardó el servidor', async () => {
    // Nada en este navegador: ni el par de la sesión ni un modo elegido antes.
    expect(selectedPair('chat-1')).toEqual({ providerId: 'local', model: 'ornith' });
    app.chatMode = 'auto';
    serverAnswers({ providerId: 'openrouter', model: 'ember', mode: 'plan' });

    await restoreSessionPrefs('chat-1');

    expect(selectedPair('chat-1')).toEqual({ providerId: 'openrouter', model: 'ember' });
    expect(String(app.chatMode)).toBe('plan');
    expect(calls).toEqual(['GET http://localhost:8097/api/sessions/chat-1/prefs']);
  });

  test('el servidor manda sobre la caché del navegador', async () => {
    rememberSessionPairFor('chat-2', { providerId: 'local', model: 'ornith' });
    serverAnswers({ providerId: 'openrouter', model: 'ember', mode: 'ask' });

    await restoreSessionPrefs('chat-2');

    expect(selectedPair('chat-2')).toEqual({ providerId: 'openrouter', model: 'ember' });
    expect(String(app.chatMode)).toBe('ask');
  });

  test('un servidor que no conoce el chat deja la caché donde estaba', async () => {
    rememberSessionPairFor('chat-3', { providerId: 'local', model: 'mimo' });
    serverAnswers(404);

    await restoreSessionPrefs('chat-3');

    expect(selectedPair('chat-3')).toEqual({ providerId: 'local', model: 'mimo' });
    expect(String(app.chatMode)).toBe('auto');
  });

  test('un modo que la web no ofrece no se pone', async () => {
    serverAnswers({ providerId: 'local', model: 'mimo', mode: 'yolo' });

    await restoreSessionPrefs('chat-4');

    expect(String(app.chatMode)).toBe('auto');
    expect(selectedPair('chat-4')).toEqual({ providerId: 'local', model: 'mimo' });
  });

  test('elegir modelo lo escribe en la conversación, no solo en el navegador', async () => {
    app.activeChatId = 'chat-5';
    serverAnswers({});

    await saveSessionPrefs('chat-5', { providerId: 'openrouter', model: 'ember' });

    expect(calls).toEqual(['POST http://localhost:8097/api/sessions/chat-5/prefs']);
    expect(bodies).toEqual([{ providerId: 'openrouter', model: 'ember' }]);
  });

  test('cambiar el modo de este chat lo guarda con el chat', async () => {
    app.activeChatId = 'chat-6';
    serverAnswers({});

    setChatModeForChat('ask');

    expect(String(app.chatMode)).toBe('ask');
    // The write is fired and forgotten: the chip moves now, the server follows.
    await Promise.resolve();
    await Promise.resolve();
    expect(calls).toEqual(['POST http://localhost:8097/api/sessions/chat-6/prefs']);
    expect(bodies).toEqual([{ mode: 'ask' }]);
  });

  test('un chat nuevo no escribe nada: no hay conversación a la que pertenecer', async () => {
    app.activeChatId = null;
    serverAnswers({});

    setChatModeForChat('plan');

    await Promise.resolve();
    expect(calls).toEqual([]);
  });

  test('una conversación temporal no se guarda en el servidor', async () => {
    app.activeChatId = 'chat-incognito';
    app.incognito = true;
    serverAnswers({});

    await saveSessionPrefs('chat-incognito', { mode: 'ask' });

    expect(calls).toEqual([]);
    app.incognito = false;
  });

  test('el servidor que falla no rompe el chat', async () => {
    globalThis.fetch = (async () => {
      throw new Error('sin red');
    }) as unknown as typeof fetch;

    expect(await fetchSessionPrefs('chat-7')).toBeNull();
    await expect(saveSessionPrefs('chat-7', { mode: 'ask' })).resolves.toBeUndefined();
  });

  /* 11-12-2026 (10.1): una conversación nueva arranca en `auto` y no hereda el
     modo de la anterior ni el último que se eligió en esta pestaña. La pestaña
     lo recordaba en `blazer.chatMode` y el chat nuevo nacía con él. */
  test('un chat nuevo empieza en auto aunque el anterior estuviera en plan', () => {
    app.chatMode = 'plan';
    app.activeChatId = 'chat-anterior';

    startNewChat();

    expect(String(app.chatMode)).toBe('auto');
    expect(localStorage.getItem('blazer.chatMode')).toBeNull();
  });

  /* Y el modo elegido se guarda con la conversación, no con la pestaña: quien
     abra otro chat no lo hereda. */
  test('elegir el modo no lo deja apuntado para el siguiente chat', async () => {
    app.activeChatId = 'chat-8';
    serverAnswers({});

    setChatModeForChat('plan');
    await Promise.resolve();
    await Promise.resolve();

    expect(localStorage.getItem('blazer.chatMode')).toBeNull();
    startNewChat();
    expect(String(app.chatMode)).toBe('auto');
  });

  /* Un chat guardado sin modo —de antes de que se guardara— se abre en el modo
     de fábrica, no en el que tuviera la pestaña. */
  test('un chat guardado sin modo se abre en auto', async () => {
    app.chatMode = 'ask';
    serverAnswers({ providerId: 'local', model: 'mimo' });

    await restoreSessionPrefs('chat-9');

    expect(String(app.chatMode)).toBe('auto');
  });
});

/* Decisión del 13-12 (tanda A4): «perfil siempre overridea… hay una jerarquía
   de mando». Lo que la conversación guardó sigue siendo suyo, pero el modo del
   perfil del agente es con el que el servidor corre el turno — así que es el
   que el chip enseña. */
describe('el modo del perfil del agente manda sobre el que guardó el chat', () => {
  test('el chip enseña el del perfil, no el guardado', async () => {
    app.chatMode = 'auto';
    app.chatSessions = [
      { id: 'chat-agente', title: 'x', preview: '', lastAt: '', mode: 'auto', projectSlug: 'larp', agentSlug: 'revisor' } as never,
    ];
    app.projects = [
      {
        slug: 'larp',
        name: 'Larp',
        hasAgent: true,
        agentName: 'revisor',
        agentCount: 1,
        agents: [{ slug: 'revisor', name: 'revisor', description: '', permissionMode: 'ask' }],
        sessions: [],
      } as never,
    ];
    app.activeProjectSlug = 'larp';
    serverAnswers({ mode: 'plan' });

    await restoreSessionPrefs('chat-agente');

    // Lo guardado con el chat sigue ahí…
    expect(String(app.chatMode)).toBe('plan');
    // …y lo que manda, y el chip pinta, es el perfil.
    expect(app.agentChatMode).toBe('ask');
  });

  test('sin modo en el perfil, el chip vuelve a ser de la persona', async () => {
    app.chatSessions = [
      { id: 'chat-libre', title: 'x', preview: '', lastAt: '', mode: 'auto', projectSlug: 'larp', agentSlug: 'constructor' } as never,
    ];
    app.projects = [
      {
        slug: 'larp',
        name: 'Larp',
        hasAgent: true,
        agentName: 'constructor',
        agentCount: 1,
        agents: [{ slug: 'constructor', name: 'constructor', description: '', permissionMode: 'default' }],
        sessions: [],
      } as never,
    ];
    app.activeProjectSlug = 'larp';
    serverAnswers({ mode: 'auto' });

    await restoreSessionPrefs('chat-libre');

    expect(app.agentChatMode).toBeNull();
    expect(String(app.chatMode)).toBe('auto');
  });
});
