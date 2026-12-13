// Lote 222, punto 8: una orden mal escrita sugiere la buena, y si pulsas
// Enter otra vez, la línea se manda tal cual — también en el cuadro de la web,
// que es donde el resto de las superficies ya lo hace.

import { beforeEach, describe, expect, test } from 'bun:test';
import { flushSync, mount, stubFetch, target } from '$lib/testing/svelte-client';
import ChatInput from './ChatInput.svelte';
import { app } from '$lib/stores/app.svelte';
import type { Attachment } from '$lib/types';

let sent: string[] = [];

function mountComposer(): HTMLTextAreaElement {
  mount(ChatInput, {
    target: target(),
    props: {
      placeholder: 'escribe',
      showAttachments: false,
      showTools: false,
      slashCommands: true,
      onsend: (text: string, _attachments: Attachment[]) => {
        sent.push(text);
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

/** The slash branch answers after an `await`, so an Enter that runs it lands a
 *  couple of ticks later — the same settle the deep-search modal waits. */
async function settle(): Promise<void> {
  for (let i = 0; i < 4; i += 1) {
    flushSync();
    await new Promise((resolve) => setTimeout(resolve, 0));
  }
  flushSync();
}

async function enter(textarea: HTMLTextAreaElement): Promise<void> {
  textarea.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));
  await settle();
}

function notes(): string[] {
  return app.messages
    .filter((message) => message.role === 'system')
    .map((message) => message.content);
}

beforeEach(() => {
  stubFetch();
  localStorage.clear();
  sent = [];
  app.messages = [];
  app.locale = 'es';
  app.activeChatId = null;
  app.isGenerating = false;
});

describe('una orden mal escrita', () => {
  test('el primer Enter sugiere y no manda nada; la línea se queda', async () => {
    const textarea = mountComposer();
    type(textarea, '/mdoe auto');
    await enter(textarea);
    expect(sent).toEqual([]);
    expect(notes().some((note) => note.includes('/mode'))).toBe(true);
    expect(textarea.value).toBe('/mdoe auto');
  });

  test('el segundo Enter con la misma línea la manda tal cual', async () => {
    const textarea = mountComposer();
    type(textarea, '/mdoe auto');
    await enter(textarea);
    await enter(textarea);
    expect(sent).toEqual(['/mdoe auto']);
    expect(textarea.value).toBe('');
  });

  test('otro mensaje en medio hace empezar de nuevo: sugiere otra vez', async () => {
    const textarea = mountComposer();
    type(textarea, '/mdoe auto');
    await enter(textarea);
    type(textarea, 'hola');
    await enter(textarea);
    expect(sent).toEqual(['hola']);
    type(textarea, '/mdoe auto');
    await enter(textarea);
    expect(sent).toEqual(['hola']);
    expect(notes().length).toBe(2);
    expect(textarea.value).toBe('/mdoe auto');
  });
});
