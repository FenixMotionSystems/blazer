// Lote 241: after a reload no live research card exists, and the persisted
// report message is all that is left of the run. openReportCanvas must open
// the report at once (the panel must not wait on a fetch) and then complete
// it with the run's saved card from GET /api/research/{id}/cards — silently,
// on every failure path.

import { beforeEach, describe, expect, test } from 'bun:test';
import { flushSync } from '$lib/testing/svelte-client';
import { app, openReportCanvas } from './app.svelte';
import { createEmptyCanvas, type CanvasState, type ChatMessage, type ResearchCardData } from '$lib/types';

const REPORT = '# Alternativas al Mega-Fit\n\nLa respuesta corta es Micro-Fit+.';

function message(content: string = REPORT): ChatMessage {
  return {
    id: 'm1',
    role: 'assistant',
    content,
    timestamp: '12:00',
    done: true,
    kind: 'research_report',
  } as ChatMessage;
}

function savedCard(reportMarkdown: string, over: Record<string, unknown> = {}): Record<string, unknown> {
  return {
    session_id: 's1',
    state: 'done',
    canvasRef: 'research:run-9',
    reportTitle: 'Alternativas al Mega-Fit',
    phases: [
      {
        icon: '🔎',
        label: 'Búsqueda',
        summary: '6 fuentes',
        elapsedS: 12,
        status: 'done',
        queries: ['mega-fit alternatives'],
        sources: [1],
        note: 'Voy a buscar',
      },
    ],
    stats: { toolCalls: 3, budget: 40, sources: 1 },
    steps: [],
    sources: [{ n: 1, url: 'https://molex.com/mega-fit', title: 'Mega-Fit' }],
    reportMarkdown,
    planMarkdown: '- [x] ¿Cuánta corriente?',
    ...over,
  };
}

/** A fetch that answers the cards route with `body` and 503 elsewhere. */
function stubCardsFetch(body: unknown, status = 200): void {
  globalThis.fetch = (async (input: RequestInfo | URL) => {
    const url = String(input);
    if (url.includes('/api/research/') && url.endsWith('/cards')) {
      return new Response(JSON.stringify(body), { status });
    }
    return new Response('{}', { status: 503 });
  }) as unknown as typeof fetch;
}

async function settle(): Promise<void> {
  for (let i = 0; i < 5; i++) {
    await new Promise((resolve) => setTimeout(resolve, 0));
    flushSync();
  }
}

function activeDoc(): CanvasState['canvases'][number] | null {
  const canvas = app.canvas as CanvasState;
  return canvas.canvases.find((c) => c.id === canvas.activeCanvasId) ?? null;
}

beforeEach(() => {
  localStorage.clear();
  app.locale = 'es';
  app.activeChatId = 's1';
  app.researchCard = null;
  app.messages = [];
  app.canvas = createEmptyCanvas() as CanvasState;
});

describe('openReportCanvas tras recargar', () => {
  test('abre el informe ya y completa después con la tarjeta guardada', async () => {
    stubCardsFetch([savedCard(REPORT)]);
    openReportCanvas(message());

    // Synchronously: the plain report is already open — no waiting.
    const immediate = activeDoc();
    expect(immediate).not.toBeNull();
    expect(immediate!.id).toBe('research-report:m1');
    expect(immediate!.research).toBeUndefined();
    expect((app.canvas as CanvasState).active).toBe(true);

    await settle();

    // Then the saved card completes the document with its four views.
    const doc = activeDoc();
    expect(doc!.research).toBeDefined();
    const research = doc!.research as ResearchCardData;
    expect(research.canvasRef).toBe('research:run-9');
    expect(research.phases[0].queries).toEqual(['mega-fit alternatives']);
    expect(research.phases[0].note).toBe('Voy a buscar');
    expect(doc!.content).toContain('Micro-Fit+');
    expect(doc!.content).toContain('molex.com');
  });

  test('la comparación del informe ignora espacios de los bordes', async () => {
    stubCardsFetch([savedCard(`  ${REPORT}\n\n`)]);
    openReportCanvas(message());
    await settle();
    expect(activeDoc()!.research).toBeDefined();
  });

  test('si la petición falla, el informe solo se queda como está, sin error', async () => {
    stubCardsFetch([], 503);
    openReportCanvas(message());
    await settle();
    const doc = activeDoc();
    expect(doc).not.toBeNull();
    expect(doc!.research).toBeUndefined();
    expect(doc!.content).toContain('Micro-Fit+');
  });

  test('si ninguna tarjeta es de este informe, no se abre la equivocada', async () => {
    stubCardsFetch([savedCard('# Otro informe\n\nOtro contenido.')]);
    openReportCanvas(message());
    await settle();
    expect(activeDoc()!.research).toBeUndefined();
  });

  test('una tarjeta viva de OTRO informe no se abre en su lugar', async () => {
    app.researchCard = {
      ...savedCard('# Otro informe\n\nOtro contenido.'),
      session_id: 's1',
    } as unknown as ResearchCardData;
    stubCardsFetch([savedCard(REPORT)]);
    openReportCanvas(message());
    await settle();
    // The standalone document opened (not the live card's canvasRef) and the
    // saved card of THIS report completed it.
    const doc = activeDoc();
    expect(doc!.id).toBe('research-report:m1');
    expect(doc!.research).toBeDefined();
  });

  test('una tarjeta viva de ESTE informe sigue siendo la mejor puerta', async () => {
    const live = {
      ...savedCard(REPORT),
      session_id: 's1',
    } as unknown as ResearchCardData;
    app.researchCard = live;
    // No fetch needed: the live card opens directly.
    globalThis.fetch = (async () => new Response('{}', { status: 503 })) as unknown as typeof fetch;
    openReportCanvas(message());
    const canvas = app.canvas as CanvasState;
    expect(canvas.activeCanvasId).toBe('research:run-9');
    expect(activeDoc()!.research).toBeDefined();
  });

  test('sin conversación activa no se pide nada y el informe abre igual', async () => {
    app.activeChatId = null;
    let asked = false;
    globalThis.fetch = (async () => {
      asked = true;
      return new Response('[]', { status: 200 });
    }) as unknown as typeof fetch;
    openReportCanvas(message());
    await settle();
    expect(asked).toBe(false);
    expect(activeDoc()).not.toBeNull();
  });
});
