// Encargo 267: el panel «En cola» rediseñado. Cabecera plegable con el motivo
// de la espera, una fila por mensaje con enviar ahora / editar / borrar, y una
// edición que ni pierde el mensaje al cancelar ni lo deja salir a medias.
// Lo que cada botón manda al servidor se comprueba con un socket que graba.

import { afterEach, beforeEach, describe, expect, test } from 'bun:test';
import { flushSync, mount, stubFetch, target, unmount } from '$lib/testing/svelte-client';
import QueuedMessages from './QueuedMessages.svelte';
import { app } from '$lib/stores/app.svelte';
import { conn } from '$lib/stores/connection.svelte';
import { connectWs, disconnectWs, stopGeneration } from '$lib/stores/ws.svelte';
import type { QueuedMessage } from '$lib/messageQueue';

/** A socket that records what the store writes, and never answers. */
class RecordingSocket {
  static readonly OPEN = 1;
  static readonly CONNECTING = 0;
  static opened: RecordingSocket[] = [];
  readyState = RecordingSocket.OPEN;
  sent: string[] = [];
  onopen: (() => void) | null = null;
  onmessage: ((event: { data: string }) => void) | null = null;
  onclose: (() => void) | null = null;
  onerror: (() => void) | null = null;
  constructor(public url: string) {
    RecordingSocket.opened.push(this);
  }
  send(frame: string): void {
    this.sent.push(frame);
  }
  close(): void {}
  addEventListener(): void {}
  removeEventListener(): void {}
}

function item(id: string, content: string, extra: Partial<QueuedMessage> = {}): QueuedMessage {
  return { id, content, attachments: [], delivery: 'queue', timestamp: '2026-12-20T10:00:00Z', ...extra };
}

let card: any = null;
let seq = 0;
// bun runs every file in one process: what this one changes goes back.
const realWebSocket = globalThis.WebSocket;
const realMode = conn.config.mode;
const realLocale = app.locale;

function show(): HTMLElement {
  const el = target();
  card = mount(QueuedMessages, { target: el });
  flushSync();
  return el;
}

function frames(): Record<string, unknown>[] {
  const socket = RecordingSocket.opened[RecordingSocket.opened.length - 1];
  return (socket?.sent ?? []).map((raw) => JSON.parse(raw) as Record<string, unknown>);
}

function click(el: HTMLElement, selector: string): void {
  const button = el.querySelector(selector) as HTMLButtonElement | null;
  expect(button).not.toBeNull();
  button!.click();
  flushSync();
}

function type(textarea: HTMLTextAreaElement, value: string): void {
  textarea.value = value;
  textarea.dispatchEvent(new Event('input', { bubbles: true }));
  flushSync();
}

beforeEach(() => {
  globalThis.WebSocket = RecordingSocket as unknown as typeof WebSocket;
  RecordingSocket.opened = [];
  stubFetch();
  localStorage.clear();
  conn.config.mode = 'server';
  app.locale = 'es';
  // A fresh session id per test: the stopped mark the store keeps is
  // module-level and must not leak from one test into the next.
  app.activeChatId = `s${++seq}`;
  app.isGenerating = false;
  app.generatingSessions = new Set();
  app.queuedMessages = {};
  app.messages = [];
});

afterEach(() => {
  if (card) unmount(card);
  card = null;
  disconnectWs();
  app.queuedMessages = {};
  app.messages = [];
  app.isGenerating = false;
  app.activeChatId = null;
  app.locale = realLocale;
  conn.config.mode = realMode;
  globalThis.WebSocket = realWebSocket;
});

