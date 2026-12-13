// Lote 225, decisión 10.3: la pregunta puede ser una de hasta cuatro, cada opción
// lleva su descripción, y la que tiene dibujo lo enseña al lado. El HTML va en un
// marco aislado (`sandbox=""`, CSP sin red); el texto, tal cual.

import { afterEach, beforeEach, describe, expect, test } from 'bun:test';
import { flushSync, mount, target, unmount } from '$lib/testing/svelte-client';
import AgentQuestion from './AgentQuestion.svelte';
import type { AgentQuestion as AgentQuestionData } from '$lib/askUser';
import { app } from '$lib/stores/app.svelte';

function question(overrides: Partial<AgentQuestionData> = {}): AgentQuestionData {
  return {
    id: 'q1',
    text: '¿Qué maqueta prefieres?',
    header: 'Diseño',
    place: { number: 2, total: 3 },
    multiple: false,
    options: [
      { label: 'Una columna', description: 'estrecha' },
      { label: 'Dos columnas', preview: { kind: 'text', content: '┌──┬──┐\n│ a│ b│\n└──┴──┘' } },
    ],
    allowFreeform: true,
    ...overrides,
  };
}

let answers: Array<{ answer: string; selected?: number[] }> = [];
let card: any = null;

function show(data: AgentQuestionData | null): HTMLElement {
  const el = target();
  card = mount(AgentQuestion, {
    target: el,
    props: {
      question: data,
      onanswer: (answer: string, selected?: number[]) => answers.push({ answer, selected }),
    },
  });
  flushSync();
  return el;
}

beforeEach(() => {
  app.locale = 'es';
});

afterEach(() => {
  if (card) unmount(card);
  card = null;
  answers = [];
  app.locale = 'es';
});

describe('la tarjeta de la pregunta', () => {
  test('dice el sitio en la llamada y la cabecera', () => {
    const el = show(question());
    const head = el.querySelector('.ask-head')?.textContent ?? '';
    expect(head).toContain('Diseño');
    expect(head).toContain('2 de 3');
  });

  test('cada opción lleva lo que significa', () => {
    const el = show(question());
    const labels = [...el.querySelectorAll('.ask-btn')].map((b) => b.textContent);
    expect(labels[0]).toContain('Una columna');
    expect(labels[0]).toContain('estrecha');
  });

  test('el dibujo de texto se enseña tal cual, en su columna', () => {
    const el = show(question());
    const pre = el.querySelector('.ask-drawing-text');
    expect(pre?.textContent).toBe('┌──┬──┐\n│ a│ b│\n└──┴──┘');
    expect(el.querySelector('iframe')).toBeNull();
  });

  test('el dibujo HTML va en un iframe sin scripts y con la red cerrada', () => {
    const html: AgentQuestionData = question({
      options: [
        {
          label: 'Una tarjeta',
          preview: { kind: 'html', content: '<div class="card">hola</div>' },
        },
      ],
    });
    const el = show(html);
    const frame = el.querySelector('iframe') as HTMLIFrameElement | null;
    expect(frame).not.toBeNull();
    // `sandbox=""` es lo que deja el marco sin scripts, sin formularios y sin
    // origen propio: la página del modelo no alcanza ni esta página ni su red.
    expect(frame?.getAttribute('sandbox')).toBe('');
    expect(frame?.getAttribute('srcdoc')).toContain('<div class="card">hola</div>');
    expect(frame?.getAttribute('srcdoc')).toContain("default-src 'none'");
    expect(el.querySelector('.ask-drawing-text')).toBeNull();
  });

  test('una opción se contesta con un clic y viaja con su fila', () => {
    const el = show(question());
    const buttons = [...el.querySelectorAll('.ask-btn')] as HTMLButtonElement[];
    buttons[1].click();
    flushSync();
    expect(answers).toEqual([{ answer: 'Dos columnas', selected: [1] }]);
  });

  test('una pregunta de varias respuestas marca casillas y manda las marcadas', () => {
    const several = question({
      multiple: true,
      options: [{ label: 'pruebas' }, { label: 'docs' }, { label: 'informe' }],
    });
    const el = show(several);
    const buttons = [...el.querySelectorAll('.ask-btn')] as HTMLButtonElement[];
    const send = () => el.querySelector('.ask-send') as HTMLButtonElement;
    expect(send().disabled).toBe(true);

    buttons[0].click();
    buttons[2].click();
    flushSync();
    expect(answers).toEqual([]);
    expect(send().disabled).toBe(false);

    send().click();
    flushSync();
    expect(answers).toEqual([{ answer: 'pruebas, informe', selected: [0, 2] }]);
  });

  test('la tarjeta habla el idioma de la pantalla', () => {
    app.locale = 'en';
    const el = show(question());
    const head = el.querySelector('.ask-head')?.textContent ?? '';
    expect(head).toContain('The agent asks');
    expect(head).toContain('2 of 3');
  });

  test('sin pregunta no se pinta nada', () => {
    const el = show(null);
    expect(el.querySelector('.ask')).toBeNull();
  });
});
