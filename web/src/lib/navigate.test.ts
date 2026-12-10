// Ir a un sitio: lo que la dirección pide se le hace a la app.
//
// El puente de `+layout.svelte` (URL → app) llama a `applyView`; las pantallas
// que navegan llaman a `openConversation` / `openSettings`. Probado aquí con los
// stores de verdad, sin navegador ni servidor: lo que se fija es que la vista
// que dice una dirección es la que queda abierta.

import { beforeEach, describe, expect, test } from 'bun:test';
import { stubFetch } from '$lib/testing/svelte-client';
import { app } from '$lib/stores/app.svelte';
import { conn } from '$lib/stores/connection.svelte';
import type { ChatMessage } from '$lib/types';
import { applyView, openConversation, openSettings } from './navigate';
import { parseRoute } from './routes';
import { lastSettingsSection, rememberSettingsSection } from './settingsSectionMemory';

function message(text: string): ChatMessage {
  return { id: text, role: 'user', content: text, timestamp: '10:00' };
}

/** Sin enchufe: estas pruebas son de la vista, no del socket. */
class DeadSocket {
  static readonly OPEN = 1;
  readyState = 0;
  send(): void {}
  close(): void {}
  addEventListener(): void {}
  removeEventListener(): void {}
}

beforeEach(() => {
  stubFetch();
  globalThis.WebSocket = DeadSocket as unknown as typeof WebSocket;
  app.locale = 'es';
  conn.config.mode = 'direct';
  app.mode = 'chat';
  app.activeChatId = null;
  app.activeRemoteId = null;
  app.activeJobId = null;
  app.modal = null;
  app.messages = [];
  app.chatMessages = {};
  app.chatSessions = [];
  app.isGenerating = false;
  app.generatingSessions = new Set();
  rememberSettingsSection('connection');
});

describe('de la dirección a la vista', () => {
  test('/chat/<id> abre esa conversación', () => {
    applyView(parseRoute('/chat/abc'));
    expect(app.mode).toBe('chat');
    expect(app.activeChatId).toBe('abc');
    expect(app.activeRemoteId).toBeNull();
  });

  test('/chat abre una conversación nueva', () => {
    app.activeChatId = 'vieja';
    applyView(parseRoute('/chat'));
    expect(app.mode).toBe('chat');
    expect(app.activeChatId).toBeNull();
  });

  test('/coder/<id> abre ese trabajo', () => {
    applyView(parseRoute('/coder/job-7'));
    expect(app.mode).toBe('coder');
    expect(app.activeJobId).toBe('job-7');
    expect(app.activeRemoteId).toBeNull();
  });

  test('/coder/remote/<id> abre la sesión del ordenador', () => {
    applyView(parseRoute('/coder/remote/r-1'));
    expect(app.mode).toBe('coder');
    expect(app.activeRemoteId).toBe('r-1');
  });

  test('/coder es la página de inicio del Coder', () => {
    // La pestaña del coder abre el formulario de un trabajo nuevo, no el
    // trabajo que hubiera delante ni el más nuevo de la lista (09-12): esos
    // se abren a mano, o por su dirección (`/coder/<id>`).
    app.activeJobId = 'job-3';
    applyView(parseRoute('/coder'));
    expect(app.mode).toBe('coder');
    expect(app.activeJobId).toBeNull();
    expect(app.activeRemoteId).toBeNull();
  });

  test('/ajustes/<sección> abre Ajustes en esa sección', () => {
    applyView(parseRoute('/ajustes/capabilities'));
    expect(app.modal).toEqual({ type: 'settings', section: 'capabilities' });
    expect(app.mode).toBe('chat');
  });

  test('/ajustes abre la sección que se estaba mirando', () => {
    rememberSettingsSection('mcp');
    applyView(parseRoute('/ajustes'));
    expect(app.modal).toEqual({ type: 'settings', section: 'mcp' });
  });

  test('irse de Ajustes lo cierra', () => {
    app.modal = { type: 'settings', section: 'memory' };
    applyView(parseRoute('/chat/abc'));
    expect(app.modal).toBeNull();
  });

  test('un diálogo que no es Ajustes no se cierra por la dirección', () => {
    // Confirmar un borrado no es una vista: la dirección no lo abre ni lo tapa.
    app.modal = { type: 'confirm', message: '¿Seguro?', onConfirm: () => {} };
    applyView(parseRoute('/chat/abc'));
    expect(app.modal?.type).toBe('confirm');
  });

  test('la raíz no cambia nada: enseña el chat que ya había', () => {
    app.activeChatId = 'abc';
    applyView(parseRoute('/'));
    expect(app.activeChatId).toBe('abc');
  });
});

describe('abrir una conversación', () => {
  test('en modo directo la vista cambia en el acto', () => {
    app.chatMessages = { abc: [message('hola')] };
    openConversation('abc');
    expect(app.activeChatId).toBe('abc');
    expect(app.messages.map((entry) => entry.content)).toEqual(['hola']);
  });

  test('con servidor la vista se queda con la conversación antes de que llegue', () => {
    // El transcript llega con `session_loaded`; la pestaña y la dirección ya
    // nombran la conversación, que es lo que hace que recargar vuelva a ella.
    conn.config.mode = 'server';
    app.chatMessages = { 'srv-1': [message('guardado')] };
    openConversation('srv-1');
    expect(app.activeChatId).toBe('srv-1');
    expect(app.messages.map((entry) => entry.content)).toEqual(['guardado']);
  });

  test('con servidor, la conversación que se deja no pierde lo que estaba escribiendo', () => {
    conn.config.mode = 'server';
    app.activeChatId = 'a';
    app.messages = [message('a medias')];
    app.isGenerating = true;
    openConversation('b');
    expect(app.activeChatId).toBe('b');
    expect(app.chatMessages.a.map((entry) => entry.content)).toEqual(['a medias']);
    expect(app.generatingSessions.has('a')).toBe(true);
    expect(app.isGenerating).toBe(false);
  });

  test('un id vacío no navega a ninguna parte', () => {
    app.activeChatId = 'abc';
    openConversation('   ');
    expect(app.activeChatId).toBe('abc');
  });
});

describe('abrir Ajustes', () => {
  test('sin sección, la última que se miró', () => {
    rememberSettingsSection('providers');
    openSettings();
    expect(app.modal).toEqual({ type: 'settings', section: 'providers' });
  });

  test('una sección pedida manda y se recuerda', () => {
    openSettings('costs');
    expect(app.modal).toEqual({ type: 'settings', section: 'costs' });
    expect(lastSettingsSection()).toBe('costs');
  });
});
