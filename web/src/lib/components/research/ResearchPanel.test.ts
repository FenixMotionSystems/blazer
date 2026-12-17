// Lote 241: the research panel's four views. The tab the run opens on, the
// respect for a tab the person picked, the jump to the report when the run
// finishes, sources that are only links when they are http(s), and the "N
// más" button on a phase's source grid.

import { beforeEach, describe, expect, test } from 'bun:test';
import { flushSync, mount, stubFetch, target } from '$lib/testing/svelte-client';
import { reactiveProps } from '$lib/testing/reactiveProps.svelte';
import type { CanvasSnapshot, ResearchCardData, ResearchPhase } from '$lib/types';
import { app } from '$lib/stores/app.svelte';

const ResearchPanel = (await import('./ResearchPanel.svelte')).default;

function phase(over: Partial<ResearchPhase> = {}): ResearchPhase {
  return {
    icon: '🔎',
    label: 'Búsqueda',
    summary: '6 fuentes sobre X',
    elapsedS: 12,
    status: 'done',
    ...over,
  };
}

function card(
  state: 'plan' | 'running' | 'done',
  over: Partial<ResearchCardData> = {},
): ResearchCardData {
  return {
    session_id: 's1',
    state,
    canvasRef: 'research:run-9',
    planSummary: null,
    askId: null,
    reportTitle: state === 'done' ? 'Alternativas' : null,
    takeaway: null,
    phases: [phase()],
    stats: { toolCalls: 3, budget: 40, sources: 2 },
    steps: [
      { text: '¿Cuánta corriente por pin?', done: true },
      { text: '¿Qué familias existen?', done: false },
    ],
    sources: [
      { n: 1, url: 'https://www.molex.com/mega-fit', title: 'Mega-Fit Power Connectors' },
      { n: 2, url: 'https://jst-connector.com/xhp5', title: null },
    ],
    reportMarkdown: state === 'done' ? '# Alternativas\n\nEl informe.' : null,
    planMarkdown: '- [x] ¿Cuánta corriente por pin?\n- [ ] ¿Qué familias existen?',
    ...over,
  };
}

function snapshot(research: ResearchCardData): CanvasSnapshot {
  return {
    id: research.canvasRef,
    title: 'Investigación',
    type: 'markdown',
    content: research.reportMarkdown ?? '# En curso',
    createdAt: 1,
    research,
  };
}

function mountPanel(research: ResearchCardData): { host: HTMLElement; props: { snapshot: CanvasSnapshot } } {
  const host = target();
  const props = reactiveProps<{ snapshot: CanvasSnapshot }>({ snapshot: snapshot(research) });
  mount(ResearchPanel, { target: host, props });
  flushSync();
  return { host, props };
}

function tabButton(host: HTMLElement, tab: string): HTMLButtonElement {
  const found = host.querySelector(`[data-tab="${tab}"]`) as HTMLButtonElement | null;
  if (!found) throw new Error(`no tab ${tab}: ${host.innerHTML.slice(0, 300)}`);
  return found;
}

function selectedTab(host: HTMLElement): string | null {
  return host.querySelector('[role="tab"][aria-selected="true"]')?.getAttribute('data-tab') ?? null;
}

function click(element: HTMLElement): void {
  element.dispatchEvent(new MouseEvent('click', { bubbles: true }));
  flushSync();
}

beforeEach(() => {
  stubFetch();
  localStorage.clear();
  app.locale = 'es';
  app.theme = 'dark';
});

describe('la pestaña inicial sigue el estado del run', () => {
  test('plan abre en Plan', () => {
    const { host } = mountPanel(card('plan'));
    expect(selectedTab(host)).toBe('plan');
  });

  test('running abre en Razonamiento', () => {
    const { host } = mountPanel(card('running'));
    expect(selectedTab(host)).toBe('reasoning');
  });

  test('done abre en Informe', () => {
    const { host } = mountPanel(card('done'));
    expect(selectedTab(host)).toBe('report');
  });

  test('Informe está desactivada hasta que el informe existe', () => {
    const { host } = mountPanel(card('running'));
    expect(tabButton(host, 'report').disabled).toBe(true);
    const done = mountPanel(card('done'));
    expect(tabButton(done.host, 'report').disabled).toBe(false);
  });
});

describe('la elección de la persona se respeta, y done va a Informe', () => {
  test('elegir otra pestaña se mantiene mientras el estado no cambie', () => {
    const { host } = mountPanel(card('running'));
    click(tabButton(host, 'plan'));
    expect(selectedTab(host)).toBe('plan');
    // The card streams again — same state — and the choice stays.
    click(tabButton(host, 'sources'));
    expect(selectedTab(host)).toBe('sources');
  });

  test('al pasar a done va a Informe aunque se hubiera elegido otra', () => {
    const { host, props } = mountPanel(card('running'));
    click(tabButton(host, 'plan'));
    expect(selectedTab(host)).toBe('plan');

    props.snapshot = snapshot(card('done'));
    flushSync();
    expect(selectedTab(host)).toBe('report');
  });

  test('las flechas izquierda y derecha recorren las pestañas', () => {
    const { host } = mountPanel(card('running'));
    expect(selectedTab(host)).toBe('reasoning');

    // Key events go to the focused tab, as they would from a keyboard.
    tabButton(host, 'reasoning').dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowRight', bubbles: true }));
    flushSync();
    expect(selectedTab(host)).toBe('sources');

    tabButton(host, 'sources').dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowLeft', bubbles: true }));
    flushSync();
    expect(selectedTab(host)).toBe('reasoning');
  });
});

