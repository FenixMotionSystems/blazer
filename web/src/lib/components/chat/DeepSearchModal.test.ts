// «Buscar a fondo», montado de verdad.
//
// Las reglas puras tienen su prueba (`$lib/chat/deepSearch.test.ts`); esta
// comprueba lo que la persona ve y toca: los grupos llegan con el título de la
// sesión, cada fragmento trae la coincidencia resaltada, un grupo se pliega por
// su título, y el modal se abre con las palabras que la lista no encontró.

import { test, expect, describe, beforeEach } from 'bun:test';
import { mount, flushSync, target } from '$lib/testing/svelte-client';
import DeepSearchModal from './DeepSearchModal.svelte';
import { app } from '$lib/stores/app.svelte';

const ANSWER = {
  query: 'configuración',
  results: [
    {
      session_id: 's-uno',
      title: 'Servidor casero',
      updated_at: '2026-12-09T10:00:00Z',
      fragments: [
        {
          role: 'user',
          message_index: 0,
          before: '¿dónde está la ',
          matched: 'configuración',
          after: ' del proxy?',
        },
        {
          role: 'assistant',
          message_index: 1,
          before: 'La ',
          matched: 'configuración',
          after: ' está en el perfil.',
        },
      ],
    },
    {
      session_id: 's-dos',
      title: 'Otra charla',
      updated_at: '2026-12-08T10:00:00Z',
      fragments: [
        {
          role: 'user',
          message_index: 0,
          before: 'la ',
          matched: 'configuración',
          after: ' del TLS',
        },
      ],
    },
  ],
};

let asked: string[] = [];

function serve(answer: unknown = ANSWER): void {
  asked = [];
  globalThis.fetch = (async (url: unknown) => {
    asked.push(String(url));
    return new Response(JSON.stringify(answer), {
      status: 200,
      headers: { 'content-type': 'application/json' },
    });
  }) as unknown as typeof fetch;
}

/** The modal asks on mount; the answer lands a couple of ticks later. */
async function settle(): Promise<void> {
  for (let i = 0; i < 4; i += 1) {
    flushSync();
    await new Promise((resolve) => setTimeout(resolve, 0));
  }
  flushSync();
}

describe('«Buscar a fondo»', () => {
  beforeEach(() => {
    document.body.innerHTML = '';
    app.locale = 'es';
    app.modal = { type: 'deepSearch', query: 'configuración' };
  });

  test('agrupa por sesión y resalta la coincidencia', async () => {
    serve();
    mount(DeepSearchModal, { target: target() });
    await settle();

    const groups = document.querySelectorAll('.deep-search-group');
    expect(groups).toHaveLength(2);
    expect(groups[0].textContent).toContain('Servidor casero');
    expect(groups[1].textContent).toContain('Otra charla');
    // Both fragments of the first group, each with its match marked.
    expect(groups[0].querySelectorAll('.fragment')).toHaveLength(2);
    const marks = groups[0].querySelectorAll('mark');
    expect(marks).toHaveLength(2);
    expect(marks[0].textContent).toBe('configuración');
    // The context on each side is what makes the fragment readable.
    expect(groups[0].querySelector('.fragment-text')?.textContent).toBe(
      '¿dónde está la configuración del proxy?',
    );
  });

  test('un grupo se pliega por su título, sin llevarse los demás', async () => {
    serve();
    mount(DeepSearchModal, { target: target() });
    await settle();

    const firstTitle = document.querySelectorAll('.group-title')[0] as HTMLButtonElement;
    expect(firstTitle.getAttribute('aria-expanded')).toBe('true');
    firstTitle.click();
    flushSync();

    const groups = document.querySelectorAll('.deep-search-group');
    expect(groups[0].querySelectorAll('.fragment')).toHaveLength(0);
    expect(firstTitle.getAttribute('aria-expanded')).toBe('false');
    // The other group is untouched.
    expect(groups[1].querySelectorAll('.fragment')).toHaveLength(1);
  });

  test('pregunta por las palabras que trajo el modal', async () => {
    serve();
    mount(DeepSearchModal, { target: target() });
    await settle();
    expect(asked).toHaveLength(1);
    expect(decodeURIComponent(asked[0])).toContain('q=configuración');
  });

  test('sin resultados lo dice, y no deja un panel vacío', async () => {
    serve({ query: 'kubernetes', results: [] });
    app.modal = { type: 'deepSearch', query: 'kubernetes' };
    mount(DeepSearchModal, { target: target() });
    await settle();
    expect(document.querySelectorAll('.deep-search-group')).toHaveLength(0);
    expect(document.querySelector('.deep-search-note')?.textContent).toContain(
      'Nadie ha dicho eso',
    );
  });

  test('una palabra de una letra no llega a preguntar', async () => {
    serve();
    app.modal = { type: 'deepSearch', query: 'a' };
    mount(DeepSearchModal, { target: target() });
    await settle();
    expect(asked).toHaveLength(0);
    expect(document.querySelector('.deep-search-note')?.textContent).toContain('dos letras');
  });
});
