// Lo que una conversación temporal deja detrás cuando se recarga la página.
//
// Visto el 09-12 en el despliegue: efímera A, recargar, efímera B, cambiar de
// conversación y volver a B — B salía con los mensajes de A delante. La primera
// mitad de la cadena es esta: la barra de direcciones seguía nombrando A
// (`/chat/<A>`), el puente de la dirección la daba por conversación abierta y la
// escribía en `blazer_active_chat_id_v1`, y el id de A sobrevivía a la
// conversación. Una temporal no se nombra en ninguna parte fuera de la pestaña.

import { beforeEach, describe, expect, test } from 'bun:test';
import { stubFetch } from '$lib/testing/svelte-client';
import {
  app,
  ensureActiveChatSessionId,
  startNewChat,
  updateActiveChatSession,
} from '$lib/stores/app.svelte';
import { chatIdOutsideTheTab, incognitoAvailable } from '$lib/temporaryChatResume';
import type { ChatSession } from '$lib/types';

const ACTIVE_KEY = 'blazer_active_chat_id_v1';
const TEMPORARY_KEY = 'blazer_active_temporary_chat_v1';

const session = (id: string, ephemeral: boolean, messageCount = 1): ChatSession => ({
  id,
  title: id,
  preview: id,
  lastAt: new Date().toISOString(),
  ephemeral,
  messageCount,
});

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
  test('una temporal no se guarda ni en la ranura activa ni en la suya', () => {
    const temporaryRow = [{ id: 'temp-1', ephemeral: true }];
    // Las dos señales dicen lo mismo: ni un id en la ranura activa, ni el id
    // en el historial.
    expect(
      chatIdOutsideTheTab({ activeChatId: 'temp-1', incognito: true, sessions: temporaryRow }),
    ).toBeNull();

    // Y cuando discrepan manda la sesión: el flag de Incógnito es lo que pinta
    // el compositor, no lo que la conversación es.
    expect(
      chatIdOutsideTheTab({ activeChatId: 'temp-1', incognito: false, sessions: temporaryRow }),
    ).toBeNull();

    // Una conversación normal sí se guarda como activa.
    expect(
      chatIdOutsideTheTab({ activeChatId: 'saved-1', incognito: false, sessions: temporaryRow }),
    ).toBe('saved-1');
    expect(
      chatIdOutsideTheTab({ activeChatId: null, incognito: false, sessions: [] }),
    ).toBeNull();
  });

  test('una fila temporal con el flag apagado no se escribe en la ranura activa', () => {
    // El estado exacto que dejaba el fallo del 08-12: la sesión está marcada
    // temporal, pero `app.incognito` se quedó en falso.
    app.chatSessions = [session('temp-1', true, 0)];
    app.activeChatId = 'temp-1';
    app.incognito = false;
    app.messages = [{ id: 'm1', role: 'user', content: 'hola?', timestamp: '19:09' }];

    updateActiveChatSession();

    expect(localStorage.getItem(ACTIVE_KEY)).toBeNull();
    // Y la ranura que usaba la compilación anterior no se vuelve a escribir.
    expect(localStorage.getItem(TEMPORARY_KEY)).toBeNull();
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
