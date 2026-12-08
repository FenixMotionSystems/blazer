import { beforeEach, describe, expect, test } from 'bun:test';
import { mount, target, tick, stubFetch } from '$lib/testing/svelte-client';
import type { ChatMessage } from '$lib/types';
import { app } from '$lib/stores/app.svelte';
import { I18N } from '$lib/i18n';

// 09-12, desde el móvil: «No se ha podido enviar» con un audio que el proveedor
// rechaza, y «Reintentar» mandaba el mismo archivo otra vez. La tarjeta tiene
// que ofrecer la salida — mandar las palabras sin los adjuntos — y dejar quitar
// uno a uno, sin que la tarjeta se salga de un móvil de 390 px.

// The component reads the locale from the store and the wording from i18n: the
// buttons are found by the text a person reads, so this fails if either moves.
const copy = I18N.es;

const MessageList = (await import('./MessageList.svelte')).default;

const failedUserMessage = (attachments?: ChatMessage['attachments']): ChatMessage =>
  ({
    id: 'm1',
    role: 'user',
    content: 'resume esta nota de voz',
    timestamp: '12:00',
    done: true,
    errorText: 'HTTP 400: Invalid input_audio format: m4a is not supported',
    attachments,
  }) as ChatMessage;

const audio = { id: 'a1', type: 'aud', name: 'nota-de-voz.m4a' } as const;
const photo = { id: 'a2', type: 'img', name: 'foto.png' } as const;

function mountCard(message: ChatMessage): HTMLElement {
  const host = target();
  mount(MessageList, { target: host, props: { messages: [message] } });
  return host;
}

const buttons = (host: HTMLElement): HTMLButtonElement[] =>
  Array.from(host.querySelectorAll('.error-actions .error-retry'));

const buttonWith = (host: HTMLElement, label: string): HTMLButtonElement | undefined =>
  buttons(host).find((button) => (button.textContent ?? '').trim() === label);

beforeEach(() => {
  stubFetch();
  localStorage.clear();
  app.locale = 'es';
  app.activeChatId = 'session-audio';
  app.messages = [];
  app.chatMessages = {};
  app.isGenerating = false;
});

describe('the failed-send card', () => {
  test('a message that carried an audio offers both retries', async () => {
    const host = mountCard(failedUserMessage([audio]));
    await tick();

    expect(buttonWith(host, copy.retrySend)).toBeDefined();
    const withoutAttachments = buttonWith(host, copy.retryWithoutAttachments);
    expect(withoutAttachments).toBeDefined();
    expect(withoutAttachments?.disabled).toBe(false);
  });

  test('a message with no attachments keeps the one retry it had', async () => {
    const host = mountCard(failedUserMessage(undefined));
    await tick();

    expect(buttonWith(host, copy.retrySend)).toBeDefined();
    expect(buttonWith(host, copy.retryWithoutAttachments)).toBeUndefined();
  });

  // Una persona que adjuntó solo el audio no tiene nada que reenviar sin él: el
  // botón se queda, apagado, y la tarjeta dice por qué, en vez de mandar un
  // turno vacío.
  test('attachments are all it carried: the card says what is left to do', async () => {
    const host = mountCard({
      ...failedUserMessage([audio]),
      content: '',
    } as ChatMessage);
    await tick();

    const withoutAttachments = buttonWith(host, copy.retryWithoutAttachments);
    expect(withoutAttachments?.disabled).toBe(true);
    expect(host.textContent ?? '').toContain(copy.retryWithoutAttachmentsHint);
  });

  test('each attachment can be taken off before retrying', async () => {
    const host = mountCard(failedUserMessage([audio, photo]));
    await tick();

    const drops = Array.from(host.querySelectorAll<HTMLButtonElement>('.error-drop'));
    expect(drops.map((drop) => drop.textContent?.trim())).toEqual([
      'nota-de-voz.m4a',
      'foto.png',
    ]);
    // The target that matters on a phone: the pill is tall enough to tap.
    expect(drops.every((drop) => drop.title.includes(copy.removeAttachment))).toBe(true);
  });
});
