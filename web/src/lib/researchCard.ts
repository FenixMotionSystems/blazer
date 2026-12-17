// The research card's wire shape, read in ONE place.
//
// Two doors lead to the same card: the `research_card` socket frame and the
// saved `card.json` that `GET /api/research/{id}/cards` serves after a
// reload. Both are read here, defensively — a card saved before the journey
// fields (queries · sources · note) existed must still parse, because an old
// file is still a run worth showing. The phase labels the server sends in
// Spanish are translated here too, so every surface spells them the same way.

import type { ResearchCardData, ResearchPhase, ResearchSource, ResearchStep } from '$lib/types';
import { copyFor } from '$lib/i18n';

type Copy = ReturnType<typeof copyFor>;

function asRecord(value: unknown): Record<string, unknown> | null {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : null;
}

function str(value: unknown): string {
  if (typeof value === 'string') return value;
  if (value === null || value === undefined) return '';
  return String(value);
}

function strOrNull(value: unknown): string | null {
  return typeof value === 'string' ? value : null;
}

function num(value: unknown): number {
  const n = Number(value);
  return Number.isFinite(n) ? n : 0;
}

function strList(value: unknown): string[] {
  return Array.isArray(value) ? value.filter((v): v is string => typeof v === 'string') : [];
}

function numList(value: unknown): number[] {
  if (!Array.isArray(value)) return [];
  return value.map((v) => Number(v)).filter((n) => Number.isFinite(n));
}

function parsePhase(raw: unknown): ResearchPhase {
  const p = asRecord(raw);
  if (!p) {
    return { icon: '•', label: '', summary: '', elapsedS: 0, status: 'done', queries: [], sources: [], note: null };
  }
  return {
    icon: p.icon === null || p.icon === undefined ? '•' : str(p.icon),
    label: str(p.label),
    summary: str(p.summary),
    elapsedS: num(p.elapsedS),
    status: p.status === 'active' ? 'active' : 'done',
    queries: strList(p.queries),
    sources: numList(p.sources),
    note: strOrNull(p.note),
  };
}

/** Read one research card off the wire — a socket frame or a saved
 *  `card.json`. `null` only when the payload is not an object at all. */
export function parseResearchCard(raw: unknown): ResearchCardData | null {
  const msg = asRecord(raw);
  if (!msg) return null;
  const rawState = msg.state;
  const stats = asRecord(msg.stats);
  const steps: ResearchStep[] = Array.isArray(msg.steps)
    ? msg.steps
        .map((s) => {
          const record = asRecord(s);
          return {
            text: str(record?.text),
            done: Boolean(record?.done),
          };
        })
        .filter((s) => s.text.length > 0)
    : [];
  const sources: ResearchSource[] = Array.isArray(msg.sources)
    ? msg.sources.map((s) => {
        const record = asRecord(s);
        return {
          n: num(record?.n),
          url: str(record?.url),
          title: strOrNull(record?.title),
        };
      })
    : [];
  return {
    session_id: str(msg.session_id),
    state: rawState === 'plan' || rawState === 'done' ? rawState : 'running',
    canvasRef: str(msg.canvasRef),
    planSummary: strOrNull(msg.planSummary),
    askId: strOrNull(msg.askId),
    reportTitle: strOrNull(msg.reportTitle),
    takeaway: strOrNull(msg.takeaway),
    phases: Array.isArray(msg.phases) ? msg.phases.map(parsePhase) : [],
    stats: {
      toolCalls: num(stats?.toolCalls),
      budget: num(stats?.budget),
      sources: num(stats?.sources),
    },
    steps,
    sources,
    reportMarkdown: strOrNull(msg.reportMarkdown),
    planMarkdown: strOrNull(msg.planMarkdown),
  };
}

/** The phase labels arrive from the server in Spanish («Plan», «Búsqueda»,
 *  «Lectura», «Informe»); the web spells them in the reader's language. A
 *  label that is not one of those passes through untouched. */
export function researchPhaseLabel(label: string, copy: Copy): string {
  switch (label.trim()) {
    case 'Plan':
      return copy.researchPhasePlan;
    case 'Búsqueda':
      return copy.researchPhaseSearch;
    case 'Lectura':
      return copy.researchPhaseReading;
    case 'Informe':
      return copy.researchPhaseReport;
    default:
      return label;
  }
}
