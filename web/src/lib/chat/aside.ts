/**
 * `/btw` in the web chat: a question off to the side, in a copy that is thrown
 * away on the way back.
 *
 * The server holds the transcript, so the margin asks it: `POST
 * /api/sessions/{id}/btw` lays the conversation in a copy of its own, runs one
 * turn there with the tools that only read, and streams the answer as it is
 * written — the same shape the margin has in the terminal. Nothing is written,
 * so there is nothing to list, nothing to undo, and the main conversation never
 * learns the margin happened.
 */

/** One turn of the margin, as the panel holds it. */
export interface AsideTurn {
  role: 'user' | 'assistant';
  content: string;
}

/** What the server answered: the reply, or the key that says why there is none. */
export interface AsideAnswer {
  answer: string | null;
  /** `empty`, `no_model`, `model_failed` or `unreachable`. The panel words them. */
  reason?: string;
}

/** One frame of the stream: a chunk, the finished answer, or why there is none. */
interface AsideFrame {
  token?: string;
  answer?: string;
  reason?: string;
}

/**
 * A margin with tools can take a while: reading a file or searching the web is
 * several model calls before the answer is written.
 */
const MARGIN_TIMEOUT_MS = 300_000;

/**
 * Ask the margin one question. `null` never comes back: a server that does not
 * answer is `reason: 'unreachable'`, which the panel says differently from a
 * model that failed.
 *
 * `onToken` is called with each chunk as it arrives, so the panel can grow the
 * bubble while the model writes. The answer it resolves with is the finished
 * text — the one to keep on screen when the stream closes.
 */
export async function askAside(
  baseUrl: string,
  sessionId: string,
  question: string,
  turns: AsideTurn[],
  lang: 'es' | 'en',
  doFetch: (input: string, init: RequestInit) => Promise<Response>,
  onToken: (chunk: string) => void = () => {},
): Promise<AsideAnswer> {
  if (!sessionId.trim()) return { answer: null, reason: 'unreachable' };
  if (!question.trim()) return { answer: null, reason: 'empty' };
  try {
    const res = await doFetch(`${baseUrl}/api/sessions/${encodeURIComponent(sessionId)}/btw`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      // The margin's own turns travel back whole: the server keeps no state of
      // it, and a second round has to carry the first one's answer.
      body: JSON.stringify({ question: question.trim(), turns, lang }),
      signal: AbortSignal.timeout(MARGIN_TIMEOUT_MS),
    });
    if (!res.ok) return { answer: null, reason: 'unreachable' };

    let streamed = '';
    let answer: string | null = null;
    let reason: string | undefined;
    for await (const frame of readFrames(res)) {
      if (typeof frame.token === 'string') {
        streamed += frame.token;
        onToken(frame.token);
      } else if (typeof frame.answer === 'string') {
        answer = frame.answer;
      } else if (typeof frame.reason === 'string') {
        reason = frame.reason;
      }
    }
    if (answer !== null) return { answer };
    if (reason) return { answer: null, reason };
    // A stream that closed without saying how it ended: what was written is
    // what there is, and dropping it would look like the panel ate it.
    return streamed ? { answer: streamed } : { answer: null, reason: 'model_failed' };
  } catch {
    return { answer: null, reason: 'unreachable' };
  }
}

/** The frames of an `text/event-stream` answer, one `data:` block at a time. */
async function* readFrames(res: Response): AsyncGenerator<AsideFrame> {
  const body = res.body;
  if (!body) return;
  const reader = body.getReader();
  const decoder = new TextDecoder();
  let buffer = '';
  for (;;) {
    const { value, done } = await reader.read();
    if (done) break;
    buffer += decoder.decode(value, { stream: true });
    let next = nextFrame(buffer);
    while (next) {
      const frame = frameFrom(next.block);
      buffer = buffer.slice(next.end);
      if (frame) yield frame;
      next = nextFrame(buffer);
    }
  }
  // Whatever the last read left behind: a server that closed without a blank
  // line after its final frame still said something.
  const frame = frameFrom(buffer);
  if (frame) yield frame;
}

/** The next complete frame of the buffer, and how much of it it took. */
function nextFrame(buffer: string): { block: string; end: number } | null {
  const separator = /\r?\n\r?\n/.exec(buffer);
  if (!separator || separator.index === undefined) return null;
  return {
    block: buffer.slice(0, separator.index),
    end: separator.index + separator[0].length,
  };
}

/** One SSE block as a frame: its `data:` lines, and nothing else. */
function frameFrom(block: string): AsideFrame | null {
  const data = block
    .split(/\r?\n/)
    .filter((line) => line.startsWith('data:'))
    .map((line) => line.slice('data:'.length).trim())
    .join('\n');
  // A heartbeat comment, or an event this client does not know.
  if (!data) return null;
  try {
    return JSON.parse(data) as AsideFrame;
  } catch {
    return null;
  }
}