describe('la cabecera', () => {
  test('cuenta los mensajes y dice que esperan a que termine la respuesta', () => {
    const sid = app.activeChatId!;
    app.isGenerating = true;
    app.queuedMessages[sid] = [item('a', 'primero'), item('b', 'segundo')];
    const el = show();
    const head = el.querySelector('.q-header')?.textContent ?? '';
    expect(head).toContain('En cola · 2');
    expect(head).toContain('Esperando a que termine la respuesta');
  });

  test('sin generación en curso dice que todavía no se han enviado', () => {
    const sid = app.activeChatId!;
    app.queuedMessages[sid] = [item('a', 'primero')];
    const el = show();
    expect(el.querySelector('.q-header')?.textContent).toContain('Todavía no se han enviado');
  });

  test('en inglés también', () => {
    app.locale = 'en';
    const sid = app.activeChatId!;
    app.queuedMessages[sid] = [item('a', 'primero'), item('b', 'segundo')];
    const el = show();
    const head = el.querySelector('.q-header')?.textContent ?? '';
    expect(head).toContain('Queued · 2');
    expect(head).toContain('Not sent yet');
  });

  test('se pliega y se despliega', () => {
    const sid = app.activeChatId!;
    app.queuedMessages[sid] = [item('a', 'primero')];
    const el = show();
    const header = el.querySelector('.q-header') as HTMLButtonElement;
    expect(header.getAttribute('aria-expanded')).toBe('true');
    expect(el.querySelectorAll('.q-item').length).toBe(1);
    header.click();
    flushSync();
    expect(header.getAttribute('aria-expanded')).toBe('false');
    expect(el.querySelectorAll('.q-item').length).toBe(0);
    header.click();
    flushSync();
    expect(el.querySelectorAll('.q-item').length).toBe(1);
  });

  test('sin mensajes no se pinta nada', () => {
    const el = show();
    expect(el.querySelector('.q-header')).toBeNull();
  });
});

describe('las filas', () => {
  test('cada mensaje trae enviar ahora, editar y borrar', () => {
    const sid = app.activeChatId!;
    app.queuedMessages[sid] = [item('a', 'mirar esto')];
    const el = show();
    const labels = [...el.querySelectorAll('.q-item button')].map((b) => b.getAttribute('aria-label'));
    expect(labels).toContain('Enviar ahora');
    expect(labels).toContain('Editar');
    expect(labels).toContain('Eliminar');
  });

  test('con el agente trabajando solo la cola del final del turno ofrece enviar ahora', () => {
    const sid = app.activeChatId!;
    app.isGenerating = true;
    app.queuedMessages[sid] = [
      item('a', 'al final', { delivery: 'queue' }),
      item('b', 'ya', { delivery: 'now' }),
      item('c', 'rumbo', { delivery: 'steer' }),
    ];
    const el = show();
    const rows = [...el.querySelectorAll('.q-item')];
    const offers = rows.map((row) =>
      [...row.querySelectorAll('button')].some((b) => b.getAttribute('aria-label') === 'Enviar ahora'),
    );
    expect(offers).toEqual([true, false, false]);
  });

  test('borrar quita el mensaje de la cola', () => {
    const sid = app.activeChatId!;
    app.queuedMessages[sid] = [item('a', 'uno'), item('b', 'dos')];
    const el = show();
    const rows = [...el.querySelectorAll('.q-item')];
    click(rows[0] as HTMLElement, '.q-act-remove');
    expect(app.queuedMessages[sid].map((m) => m.id)).toEqual(['b']);
    expect(el.querySelectorAll('.q-item').length).toBe(1);
  });
});

