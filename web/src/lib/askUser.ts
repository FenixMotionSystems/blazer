import { uniqueBy } from '$lib/unique';

// A question the agent asked with ask_user and is waiting on. The server sends
// it as `ask_user_question`; before 2026-10-31 nothing on the page read that
// message, so the question never appeared and the agent waited forever.
//
// Decision 10.3 gave the question two more things: a call may ask one to four
// of them (the server sends them one at a time, each saying where it sits), and
// every option may carry a drawing of its own — plain text, or a small HTML
// page the web shows inside an isolated frame.

/** One answer to pick from, with what it means and the drawing that explains it. */
export interface AgentQuestionOption {
  label: string;
  description?: string;
  preview?: AgentPreview;
}

/** The drawing of one option. `text` is a character mockup; `html` is a page. */
export interface AgentPreview {
  kind: 'text' | 'html';
  content: string;
}

export interface AgentQuestion {
  id: string;
  text: string;
  /** A couple of words saying what the question is about (decision 10.3). */
  header?: string;
  /** Where the question sits in a call that asked several: «2 of 3». */
  place?: { number: number; total: number };
  /** True when the person may tick several of the options. */
  multiple: boolean;
  options: AgentQuestionOption[];
  allowFreeform: boolean;
}

/**
 * The largest drawing an option may carry, in characters. The server refuses
 * anything longer before it travels; the page crops again so a page from an
 * older build cannot paint a document-sized frame.
 */
export const MAX_PREVIEW_CHARS = 32_000;

/** The question in a server message, with the session it belongs to. */
export function questionFromWire(
  msg: Record<string, unknown>,
): { sessionId: string; question: AgentQuestion } | null {
  const sessionId = typeof msg.session_id === 'string' ? msg.session_id : '';
  const rich =
    msg.rich && typeof msg.rich === 'object' ? (msg.rich as Record<string, unknown>) : null;
  const text =
    typeof msg.question === 'string' && msg.question.trim()
      ? msg.question.trim()
      : typeof rich?.question === 'string'
        ? rich.question.trim()
        : '';
  if (!sessionId || !text) return null;
  // One row per answer: the card draws them with the wording as the key, and a
  // question that repeats an option (`["Sí", "Sí"]`) is not two buttons.
  const source = Array.isArray(rich?.options)
    ? rich.options
    : Array.isArray(msg.options)
      ? msg.options
      : [];
  const options = uniqueBy(
    source
      .map(optionFromWire)
      .filter((option): option is AgentQuestionOption => option !== null),
    (option) => option.label,
  );
  const header = typeof rich?.header === 'string' ? rich.header.trim() : '';
  const place = placeFromWire(msg.position);
  return {
    sessionId,
    question: {
      id: typeof msg.id === 'string' ? msg.id : '',
      text,
      header: header || undefined,
      place,
      multiple: rich?.multiple === true,
      options,
      allowFreeform: msg.allow_freeform !== false,
    },
  };
}

/** «2 of 3», from the `{ index, total }` the server sends. */
function placeFromWire(raw: unknown): AgentQuestion['place'] {
  if (!raw || typeof raw !== 'object') return undefined;
  const record = raw as Record<string, unknown>;
  const index = typeof record.index === 'number' ? record.index : -1;
  const total = typeof record.total === 'number' ? record.total : 0;
  if (index < 0 || total < 2) return undefined;
  return { number: index + 1, total };
}

/** One option, in either shape: the plain label of before, or the rich one. */
function optionFromWire(raw: unknown): AgentQuestionOption | null {
  if (typeof raw === 'string') {
    const label = raw.trim();
    return label ? { label } : null;
  }
  if (!raw || typeof raw !== 'object') return null;
  const record = raw as Record<string, unknown>;
  const label = typeof record.label === 'string' ? record.label.trim() : '';
  if (!label) return null;
  const description =
    typeof record.description === 'string' ? record.description.trim() : '';
  return {
    label,
    description: description || undefined,
    preview: previewFromWire(record.preview),
  };
}

function previewFromWire(raw: unknown): AgentPreview | undefined {
  if (!raw || typeof raw !== 'object') return undefined;
  const record = raw as Record<string, unknown>;
  const kind = record.type === 'html' ? 'html' : record.type === 'text' ? 'text' : null;
  const content = typeof record.content === 'string' ? record.content : '';
  if (!kind || !content.trim()) return undefined;
  return { kind, content: content.slice(0, MAX_PREVIEW_CHARS) };
}

/**
 * The document an `html` drawing is shown in.
 *
 * It is a page of its own, and every door out of it is shut: the frame carries
 * `sandbox=""` (no scripts, no forms, no top-level navigation, and a null
 * origin, so it cannot read this page's storage or DOM), this document repeats
 * the rule in a CSP (`default-src 'none'`: no network, no external images), and
 * the page sizes the frame to a maximum. A drawing the model wrote is therefore
 * a picture, not a program on the person's machine.
 */
export function previewDoc(html: string): string {
  const body = html.slice(0, MAX_PREVIEW_CHARS);
  return [
    '<!doctype html><html><head><meta charset="utf-8">',
    '<meta http-equiv="Content-Security-Policy" content="default-src \'none\'; ',
    'style-src \'unsafe-inline\'; img-src data:; font-src data:">',
    '<meta name="viewport" content="width=device-width, initial-scale=1">',
    '<style>',
    'html,body{margin:0;padding:0;background:Canvas;color:CanvasText;',
    'font:13px/1.45 system-ui,-apple-system,Segoe UI,sans-serif;overflow:auto}',
    '*,*::before,*::after{box-sizing:border-box}',
    'img,svg,video,canvas{max-width:100%;height:auto}',
    '</style></head><body>',
    body,
    '</body></html>',
  ].join('');
}
