// Encargo 268: «Pregunta aparte» desde una selección abre el panel del margen
// con la cita ya puesta y el cursor listo — sin enviarla sola. Y el `/btw` con
// pregunta sigue preguntando al abrirse, como antes.

import { beforeEach, describe, expect, test } from 'bun:test';
import { flushSync, mount, target } from '$lib/testing/svelte-client';
import BtwPanel from './BtwPanel.svelte';
import { app } from '$lib/stores/app.svelte';

let calls: string[] = [];

function render(props: Record<string, unknown>): void {
  mount(BtwPanel, { target: target(), props: { onclose: () => {}, ...props } });
  flushSync();
}

function box(): HTMLTextAreaElement {
  const el = document.querySelector<HTMLTextAreaElement>('.aside-compose textarea');
  expect(el).not.toBeNull();
  return el!;
}

async function settle(): Promise<void> {
  for (let i = 0; i < 4; i += 1) {
    flushSync();
    await new Promise((resolve) => setTimeout(resolve, 0));
  }
  flushSync();
}

beforeEach(() => {
  calls = [];
  globalThis.fetch = (async (input: RequestInfo | URL) => {
    calls.push(String(input));
    return new Response('{}', { status: 503 });
  }) as unknown as typeof fetch;
  localStorage.clear();
  app.locale = 'es';
  app.activeChatId = 'sesion-1';
});

describe('el panel del margen con una cita puesta', () => {
  test('el borrador arranca con la cita y el cursor al final, sin enviar nada', async () => {
    render({ prefill: '> lo citado\n\n' });
    await settle();
    const textarea = box();
    expect(textarea.value).toBe('> lo citado\n\n');
    expect(document.activeElement).toBe(textarea);
    expect(textarea.selectionStart).toBe(textarea.value.length);
    expect(calls).toEqual([]);
  });

  test('sin cita el panel sigue abrirse vacío y enfocado', async () => {
    render({});
    await settle();
    expect(box().value).toBe('');
    expect(document.activeElement).toBe(box());
    expect(calls).toEqual([]);
  });

  test('una pregunta que llega con /btw se sigue preguntando al abrirse', async () => {
    render({ question: 'hola al margen' });
    await settle();
    expect(calls.some((url) => url.includes('/api/sessions/sesion-1/btw'))).toBe(true);
  });
});
