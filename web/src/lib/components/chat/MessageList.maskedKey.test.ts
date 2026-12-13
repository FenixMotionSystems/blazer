// Lote 222, punto 4: the key pasted into «Añadir con ayuda» is masked in the
// person's own bubble too — `••••`, with a button that teaches it.
//
// The model still gets the server's notice (that text is the server's, and the
// session log keeps it); what changes is the bubble: the key is not lying in
// the transcript while the panel tells the person to use the field instead.

import { beforeEach, describe, expect, test } from 'bun:test';
import { mount, target, tick, stubFetch } from '$lib/testing/svelte-client';
import type { ChatMessage } from '$lib/types';
import { app } from '$lib/stores/app.svelte';
import { I18N } from '$lib/i18n';

const copy = I18N.es;

const MessageList = (await import('./MessageList.svelte')).default;

const KEY = 'sk-live-1234567890abcdef';

/** A user message the way `sendConfigChatMessage` builds it: masked on the
 *  screen, raw kept for the reveal button. */
const maskedMessage = (): ChatMessage =>
  ({
    id: 'm1',
    role: 'user',
    content: 'mi clave es ••••, añádeme Mistral',
    unmasked: `mi clave es ${KEY}, añádeme Mistral`,
    timestamp: '12:00',
    done: true,
  }) as ChatMessage;

function mountList(message: ChatMessage): HTMLElement {
  const host = target();
  mount(MessageList, { target: host, props: { messages: [message] } });
  return host;
}

function revealButton(host: HTMLElement): HTMLButtonElement | undefined {
  return Array.from(host.querySelectorAll('button')).find(
    (button) => (button.textContent ?? '').trim() === copy.maskedKeyShow,
  );
}

beforeEach(() => {
  stubFetch();
  localStorage.clear();
  app.locale = 'es';
  app.activeChatId = 'session-config';
  app.messages = [];
  app.chatMessages = {};
  app.isGenerating = false;
});

describe('la clave tapada en tu propia burbuja', () => {
  test('la burbuja enseña puntos, no la clave, con el botón al lado', async () => {
    const host = mountList(maskedMessage());
    await tick();
    expect(host.innerHTML).toContain('••••');
    expect(host.innerHTML).not.toContain(KEY);
    expect(revealButton(host)).toBeDefined();
  });

  test('el botón la enseña, y el segundo clic la vuelve a tapar', async () => {
    const host = mountList(maskedMessage());
    await tick();
    revealButton(host)!.click();
    await tick();
    expect(host.innerHTML).toContain(KEY);
    const hide = Array.from(host.querySelectorAll('button')).find(
      (button) => (button.textContent ?? '').trim() === copy.maskedKeyHide,
    );
    expect(hide).toBeDefined();
    hide!.click();
    await tick();
    expect(host.innerHTML).not.toContain(KEY);
    expect(host.innerHTML).toContain('••••');
  });

  test('un mensaje sin clave tapada no lleva botón', async () => {
    const plain = { ...maskedMessage(), unmasked: undefined, content: 'añádeme Mistral' };
    const host = mountList(plain as ChatMessage);
    await tick();
    expect(revealButton(host)).toBeUndefined();
  });
});
