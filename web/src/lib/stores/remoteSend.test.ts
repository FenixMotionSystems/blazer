// What a message sent to a session that runs on the person's computer answers.
//
// 09-12 (7.1): mid-turn, a message with a file did nothing and said nothing —
// the composer had already emptied itself, so the file was gone. The store now
// answers whether the message left (`false`: nothing went out), which is what
// lets the pane put the file back in the box for the next turn. This pins the
// answer and the frame side of it: a refused send must not write anything to the
// socket, and a send that goes out must carry the file.

import { afterEach, beforeEach, describe, expect, test } from 'bun:test';
import { app } from '$lib/stores/app.svelte';
import { conn } from '$lib/stores/connection.svelte';
import {
  remoteList,
  remoteWatch,
  sendRemoteMessage,
  stopRemoteListSync,
  unwatchRemoteSession,
  watchRemoteSession,
} from '$lib/stores/remote.svelte';
import { toasts } from '$lib/stores/toasts.svelte';
import { copyFor } from '$lib/i18n';
import type { Attachment } from '$lib/types';

/** A socket that records what the store writes, and never answers. */
class RecordingSocket {
  static readonly OPEN = 1;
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

const file: Attachment = {
  type: 'pdf',
  name: 'informe.pdf',
  size: '1 KB',
  dataUrl: 'data:application/pdf;name=informe.pdf;base64,AAAA',
};

function frames(): Record<string, unknown>[] {
  const socket = RecordingSocket.opened[RecordingSocket.opened.length - 1];
  return (socket?.sent ?? []).map((raw) => JSON.parse(raw) as Record<string, unknown>);
}

function withState(state: 'working' | 'idle'): void {
  const view = remoteWatch.views['r1'];
  remoteWatch.views['r1'] = { ...view, connected: true, state };
}

beforeEach(() => {
  globalThis.WebSocket = RecordingSocket as unknown as typeof WebSocket;
  RecordingSocket.opened = [];
  stopRemoteListSync();
  toasts.items = [];
  app.locale = 'es';
  app.activeChatId = null;
  conn.config.mode = 'server';
  conn.config.serverUrl = 'http://localhost:8097';
  remoteList.rows = [];
  remoteWatch.views = {};
  watchRemoteSession('r1');
});

afterEach(() => {
  unwatchRemoteSession('r1');
  stopRemoteListSync();
});

describe('un mensaje con un archivo a una sesión que está trabajando', () => {
  test('no sale, y lo dice', () => {
    withState('working');
    const left = sendRemoteMessage('r1', 'mira esto', [file]);
    expect(left).toBe(false);
    // Nothing was written: an injection cannot carry a file, and a frame
    // without it would have lost the file while the person believed it went.
    expect(frames()).toEqual([]);
    expect(toasts.items.some((toast) => toast.body === copyFor('es').remoteAttachmentsNextTurn)).toBe(true);
  });

  test('el archivo se queda para el turno siguiente: sin archivo, el mensaje sí sale', () => {
    withState('working');
    const left = sendRemoteMessage('r1', 'solo palabras');
    expect(left).toBe(true);
    expect(frames().map((frame) => frame.type)).toEqual(['inject_user_message']);
  });
});

describe('un mensaje con un archivo a una sesión parada', () => {
  test('sale con el archivo dentro', () => {
    withState('idle');
    const left = sendRemoteMessage('r1', 'mira esto', [file]);
    expect(left).toBe(true);
    const sent = frames();
    expect(sent).toHaveLength(1);
    expect(sent[0].type).toBe('message');
    expect(sent[0].content).toBe('mira esto');
    expect(sent[0].attachments).toEqual([file.dataUrl]);
  });

  test('sin mensaje y sin archivo no sale nada', () => {
    withState('idle');
    expect(sendRemoteMessage('r1', '   ')).toBe(false);
    expect(frames()).toEqual([]);
  });
});
