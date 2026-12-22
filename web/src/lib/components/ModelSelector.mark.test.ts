// Lote 192: en el selector de modelos un clic MARCA y un doble clic (o Enter)
// APLICA. Antes cualquier clic aplicaba y cerraba el modal, así que elegir el
// esfuerzo del modelo que acababas de mirar era imposible sin volver a abrirlo.
// En el móvil, donde no hay doble clic, un toque marca y el botón «Usar» aplica.

import { afterEach, beforeEach, describe, expect, test } from 'bun:test';
import { flushSync, mount, stubFetch, target, unmount } from '$lib/testing/svelte-client';
import ModelSelector from './ModelSelector.svelte';
import { app } from '$lib/stores/app.svelte';
import { conn } from '$lib/stores/connection.svelte';
import { modelUi } from '$lib/stores/modelSelection.svelte';
import { modelPrefs } from '$lib/stores/modelFavorites.svelte';
import { clearSelectedPair, selectedPair, selectPairForTurn } from '$lib/stores/sessionModel.svelte';
import type { BackendState } from '$lib/types';

function backend(): BackendState {
  return {
    activeProviderId: 'local',
    activeProviderLabel: 'Local',
    activeProviderKind: 'openai_compat',
    activeModel: 'ornith',
    providers: [
      {
        id: 'local',
        label: 'Local',
        provider: 'llamacpp',
        source: 'local',
        baseUrl: 'http://127.0.0.1:8080/v1',
        configured: true,
        chatSelectable: true,
        activeModel: 'ornith',
        models: ['ornith', 'mimo'],
      },
    ],
  } as unknown as BackendState;
}

function open(): void {
  conn.config.mode = 'server';
  conn.backend = backend();
  app.locale = 'es';
  modelPrefs.favorites = [];
  modelPrefs.recents = [];
  mounted = mount(ModelSelector, { target: target(), props: { tone: 'chat' } });
  flushSync();
  modelUi.focus = 'model';
  modelUi.modalOpen = true;
  flushSync();
}

/** The modal is portalled into `document.body`: a leftover instance from the
 *  test before would answer the same selector. */
let mounted: unknown = null;
afterEach(() => {
  if (mounted) unmount(mounted as never);
  mounted = null;
  document.body.innerHTML = '';
  // The picked pair is module state: left behind, it filters the rows of
  // whichever test file the disk order runs next.
  clearSelectedPair();
});

function row(model: string): HTMLElement {
  const found = document.querySelector(`[data-model-row="${model}"]`) as HTMLElement | null;
  if (!found) throw new Error(`no row for ${model}: ${document.body.innerHTML.slice(0, 400)}`);
  return found;
}

function click(element: HTMLElement, detail = 1): void {
  element.dispatchEvent(new MouseEvent('click', { bubbles: true, detail }));
  flushSync();
}

/** Applies go through a promise chain: let all of it land before looking. */
async function settle(): Promise<void> {
  await new Promise((resolve) => setTimeout(resolve, 0));
  flushSync();
}

async function dblclick(element: HTMLElement): Promise<void> {
  element.dispatchEvent(new MouseEvent('dblclick', { bubbles: true, detail: 2 }));
  await settle();
}

function modalOpen(): boolean {
  return document.querySelector('.selector-modal') !== null;
}

beforeEach(() => {
  stubFetch();
  localStorage.clear();
  clearSelectedPair();
  modelUi.modalOpen = false;
  app.activeChatId = null;
});

describe('un clic marca, un doble clic aplica', () => {
  test('un clic deja el modelo marcado y el modal abierto', () => {
    open();
    click(row('mimo'));

    expect(modalOpen()).toBe(true);
    expect(row('mimo').className).toContain('is-marked');
    expect(selectedPair(null)).toEqual({ providerId: 'local', model: 'ornith' });
  });

  test('un doble clic aplica y cierra', async () => {
    open();
    await dblclick(row('mimo'));

    expect(modalOpen()).toBe(false);
    expect(selectedPair(null)).toEqual({ providerId: 'local', model: 'mimo' });
  });

  test('Enter sobre la fila marcada aplica, sin cerrar a la primera', async () => {
    open();
    click(row('mimo'));
    expect(modalOpen()).toBe(true);

    row('mimo').dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));
    await settle();

    expect(modalOpen()).toBe(false);
    expect(selectedPair(null)).toEqual({ providerId: 'local', model: 'mimo' });
  });

  test('en el móvil, un toque marca y el botón «Usar» aplica', async () => {
    open();
    click(row('mimo'));
    expect(selectedPair(null)).toEqual({ providerId: 'local', model: 'ornith' });

    const use = document.querySelector('[data-use-marked]') as HTMLButtonElement | null;
    expect(use).not.toBeNull();
    click(use as HTMLElement);
    await settle();

    expect(modalOpen()).toBe(false);
    expect(selectedPair(null)).toEqual({ providerId: 'local', model: 'mimo' });
  });

  test('el esfuerzo del modelo marcado se elige sin cerrar el modal', () => {
    open();
    click(row('mimo'));
    // The effort control follows the marked model, so picking an effort there
    // saves it for that model and leaves the dialog where it is.
    const marked = document.querySelector('[data-model-row="mimo"]');
    expect(marked?.className).toContain('is-marked');
    expect(modalOpen()).toBe(true);
    expect(document.body.innerHTML).toContain('data-effort-for="mimo"');
  });
});

// Lote 244 (captura 7): con «Qwen4 (con oído)» en vigor y qwen4-35b-a3b
// marcado, las dos filas salían casi iguales — la en vigor llevaba un fondo de
// acento parecido al de la seleccionada. Solo la marcada debe llevar el
// resaltado; la en vigor se señala con una etiqueta discreta.
describe('la fila en vigor no parece seleccionada', () => {
  test('solo la marcada lleva la marca; la en vigor muestra «En uso»', () => {
    selectPairForTurn({ providerId: 'local', model: 'ornith' }, null);
    open();
    // Al abrir, lo en vigor entra marcado: una sola fila con resaltado.
    expect(row('ornith').className).toContain('is-marked');
    expect(row('mimo').className).not.toContain('is-marked');

    click(row('mimo'));
    expect(row('mimo').className).toContain('is-marked');
    expect(row('mimo').textContent).not.toContain('En uso');
    // La que quedó en vigor pierde la marca y conserva solo su señal.
    expect(row('ornith').className).not.toContain('is-marked');
    expect(row('ornith').className).toContain('is-active');
    expect(row('ornith').textContent).toContain('En uso');
  });

  test('la etiqueta de la fila en vigor sigue el idioma', () => {
    selectPairForTurn({ providerId: 'local', model: 'ornith' }, null);
    open();
    click(row('mimo'));
    expect(row('ornith').textContent).toContain('En uso');

    app.locale = 'en';
    flushSync();
    expect(row('ornith').textContent).toContain('In use');
    expect(row('ornith').textContent).not.toContain('En uso');
  });
});
