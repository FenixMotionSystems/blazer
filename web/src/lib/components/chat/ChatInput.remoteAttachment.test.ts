// A file attached to a session that runs on the person's computer, while that
// session is busy.
//
// 09-12 (7.1): the file was dropped on the floor — a toast said it could go
// with the next turn and the chip vanished from the box, so it had to be picked
// again once the turn ended. The decision: it stays in the box and leaves with
// the next turn. That means the composer must not empty itself when the send it
// handed over did not leave: the session owned by the PC cannot carry a file
// mid-turn, and the pane has to say so by taking the box back, not by throwing
// the file away.

import { afterEach, beforeEach, describe, expect, test } from 'bun:test';
import { flushSync, mount, stubFetch, target, unmount } from '$lib/testing/svelte-client';
import { app } from '$lib/stores/app.svelte';
import type { Attachment } from '$lib/types';
import ChatInput from './ChatInput.svelte';

let mounted: unknown = null;

function dropAFile(name = 'informe.pdf'): Promise<void> {
  const card = document.querySelector<HTMLElement>('.input-card');
  expect(card).not.toBeNull();
  const event = new Event('drop', { bubbles: true, cancelable: true });
  const file = new File(['un pdf pequeñito'], name, { type: 'application/pdf' });
  Object.defineProperty(event, 'dataTransfer', { value: { files: [file] } });
  card!.dispatchEvent(event);
  // The file is read as a data URL before its chip exists.
  return new Promise((resolve) => setTimeout(resolve, 20));
}

function chipNames(): string {
  return [...document.querySelectorAll<HTMLElement>('.pending-atts .att-name')]
    .map((el) => el.textContent ?? '')
    .join(' ');
}

function box(): HTMLTextAreaElement {
  const el = document.querySelector<HTMLTextAreaElement>('textarea');
  expect(el).not.toBeNull();
  return el!;
}

type Send = (text: string, attachments: Attachment[]) => boolean | void;

function render(onsend: Send): void {
  mounted = mount(ChatInput, {
    target: target(),
    props: { showAttachments: true, remoteSession: true, draftKey: 'remote-1', onsend },
  });
  flushSync();
}

function typeAndSend(text: string): void {
  const el = box();
  el.value = text;
  el.dispatchEvent(new Event('input'));
  flushSync();
  el.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));
  flushSync();
}

beforeEach(() => {
  stubFetch();
  app.locale = 'es';
  app.activeChatId = null;
  app.activeRemoteId = 'remote-1';
  app.chatSessions = [];
});

afterEach(() => {
  if (mounted) unmount(mounted as never);
  mounted = null;
  app.activeRemoteId = null;
});

describe('un adjunto a una sesión del PC que está trabajando', () => {
  test('se queda en la caja cuando el envío no sale', async () => {
    const sent: { text: string; files: number }[] = [];
    render((text, attachments) => {
      sent.push({ text, files: attachments.length });
      // What `sendRemoteMessage` answers while the session works: nothing left.
      return false;
    });

    await dropAFile('informe.pdf');
    flushSync();
    expect(chipNames()).toContain('informe.pdf');

    typeAndSend('mira esto');

    // The send was attempted with the file...
    expect(sent).toEqual([{ text: 'mira esto', files: 1 }]);
    // ...and, since it did not leave, the chip and the words are still there.
    expect(chipNames()).toContain('informe.pdf');
    expect(box().value).toBe('mira esto');
  });

  test('y desaparece cuando el envío sí sale', async () => {
    render(() => true);

    await dropAFile('informe.pdf');
    flushSync();
    typeAndSend('mira esto');

    expect(chipNames()).toBe('');
    expect(box().value).toBe('');
  });
});