describe('la vista de razonamiento', () => {
  test('muestra la nota, lo buscado y las fuentes de la fase', () => {
    const research = card('running', {
      phases: [
        phase({
          note: 'Voy a buscar alternatives',
          queries: ['mega-fit alternatives', 'xhp-5'],
          sources: [1, 2],
        }),
      ],
    });
    const { host } = mountPanel(research);
    click(tabButton(host, 'reasoning'));

    expect(host.textContent).toContain('Voy a buscar alternatives');
    expect(host.textContent).toContain('mega-fit alternatives');
    expect(host.textContent).toContain('xhp-5');
    // The phase's sources render as chips with the domain without www.
    expect(host.textContent).toContain('molex.com');
    expect(host.textContent).not.toContain('www.molex.com');
  });

  test('sin nota se ve el summary de siempre', () => {
    const research = card('running', { phases: [phase({ note: null, summary: 'Resumen de la fase' })] });
    const { host } = mountPanel(research);
    click(tabButton(host, 'reasoning'));
    expect(host.textContent).toContain('Resumen de la fase');
  });

  test('la nota nunca se inyecta como HTML sin escapar', () => {
    const research = card('running', {
      phases: [phase({ note: '<img src=x onerror=alert(1)> texto' })],
    });
    const { host } = mountPanel(research);
    click(tabButton(host, 'reasoning'));
    expect(host.querySelector('.phase-note img')).toBeNull();
    expect(host.textContent).toContain('texto');
  });

  test('la etiqueta de la fase se traduce', () => {
    app.locale = 'en';
    const { host } = mountPanel(card('running'));
    click(tabButton(host, 'reasoning'));
    expect(host.querySelector('.phase-label')?.textContent).toBe('Search');
  });

  test('la fase activa lleva el indicador de trabajo', () => {
    const research = card('running', { phases: [phase({ status: 'active' })] });
    const { host } = mountPanel(research);
    click(tabButton(host, 'reasoning'));
    expect(host.querySelector('.phase.active .phase-spinner')).not.toBeNull();
  });

  test('más de 6 fuentes de una fase se pliegan tras un botón «N más»', () => {
    const many = Array.from({ length: 9 }, (_, i) => ({
      n: i + 1,
      url: `https://site-${i}.example/page`,
      title: `Page ${i}`,
    }));
    const research = card('running', {
      phases: [phase({ sources: many.map((s) => s.n) })],
      sources: many,
    });
    const { host } = mountPanel(research);
    click(tabButton(host, 'reasoning'));

    const chips = () => host.querySelectorAll('.phase-sources .source-chip').length;
    expect(chips()).toBe(6);
    const more = host.querySelector('.more-btn') as HTMLButtonElement | null;
    expect(more).not.toBeNull();
    expect(more!.textContent).toContain('3');

    click(more!);
    expect(chips()).toBe(9);
  });
});

describe('la vista de fuentes', () => {
  test('cuenta páginas y sitios, y solo http(s) son enlaces', () => {
    const research = card('done', {
      sources: [
        { n: 1, url: 'https://www.molex.com/mega-fit', title: 'Mega-Fit' },
        { n: 2, url: 'https://molex.com/other', title: 'Other' },
        { n: 3, url: 'javascript:alert(1)', title: 'Trampa' },
      ],
    });
    const { host } = mountPanel(research);
    click(tabButton(host, 'sources'));

    // 3 pages from 2 sites: molex.com twice (www. stripped) and the
    // javascript: one, which never becomes a link.
    expect(host.textContent).toContain('3 páginas de 2 sitios');
    const anchors = Array.from(host.querySelectorAll('.sources-list a.source-chip'));
    expect(anchors.length).toBe(2);
    for (const anchor of anchors) {
      expect(anchor.getAttribute('rel')).toBe('noopener noreferrer');
      expect(anchor.getAttribute('target')).toBe('_blank');
      expect(anchor.getAttribute('href')).toMatch(/^https?:\/\//);
    }
    // The javascript: source is text, never an anchor.
    expect(host.querySelector('a[href^="javascript:"]')).toBeNull();
    expect(host.textContent).toContain('Trampa');
  });

  test('una tarjeta vieja sin los campos nuevos no rompe la vista', () => {
    const oldPhase = { ...phase() };
    delete oldPhase.queries;
    delete oldPhase.sources;
    delete oldPhase.note;
    const { host } = mountPanel(card('done', { phases: [oldPhase] }));
    click(tabButton(host, 'reasoning'));
    expect(host.textContent).toContain('6 fuentes sobre X');
    click(tabButton(host, 'sources'));
    expect(host.querySelectorAll('.sources-list .source-chip').length).toBe(2);
  });
});

describe('la vista de plan', () => {
  test('muestra el plan y cuántas sub-preguntas están cerradas', () => {
    const { host } = mountPanel(card('plan'));
    expect(host.textContent).toContain('1 de 2 sub-preguntas cerradas');
  });
});