describe('la edición', () => {
  test('cancelar no pierde el mensaje: el original sigue en cola', () => {
    const sid = app.activeChatId!;
    app.queuedMessages[sid] = [item('a', 'texto original')];
    const el = show();
    click(el, '.q-act-edit');
    const textarea = el.querySelector('textarea') as HTMLTextAreaElement;
    expect(textarea.value).toBe('texto original');
    type(textarea, 'texto cambiado');
    click(el, '.q-cancel');
    expect(el.querySelector('textarea')).toBeNull();
    expect(app.queuedMessages[sid][0].content).toBe('texto original');
    expect(app.queuedMessages[sid][0].editing).toBe(false);
    expect(el.querySelector('.q-text')?.textContent).toContain('texto original');
  });

  test('escape cancela y conserva el original', () => {
    const sid = app.activeChatId!;
    app.queuedMessages[sid] = [item('a', 'texto original')];
    const el = show();
    click(el, '.q-act-edit');
    const textarea = el.querySelector('textarea') as HTMLTextAreaElement;
    type(textarea, 'texto cambiado');
    textarea.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
    flushSync();
    expect(el.querySelector('textarea')).toBeNull();
    expect(app.queuedMessages[sid][0].content).toBe('texto original');
  });

  test('guardar actualiza el mensaje y lo dice al servidor, que lo tenía retenido', () => {
    const sid = app.activeChatId!;
    connectWs();
    app.isGenerating = true;
    app.queuedMessages[sid] = [item('a', 'verso uno', { delivery: 'now' })];
    const el = show();
    click(el, '.q-act-edit');
    // The server holds the message while it is being edited.
    expect(frames().some((f) => f.type === 'lock_queued_message' && f.locked === true)).toBe(true);
    const textarea = el.querySelector('textarea') as HTMLTextAreaElement;
    type(textarea, 'verso uno y dos');
    click(el, '.q-save');
    expect(app.queuedMessages[sid][0].content).toBe('verso uno y dos');
    expect(app.queuedMessages[sid][0].editing).toBe(false);
    const edit = frames().find((f) => f.type === 'edit_queued_message');
    expect(edit?.content).toBe('verso uno y dos');
    expect(frames().some((f) => f.type === 'lock_queued_message' && f.locked === false)).toBe(true);
  });

  test('mientras se edita la fila no ofrece enviar ni borrar', () => {
    const sid = app.activeChatId!;
    app.queuedMessages[sid] = [item('a', 'texto')];
    const el = show();
    click(el, '.q-act-edit');
    const row = el.querySelector('.q-item') as HTMLElement;
    const labels = [...row.querySelectorAll('button')].map((b) => b.getAttribute('aria-label'));
    expect(labels).not.toContain('Enviar ahora');
    expect(labels).not.toContain('Eliminar');
    expect(row.querySelector('.q-save')).not.toBeNull();
    expect(row.querySelector('.q-cancel')).not.toBeNull();
  });
});

describe('enviar ahora', () => {
  test('manda ese mensaje como turno nuevo y deja los demás en cola', () => {
    const sid = app.activeChatId!;
    app.queuedMessages[sid] = [item('a', 'mandar este'), item('b', 'este se queda')];
    const el = show();
    const rows = [...el.querySelectorAll('.q-item')];
    click(rows[0] as HTMLElement, '.q-act-send');
    expect(app.queuedMessages[sid].map((m) => m.id)).toEqual(['b']);
    const userTexts = app.messages.filter((m) => m.role === 'user').map((m) => m.content);
    expect(userTexts).toContain('mandar este');
    expect(userTexts).not.toContain('este se queda');
  });

  test('con el agente trabajando, «enviar ahora» apresura la cola del final del turno', () => {
    const sid = app.activeChatId!;
    connectWs();
    app.isGenerating = true;
    app.queuedMessages[sid] = [item('a', 'lee esto ya', { delivery: 'queue' })];
    const el = show();
    click(el, '.q-act-send');
    const injected = frames().find((f) => f.type === 'inject_user_message');
    expect(injected?.content).toBe('lee esto ya');
    expect(injected?.delivery).toBe('now');
    expect(app.queuedMessages[sid][0].delivery).toBe('now');
  });

  test('con la sesión detenida, enviar uno no dispara los demás al cerrar el turno', () => {
    const sid = app.activeChatId!;
    connectWs();
    app.isGenerating = true;
    app.queuedMessages[sid] = [item('a', 'mandar este'), item('b', 'este se queda')];
    stopGeneration();
    expect(app.isGenerating).toBe(false);
    const el = show();
    click(el, '.q-act-send');
    expect(app.queuedMessages[sid].map((m) => m.id)).toEqual(['b']);
    // The turn the hand-sent message started closes: the rest must stay pinned.
    const socket = RecordingSocket.opened[RecordingSocket.opened.length - 1];
    socket.onmessage?.({ data: JSON.stringify({ type: 'done', session_id: sid }) });
    flushSync();
    expect(app.queuedMessages[sid]?.map((m) => m.id)).toEqual(['b']);
    const userTexts = app.messages.filter((m) => m.role === 'user').map((m) => m.content);
    expect(userTexts).not.toContain('este se queda');
  });
});
