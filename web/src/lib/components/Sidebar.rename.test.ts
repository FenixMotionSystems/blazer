// Renaming a conversation from the sidebar, and what the person is told when
// the server does not take the name.
//
// 09-12 (8.3): the pencil turned the title into a field, Enter saved it to
// `POST /api/sessions/{id}/rename` and the row followed the server... until the
// server said no. Then the row stayed as it was and nothing was said, which
// reads exactly like a save that worked. The decision: say it. The row already
// goes back to the title it had — this pins that too, so the notice and the row
// cannot drift apart.

import { afterEach, beforeEach, describe, expect, test } from 'bun:test';
import { flushSync, mount, stubFetch, target, unmount } from '$lib/testing/svelte-client';
import { app } from '$lib/stores/app.svelte';
import { conn } from '$lib/stores/connection.svelte';
import { remoteList, stopRemoteListSync } from '$lib/stores/remote.svelte';
import { toasts } from '$lib/stores/toasts.svelte';
import { copyFor } from '$lib/i18n';
import type { ChatSession } from '$lib/types';
import Sidebar from './Sidebar.svelte';

class DeadSocket {
  static readonly OPEN = 1;
  readyState = 0;
  send(): void {}
  close(): void {}
  addEventListener(): void {}
  removeEventListener(): void {}
}

const session: ChatSession = {
  id: 'sess-1',
  title: 'Una conversación',
  preview: 'hola',
  lastAt: new Date().toISOString(),
  messageCount: 2,
};

let mounted: unknown = null;

function render(): void {
  mounted = mount(Sidebar, { target: target() });
  flushSync();
}

/** The rename field the pencil opens, filled and confirmed with Enter. */
async function renameTo(title: string): Promise<void> {
  document.querySelector<HTMLButtonElement>('.sess-edit')?.click();
  flushSync();
  const input = document.querySelector<HTMLInputElement>('input.sess-rename');
  expect(input).not.toBeNull();
  input!.value = title;
  input!.dispatchEvent(new Event('input'));
  flushSync();
  input!.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));
  // `commitRename` awaits the request before it decides anything.
  for (let i = 0; i < 4; i++) {
    await Promise.resolve();
    flushSync();
  }
}

beforeEach(() => {
  stubFetch(500);
  globalThis.WebSocket = DeadSocket as unknown as typeof WebSocket;
  stopRemoteListSync();
  remoteList.rows = [];
  remoteList.archived = [];
  toasts.items = [];
  app.locale = 'es';
  conn.config.mode = 'server';
  conn.config.serverUrl = 'http://localhost:8097';
  conn.status = 'connected';
  app.mode = 'chat';
  app.chatSessions = [session];
  app.activeChatId = null;
  app.chatSearchQuery = '';
  app.projects = [];
  app.sidebarOpen = true;
});

afterEach(() => {
  if (mounted) unmount(mounted as never);
  mounted = null;
  stopRemoteListSync();
});

describe('renombrar desde la barra', () => {
  test('si el servidor no acepta el nombre, se avisa', async () => {
    render();
    await renameTo('Otro nombre');
    const copy = copyFor('es');
    const notice = toasts.items.find((toast) => toast.body === copy.renameNotSaved);
    expect(notice).toBeDefined();
    expect(notice!.kind).toBe('warning');
  });

  test('y la fila se queda con el nombre que tenía', async () => {
    render();
    await renameTo('Otro nombre');
    const row = app.chatSessions.find((entry) => entry.id === 'sess-1');
    expect(row?.title).toBe('Una conversación');
  });
});

describe('renombrar cuando el servidor sí lo acepta', () => {
  beforeEach(() => {
    globalThis.fetch = (async () =>
      new Response('{"title":"Otro nombre"}', {
        status: 200,
        headers: { 'content-type': 'application/json' },
      })) as unknown as typeof fetch;
  });

  test('la fila toma el nombre nuevo y no hay aviso', async () => {
    render();
    await renameTo('Otro nombre');
    const row = app.chatSessions.find((entry) => entry.id === 'sess-1');
    expect(row?.title).toBe('Otro nombre');
    expect(toasts.items.some((toast) => toast.body === copyFor('es').renameNotSaved)).toBe(false);
  });
});
