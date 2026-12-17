// Lote 241: the research card's wire shape is read in ONE place — the socket
// frame and the saved `card.json` the new route serves share it — and the
// phase labels the server sends in Spanish are translated here.

import { describe, expect, test } from 'bun:test';
import { parseResearchCard, researchPhaseLabel } from './researchCard';
import { copyFor } from './i18n';

const runningFrame = {
  type: 'research_card',
  session_id: 's1',
  state: 'running',
  canvasRef: 'research:run-9',
  planSummary: null,
  askId: null,
  reportTitle: null,
  takeaway: null,
  phases: [
    {
      icon: '🔎',
      label: 'Búsqueda',
      summary: '6 fuentes sobre X',
      elapsedS: 12,
      status: 'done',
      queries: ['mega-fit alternatives'],
      sources: [1, 2],
      note: 'Voy a buscar alternativas',
    },
  ],
  stats: { toolCalls: 3, budget: 40, sources: 6 },
  steps: [{ text: '¿Cuánta corriente por pin?', done: true }],
  sources: [{ n: 1, url: 'https://molex.com/mega-fit', title: 'Mega-Fit' }],
  reportMarkdown: null,
  planMarkdown: '- [x] ¿Cuánta corriente por pin?',
};

describe('parseResearchCard', () => {
  test('reads the journey fields of a current card', () => {
    const card = parseResearchCard(runningFrame);
    expect(card).not.toBeNull();
    expect(card!.session_id).toBe('s1');
    expect(card!.state).toBe('running');
    expect(card!.phases[0].queries).toEqual(['mega-fit alternatives']);
    expect(card!.phases[0].sources).toEqual([1, 2]);
    expect(card!.phases[0].note).toBe('Voy a buscar alternativas');
  });

  test('tolerates an old card without the new fields', () => {
    const old = JSON.parse(JSON.stringify(runningFrame));
    delete old.phases[0].queries;
    delete old.phases[0].sources;
    delete old.phases[0].note;
    const card = parseResearchCard(old);
    expect(card).not.toBeNull();
    expect(card!.phases[0].queries).toEqual([]);
    expect(card!.phases[0].sources).toEqual([]);
    expect(card!.phases[0].note).toBeNull();
    // And everything that was always there still reads.
    expect(card!.phases[0].summary).toBe('6 fuentes sobre X');
    expect(card!.stats.toolCalls).toBe(3);
    expect(card!.steps[0].done).toBe(true);
  });

  test('tolerates missing and malformed pieces instead of throwing', () => {
    const card = parseResearchCard({ session_id: 's1', state: 'done' });
    expect(card).not.toBeNull();
    expect(card!.state).toBe('done');
    expect(card!.phases).toEqual([]);
    expect(card!.sources).toEqual([]);
    expect(card!.steps).toEqual([]);
    expect(card!.reportMarkdown).toBeNull();

    expect(parseResearchCard(null)).toBeNull();
    expect(parseResearchCard('nope')).toBeNull();
    expect(parseResearchCard(42)).toBeNull();
  });

  test('an unknown state reads as running, as the socket reader always did', () => {
    const card = parseResearchCard({ session_id: 's1', state: 'whatever' });
    expect(card!.state).toBe('running');
  });

  test('a phase with garbage fields still yields a phase', () => {
    const card = parseResearchCard({
      session_id: 's1',
      phases: [{ icon: 7, label: null, summary: {}, elapsedS: 'x', status: 'active', queries: 'no', sources: [1, 'a', 2], note: 5 }],
    });
    expect(card!.phases.length).toBe(1);
    expect(card!.phases[0].icon).toBe('7');
    expect(card!.phases[0].status).toBe('active');
    expect(card!.phases[0].queries).toEqual([]);
    expect(card!.phases[0].sources).toEqual([1, 2]);
    expect(card!.phases[0].note).toBeNull();
  });
});

describe('researchPhaseLabel', () => {
  test('translates the server’s Spanish labels in both locales', () => {
    const es = copyFor('es');
    const en = copyFor('en');
    expect(researchPhaseLabel('Plan', es)).toBe('Plan');
    expect(researchPhaseLabel('Búsqueda', es)).toBe('Búsqueda');
    expect(researchPhaseLabel('Lectura', es)).toBe('Lectura');
    expect(researchPhaseLabel('Informe', es)).toBe('Informe');
    expect(researchPhaseLabel('Plan', en)).toBe('Plan');
    expect(researchPhaseLabel('Búsqueda', en)).toBe('Search');
    expect(researchPhaseLabel('Lectura', en)).toBe('Reading');
    expect(researchPhaseLabel('Informe', en)).toBe('Report');
  });

  test('a label the server did not send in Spanish passes through', () => {
    expect(researchPhaseLabel('Revisión', copyFor('en'))).toBe('Revisión');
  });
});
