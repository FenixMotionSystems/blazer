// Los tres tipos de mensaje del cuadro, en el propio cuadro (lote 192): lo que
// cada tecla manda sale de aquí, montando el compositor de verdad. La regla
// pura está probada en `sendShortcut.test.ts`; esto comprueba que el cuadro la
// usa y que la manda con el tipo que toca.

import { beforeEach, describe, expect, test } from 'bun:test';
import { flushSync, mount, stubFetch, target } from '$lib/testing/svelte-client';
import ChatInput from './ChatInput.svelte';
import { app } from '$lib/stores/app.svelte';
import type { Attachment } from '$lib/types';

type Sent = { text: string; opts?: { delivery?: string } };

let sent: Sent[] = [];

function mountComposer(): HTMLTextAreaElement {
  mount(ChatInput, {
    target: target(),
    props: {
      placeholder: 'escribe',
      showAttachments: false,
      showTools: false,
      onsend: (text: string, _attachments: Attachment[], opts?: { delivery?: string }) => {
        sent.push({ text, opts });
      },
    },
  });
  flushSync();
  return document.querySelector('textarea') as HTMLTextAreaElement;
}

function type(textarea: HTMLTextAreaElement, value: string): void {
  textarea.value = value;
  textarea.dispatchEvent(new Event('input', { bubbles: true }));
  flushSync();
}

function press(textarea: HTMLTextAreaElement, init: KeyboardEventInit): void {
  textarea.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, ...init }));
  flushSync();
}

beforeEach(() => {
  stubFetch();
  localStorage.clear();
  sent = [];
  app.locale = 'es';
  app.activeChatId = null;
  app.isGenerating = false;
});

describe('lo que manda cada Enter del cuadro', () => {
  test('Enter deja el mensaje a la cola del final del turno', () => {
    const textarea = mountComposer();
    type(textarea, 'cuando termines, mira esto');
    press(textarea, {});
    expect(sent).toEqual([{ text: 'cuando termines, mira esto', opts: { delivery: 'queue' } }]);
  });

  test('Ctrl+Enter es un «ya»', () => {
    const textarea = mountComposer();
    type(textarea, 'lee esto ya');
    press(textarea, { ctrlKey: true });
    expect(sent).toEqual([{ text: 'lee esto ya', opts: { delivery: 'now' } }]);
  });

  test('Ctrl+Shift+Enter corta y redirige', () => {
    const textarea = mountComposer();
    type(textarea, 'no, por la otra rama');
    press(textarea, { ctrlKey: true, shiftKey: true });
    expect(sent).toEqual([{ text: 'no, por la otra rama', opts: { delivery: 'steer' } }]);
  });

  test('Shift+Enter es un salto de línea y no manda nada', () => {
    const textarea = mountComposer();
    type(textarea, 'primera');
    press(textarea, { shiftKey: true });
    expect(sent).toEqual([]);
  });

  test('el cuadro vacío no manda nada, ni con Ctrl', () => {
    const textarea = mountComposer();
    press(textarea, { ctrlKey: true });
    expect(sent).toEqual([]);
  });
});
