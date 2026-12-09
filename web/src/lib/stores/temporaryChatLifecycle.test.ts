// Lo que una conversación temporal deja detrás cuando se recarga la página.
//
// Visto el 09-12 en el despliegue: efímera A, recargar, efímera B, cambiar de
// conversación y volver a B — B salía con los mensajes de A delante. La cadena:
// la barra de direcciones seguía nombrando A (`/chat/<A>`), el puente de la
// dirección la daba por conversación abierta y la escribía en
// `blazer_active_chat_id_v1`, el servidor (que sí la guarda, marcada temporal)
// ya no la listaba, y el primer turno de B se fue con el id de A: el servidor
// puso las palabras de hoy debajo del transcript de ayer.
//
// Aquí se fijan las tres reglas que lo cierran: nada de una temporal se nombra
// fuera de la pestaña, un turno temporal no se escribe en un id que la pestaña
// no tiene, y un transcript temporal que nunca fue de esta pestaña no se carga.

import { beforeEach, describe, expect, test } from 'bun:test';
import { stubFetch } from '$lib/testing/svelte-client';
import {
  app,
  ensureActiveChatSessionId,
  forgetChatTheServerDoesNotList,
  hydrateServerChatSession,
  removeChatSession,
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

describe('una efímera nueva tras recargar', () => {
  test('no se escribe en el id que dejó la de antes', () => {
    // La recarga deja la pestaña con el id de A y sin nada de A: ni fila, ni
    // transcript. Es el estado del paso 2 del encargo.
    app.activeChatId = 'temp-de-antes';
    app.incognito = true;
    app.messages = [{ id: 'm-b', role: 'user', content: 'B-uno', timestamp: '19:20' }];

    updateActiveChatSession();

    expect(app.activeChatId).not.toBe('temp-de-antes');
    expect(app.chatMessages['temp-de-antes']).toBeUndefined();
    expect(localStorage.getItem(ACTIVE_KEY)).toBeNull();
    // Y la fila que se enseña es solo de la nueva.
    expect(app.chatSessions.map((entry) => entry.id)).toEqual([app.activeChatId as string]);
  });

  test('el id acuñado por un adjunto tampoco reutiliza el de la recarga', () => {
    // Lo que hace `ChatInput.uploadFiles` antes de subir nada.
    app.activeChatId = 'temp-de-antes';
    app.incognito = true;

    const minted = ensureActiveChatSessionId();

    expect(minted).not.toBe('temp-de-antes');
    expect(app.activeChatId).toBe(minted);
    expect(app.chatMessages['temp-de-antes']).toBeUndefined();
  });

  test('el transcript de la de antes no se carga bajo el id nuevo', () => {
    // `session_loaded` de la temporal de antes: la pestaña no la tiene, así que
    // no la adopta. Es el paso 4 del encargo, sin el empalme.
    hydrateServerChatSession(session('temp-de-antes', true, 2), [
      { id: 'a1', role: 'user', content: 'A-uno', timestamp: '19:10' },
      { id: 'a2', role: 'assistant', content: 'respuesta a A-uno', timestamp: '19:10' },
    ]);

    expect(app.activeChatId).toBeNull();
    expect(app.messages).toEqual([]);
    expect(app.chatMessages['temp-de-antes']).toBeUndefined();
    expect(app.chatSessions.some((entry) => entry.id === 'temp-de-antes')).toBe(false);
    expect(localStorage.getItem(ACTIVE_KEY)).toBeNull();
  });

  test('la temporal que sí es de esta pestaña se navega como siempre', () => {
    app.chatSessions = [session('temp-1', true, 2)];

    hydrateServerChatSession(session('temp-1', true, 2), [
      { id: 'm1', role: 'user', content: 'hola', timestamp: '19:10' },
    ]);

    expect(app.activeChatId).toBe('temp-1');
    expect(app.messages.map((message) => message.content)).toEqual(['hola']);
    expect(app.incognito).toBe(true);
  });

  test('una dirección que ni el servidor lista ni la pestaña tiene deja de nombrarse', () => {
    // El caso de la recarga, cuando la direccion se escribe a mano: la pestaña
    // abre `/chat/<A>`, el servidor responde su lista sin A (es temporal) y la
    // pestaña no la tiene. El id no se queda en la barra esperando un turno.
    app.activeChatId = 'temp-de-antes';

    forgetChatTheServerDoesNotList('temp-de-antes', ['saved-1']);

    expect(app.activeChatId).toBeNull();
    expect(localStorage.getItem(ACTIVE_KEY)).toBeNull();
  });

  test('lo que sí está en la lista o en la pestaña no se toca', () => {
    app.activeChatId = 'saved-1';
    forgetChatTheServerDoesNotList('saved-1', ['saved-1']);
    expect(app.activeChatId).toBe('saved-1');

    app.activeChatId = 'temp-1';
    app.chatSessions = [session('temp-1', true, 2)];
    forgetChatTheServerDoesNotList('temp-1', []);
    expect(app.activeChatId).toBe('temp-1');
  });
});

describe('el botón de Incógnito', () => {
  test('borrar la conversación que estaba respondiendo deja el chat nuevo limpio', () => {
    // Lo que dejaba el botón fuera de un chat nuevo vacío (08-12): borrar la
    // conversación que estaba respondiendo. `closeActiveChat` vaciaba la
    // pantalla pero no el turno, así que `isGenerating` se quedaba encendido
    // para siempre —ni `done` ni `error` llegan por una sesión borrada— y el
    // «Nueva conversación» salía sin Incógnito (y con un botón de parar que no
    // paraba nada).
    app.chatSessions = [session('saved-1', false, 2)];
    app.activeChatId = 'saved-1';
    app.messages = [
      { id: 'm1', role: 'user', content: 'hola', timestamp: '19:09' },
      { id: 'm2', role: 'assistant', content: '', timestamp: '19:09', done: false },
    ];
    app.isGenerating = true;
    app.generatingSessions.add('saved-1');
    app.compactingSessions.add('saved-1');

    removeChatSession('saved-1');

    expect(app.activeChatId).toBeNull();
    expect(app.messages).toEqual([]);
    expect(app.isGenerating).toBe(false);
    expect(app.generatingSessions.has('saved-1')).toBe(false);
    expect(app.compactingSessions.has('saved-1')).toBe(false);
    expect(
      incognitoAvailable({
        activeChatId: app.activeChatId,
        messageCount: app.messages.length,
        isGenerating: app.isGenerating,
        sessions: app.chatSessions,
      }),
    ).toBe(true);
  });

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
