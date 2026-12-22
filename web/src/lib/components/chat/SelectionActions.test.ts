// Encargo 268: the floating «Citar / Pregunta aparte» button over a selection
// in an assistant reply. The DOM selection is faked: what is pinned here is when
// the button shows, where it goes, what it hands back and when it gets out of
// the way.

import { beforeEach, describe, expect, test } from 'bun:test';
import { flushSync, mount, tick } from '$lib/testing/svelte-client';
import SelectionActions from './SelectionActions.svelte';
import { app } from '$lib/stores/app.svelte';

interface FakeRect {
  top: number;
  bottom: number;
  left: number;
  right: number;
  width: number;
  height: number;
}

let quoted: string[] = [];
let aside: string[] = [];
let host: HTMLElement;
let answerNode: Text;
let userNode: Text;
let fakeSelection: {
  isCollapsed: boolean;
  rangeCount: number;
  anchorNode: Node | null;
  getRangeAt: (i: number) => { startContainer: Node; getBoundingClientRect: () => FakeRect };
  toString: () => string;
};

const rectAt = (over: Partial<FakeRect> = {}): FakeRect => ({
  top: 300,
  bottom: 320,
  left: 400,
  right: 600,
  width: 200,
  height: 20,
  ...over,
});

function selectIn(node: Node, text: string, rect: FakeRect = rectAt()): void {
  fakeSelection = {
    isCollapsed: false,
    rangeCount: 1,
    anchorNode: node,
    getRangeAt: () => ({ startContainer: node, getBoundingClientRect: () => rect }),
    toString: () => text,
  };
}

function collapse(): void {
  fakeSelection = {
    isCollapsed: true,
    rangeCount: 1,
    anchorNode: null,
    getRangeAt: () => ({ startContainer: document.body, getBoundingClientRect: () => rectAt() }),
    toString: () => '',
  };
}

async function settle(): Promise<void> {
  for (let i = 0; i < 3; i += 1) {
    flushSync();
    await tick();
  }
  flushSync();
}

async function release(): Promise<void> {
  document.dispatchEvent(new MouseEvent('mouseup', { bubbles: true, cancelable: true }));
  await settle();
}

function button(): HTMLElement | null {
  return document.querySelector<HTMLElement>('.sel-actions');
}

function labels(): string[] {
  return [...document.querySelectorAll<HTMLButtonElement>('.sel-actions .sel-btn')].map(
    (el) => el.textContent?.trim() ?? '',
  );
}

beforeEach(() => {
  quoted = [];
  aside = [];
  app.locale = 'es';
  collapse();
  // The real selection is replaced by the fake one for every test.
  (window as any).getSelection = () => fakeSelection;

  document.body.innerHTML = '';
  // Own mount point: the shared `target()` helper wipes document.body, which
  // would detach the transcript host and stop its events from reaching the
  // document-level listeners the component lives on.
  const mountPoint = document.createElement('div');
  document.body.appendChild(mountPoint);
  host = document.createElement('div');
  const answer = document.createElement('div');
  answer.className = 'msg-wrap assistant';
  answerNode = document.createTextNode('una respuesta del asistente');
  answer.appendChild(answerNode);
  const user = document.createElement('div');
  user.className = 'msg-wrap user';
  userNode = document.createTextNode('un mensaje mio');
  user.appendChild(userNode);
  host.appendChild(answer);
  host.appendChild(user);
  document.body.appendChild(host);

  mount(SelectionActions, {
    target: mountPoint,
    props: {
      container: host,
      onquote: (text: string) => quoted.push(text),
      onaside: (text: string) => aside.push(text),
    },
  });
  flushSync();
});

