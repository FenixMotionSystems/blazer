// Encargo 268: the quote blocks in the composer. A selection offered from the
// transcript becomes a block above the text; on send it leaves as `> …` lines
// before the message, and a send the surface refused gives both halves back.

import { beforeEach, describe, expect, test } from 'bun:test';
import { flushSync, mount, stubFetch, target } from '$lib/testing/svelte-client';
import ChatInput from './ChatInput.svelte';
import { app } from '$lib/stores/app.svelte';
import { composerDrafts } from '$lib/composerDrafts';
import type { Attachment } from '$lib/types';

let sent: string[] = [];
let refuse = false;

function render(): any {
  const instance = mount(ChatInput, {
    target: target(),
    props: {
      placeholder: 'escribe',
      showAttachments: false,
      showTools: false,
      onsend: (text: string, _attachments: Attachment[]) => {
        if (refuse) return false;
        sent.push(text);
      },
    },
  });
  flushSync();
  return instance;
}

function box(): HTMLTextAreaElement {
  const el = document.querySelector<HTMLTextAreaElement>('textarea');
  expect(el).not.toBeNull();
  return el!;
}

function type(textarea: HTMLTextAreaElement, value: string): void {
  textarea.value = value;
  textarea.dispatchEvent(new Event('input', { bubbles: true }));
  flushSync();
}

function enter(textarea: HTMLTextAreaElement): void {
  textarea.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));
  flushSync();
}

function quoteTexts(): string[] {
  return [...document.querySelectorAll<HTMLElement>('.quote-block .quote-text')].map(
    (el) => el.textContent ?? '',
  );
}

beforeEach(() => {
  stubFetch();
  localStorage.clear();
  composerDrafts.clear();
  sent = [];
  refuse = false;
  app.messages = [];
  app.locale = 'es';
  app.activeChatId = null;
  app.isGenerating = false;
});

describe('el bloque de cita en el compositor', () => {
  test('una selección ofrecida se pinta como bloque encima del texto y enfoca la caja', async () => {
    const composer = render();
    expect(composer.addQuote('línea uno\nlínea dos')).toBe(true);
    flushSync();
    expect(quoteTexts()).toEqual(['línea uno\nlínea dos']);
    // The focus rides on a tick, like every other focus the composer takes.
    await new Promise((resolve) => setTimeout(resolve, 0));
    flushSync();
    expect(document.activeElement).toBe(box());
  });

  test('el mismo texto dos veces es un solo bloque', () => {
    const composer = render();
    composer.addQuote('lo mismo');
    composer.addQuote('lo mismo');
    flushSync();
    expect(quoteTexts()).toEqual(['lo mismo']);
  });

  test('una selección vacía no pinta nada', () => {
    const composer = render();
    expect(composer.addQuote('  \n ')).toBe(false);
    flushSync();
    expect(quoteTexts()).toEqual([]);
  });

  test('varias citas se acumulan, cada una con su ×', () => {
    const composer = render();
    composer.addQuote('primera');
    composer.addQuote('segunda');
    flushSync();
    expect(quoteTexts()).toEqual(['primera', 'segunda']);
    const remove = document.querySelectorAll<HTMLButtonElement>('.quote-block .quote-remove');
    expect(remove).toHaveLength(2);
    remove[0].click();
    flushSync();
    expect(quoteTexts()).toEqual(['segunda']);
  });

  test('el bloque se pliega y se despliega', () => {
    const composer = render();
    composer.addQuote('una cita larguita');
    flushSync();
    const block = document.querySelector<HTMLElement>('.quote-block')!;
    const toggle = document.querySelector<HTMLButtonElement>('.quote-block .quote-toggle')!;
    expect(block.classList.contains('expanded')).toBe(false);
    expect(toggle.getAttribute('aria-expanded')).toBe('false');
    toggle.click();
    flushSync();
    expect(block.classList.contains('expanded')).toBe(true);
    expect(toggle.getAttribute('aria-expanded')).toBe('true');
  });
});

describe('el envío con citas', () => {
  test('el modelo recibe la cita como líneas > antes del mensaje', () => {
    const composer = render();
    composer.addQuote('línea uno\nlínea dos');
    flushSync();
    const textarea = box();
    type(textarea, '¿por qué?');
    enter(textarea);
    expect(sent).toEqual(['> línea uno\n> línea dos\n\n¿por qué?']);
    expect(quoteTexts()).toEqual([]);
    expect(textarea.value).toBe('');
  });

  test('varias citas viajan como bloques separados', () => {
    const composer = render();
    composer.addQuote('alfa');
    composer.addQuote('beta');
    flushSync();
    const textarea = box();
    type(textarea, 'msg');
    enter(textarea);
    expect(sent).toEqual(['> alfa\n\n> beta\n\nmsg']);
  });

  test('sin citas el mensaje sale igual que antes', () => {
    render();
    const textarea = box();
    type(textarea, 'hola');
    enter(textarea);
    expect(sent).toEqual(['hola']);
  });

  test('un envío que la superficie rechaza devuelve texto y cita a la caja', () => {
    refuse = true;
    const composer = render();
    composer.addQuote('la cita');
    flushSync();
    const textarea = box();
    type(textarea, 'el mensaje');
    enter(textarea);
    expect(sent).toEqual([]);
    expect(textarea.value).toBe('el mensaje');
    expect(quoteTexts()).toEqual(['la cita']);
  });

  test('la cita espera en el borrador al cambiar de chat y vuelve al regresar', () => {
    app.activeChatId = 'chat-a';
    const composer = render();
    composer.addQuote('cita de a');
    flushSync();
    app.activeChatId = 'chat-b';
    flushSync();
    expect(quoteTexts()).toEqual([]);
    app.activeChatId = 'chat-a';
    flushSync();
    expect(quoteTexts()).toEqual(['cita de a']);
  });
});
