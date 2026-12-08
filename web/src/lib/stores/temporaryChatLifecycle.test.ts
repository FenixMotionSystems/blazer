// La conversación temporal no se pega a lo que viene después.
//
// Visto el 08-12 con Ember, en una pestaña: tras la temporal, «Nuevo chat» +
// audio + mensaje creaban una sesión normal — y la temporal seguía recibiendo
// cosas, además de perder su botón de Incógnito. Aquí se fijan las dos mitades:
// lo que la página recuerda de una conversación temporal y cuándo se ofrece el
// botón.

import { beforeEach, describe, expect, test } from 'bun:test';
import { stubFetch } from '$lib/testing/svelte-client';
import { app, ensureActiveChatSessionId, startNewChat, updateActiveChatSession } from '$lib/stores/app.svelte';
import { activeChatMemory, incognitoAvailable } from '$lib/temporaryChatResume';

const ACTIVE_KEY = 'blazer_active_chat_id_v1';
const TEMPORARY_KEY = 'blazer_active_temporary_chat_v1';

beforeEach(() => {
  stubFetch();
  localStorage.clear();
  app.locale = 'es';
  app.activeChatId = null;
  app.messages = [];
  app.chatMessages = {};
  app.chatSessions = [];
  app.isGenerating = false;
  app.generatingSessions = new Set();
  app.incognito = false;
});

describe('lo que se recuerda de la conversación abierta', () => {
  test('una temporal no se guarda como la conversación activa', () => {
    // Las dos señales dicen lo mismo: ni un id en la ranura activa, ni el id
    // en el historial.
    expect(
      activeChatMemory({ activeChatId: 'temp-1', incognito: true, ephemeralSessionIds: ['temp-1'] }),
    ).toEqual({ activeChatId: null, temporaryChatId: 'temp-1' });

    // Y cuando discrepan manda la sesión: el flag de Incógnito es lo que pinta
    // el compositor, no lo que la conversación es. Esta es la mitad que dejaba
    // una temporal guardada como activa y, al recargar, un chat sin botón.
    expect(
      activeChatMemory({ activeChatId: 'temp-1', incognito: false, ephemeralSessionIds: ['temp-1'] }),
    ).toEqual({ activeChatId: null, temporaryChatId: 'temp-1' });

    // Una conversación normal sí se guarda como activa, y olvida la temporal.
    expect(
      activeChatMemory({ activeChatId: 'saved-1', incognito: false, ephemeralSessionIds: ['temp-1'] }),
    ).toEqual({ activeChatId: 'saved-1', temporaryChatId: null });
    expect(
      activeChatMemory({ activeChatId: null, incognito: false, ephemeralSessionIds: [] }),
    ).toEqual({ activeChatId: null, temporaryChatId: null });
  });

  test('una fila temporal con el flag apagado no se escribe en la ranura activa', () => {
    // El estado exacto que dejaba el fallo: la sesión está marcada temporal,
    // pero `app.incognito` se quedó en falso.
    app.chatSessions = [
      { id: 'temp-1', title: 'hola?', preview: 'hola', lastAt: new Date().toISOString(), ephemeral: true },
    ];
    app.activeChatId = 'temp-1';
    app.incognito = false;
    app.messages = [{ id: 'm1', role: 'user', content: 'hola?', timestamp: '19:09' }];

    updateActiveChatSession();

    expect(localStorage.getItem(ACTIVE_KEY)).toBeNull();
    expect(localStorage.getItem(TEMPORARY_KEY)).toBe('temp-1');
  });
});

describe('el botón de Incógnito', () => {
  test('sigue ahí cuando el chat nuevo ya tiene id por un adjunto', () => {
    startNewChat();
    // Lo que hace `ChatInput.uploadFiles` al adjuntar un audio.
    ensureActiveChatSessionId();

    expect(app.activeChatId).not.toBeNull();
    expect(
      incognitoAvailable({
        activeChatId: app.activeChatId,
        messageCount: app.messages.length,
        isGenerating: app.isGenerating,
        sessions: app.chatSessions,
      }),
    ).toBe(true);
  });

  test('se retira en cuanto hay un mensaje, un turno o una conversación guardada', () => {
    const state = {
      activeChatId: 'saved-1',
      messageCount: 0,
      isGenerating: false,
      sessions: [{ id: 'saved-1', messageCount: 4 }],
    };
    expect(incognitoAvailable(state)).toBe(false);
    expect(incognitoAvailable({ ...state, messageCount: 1 })).toBe(false);
    expect(incognitoAvailable({ ...state, isGenerating: true })).toBe(false);
    // Un id que ninguna conversación guardada respalda es un chat nuevo: es el
    // estado en que una recarga deja la pestaña.
    expect(incognitoAvailable({ ...state, sessions: [] })).toBe(true);
    // Y la fila que deja un adjunto antes del primer mensaje tampoco es una
    // conversación guardada.
    expect(
      incognitoAvailable({ ...state, sessions: [{ id: 'saved-1', messageCount: 0 }] }),
    ).toBe(true);
    // Un chat vacío, sin id, es el caso de siempre.
    expect(
      incognitoAvailable({ activeChatId: null, messageCount: 0, isGenerating: false, sessions: [] }),
    ).toBe(true);
  });
});