describe('cuándo aparece el botón', () => {
  test('al soltar una selección dentro de una respuesta del asistente', async () => {
    expect(button()).toBeNull();
    selectIn(answerNode, 'una respuesta');
    await release();
    expect(button()).not.toBeNull();
    expect(labels()).toEqual(['Citar', 'Pregunta aparte']);
  });

  test('no aparece para una selección en un mensaje propio', async () => {
    selectIn(userNode, 'un mensaje mio');
    await release();
    expect(button()).toBeNull();
  });

  test('no aparece con la selección colapsada', async () => {
    collapse();
    await release();
    expect(button()).toBeNull();
  });

  test('no aparece si el texto seleccionado es solo espacio', async () => {
    selectIn(answerNode, '  \n ');
    await release();
    expect(button()).toBeNull();
  });

  test('los nombres cambian con el idioma', async () => {
    app.locale = 'en';
    selectIn(answerNode, 'an answer');
    await release();
    expect(labels()).toEqual(['Quote', 'Side question']);
  });
});

describe('qué hace el botón', () => {
  test('«Citar» entrega el texto normalizado y se esconde', async () => {
    selectIn(answerNode, '\n\nuna respuesta\r\ndel asistente\n\n\n');
    await release();
    const cite = document.querySelectorAll<HTMLButtonElement>('.sel-actions .sel-btn')[0];
    cite.click();
    await settle();
    expect(quoted).toEqual(['una respuesta\ndel asistente']);
    expect(button()).toBeNull();
  });

  test('«Pregunta aparte» entrega el mismo texto por su propio camino', async () => {
    selectIn(answerNode, 'una respuesta');
    await release();
    const side = document.querySelectorAll<HTMLButtonElement>('.sel-actions .sel-btn')[1];
    side.click();
    await settle();
    expect(aside).toEqual(['una respuesta']);
    expect(quoted).toEqual([]);
    expect(button()).toBeNull();
  });

  test('no estorba al copiar: ningún evento de la selección se cancela', async () => {
    selectIn(answerNode, 'una respuesta');
    const event = new MouseEvent('mouseup', { bubbles: true, cancelable: true });
    document.dispatchEvent(event);
    await settle();
    expect(event.defaultPrevented).toBe(false);
  });
});

describe('cuándo se esconde', () => {
  test('al pulsar Escape', async () => {
    selectIn(answerNode, 'una respuesta');
    await release();
    expect(button()).not.toBeNull();
    document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
    await settle();
    expect(button()).toBeNull();
  });

  test('al hacer scroll', async () => {
    selectIn(answerNode, 'una respuesta');
    await release();
    expect(button()).not.toBeNull();
    host.dispatchEvent(new Event('scroll'));
    await settle();
    expect(button()).toBeNull();
  });

  test('cuando la selección se suelta (colapsa)', async () => {
    selectIn(answerNode, 'una respuesta');
    await release();
    expect(button()).not.toBeNull();
    collapse();
    document.dispatchEvent(new Event('selectionchange'));
    await settle();
    expect(button()).toBeNull();
  });

  test('al pulsar fuera del botón', async () => {
    selectIn(answerNode, 'una respuesta');
    await release();
    expect(button()).not.toBeNull();
    document.body.dispatchEvent(new MouseEvent('mousedown', { bubbles: true }));
    await settle();
    expect(button()).toBeNull();
  });
});

describe('dónde se coloca', () => {
  test('encima de la selección, centrada, sin taparla', async () => {
    selectIn(answerNode, 'una respuesta', rectAt());
    await release();
    const el = button()!;
    const top = parseFloat(el.style.top);
    const left = parseFloat(el.style.left);
    // happy-dom mide el botón en 0×0: con eso, encima quiere decir top + alto <= rect.top
    expect(top).toBeLessThanOrEqual(300);
    expect(left).toBe(500); // centro de 400..600 con ancho 0
  });

  test('debajo cuando arriba no cabe', async () => {
    selectIn(answerNode, 'una respuesta', rectAt({ top: 4, bottom: 24 }));
    await release();
    const el = button()!;
    expect(parseFloat(el.style.top)).toBe(24 + 8);
  });

  test('dentro de la pantalla por la izquierda', async () => {
    selectIn(answerNode, 'una respuesta', rectAt({ left: 0, right: 40 }));
    await release();
    const el = button()!;
    expect(parseFloat(el.style.left)).toBeGreaterThanOrEqual(8);
  });
});
