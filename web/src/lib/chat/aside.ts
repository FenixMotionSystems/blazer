/**
 * `/btw` in the web chat: a question off to the side, in a copy that is thrown
 * away on the way back.
 *
 * The server holds the transcript, so the margin asks it: `POST
 * /api/sessions/{id}/btw` reads the conversation, appends the margin's own
 * turns (which live only in this tab) and answers with one reply. Nothing is
 * written, so there is nothing to list, nothing to undo, and the main
 * conversation never learns the margin happened.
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

/**
 * Ask the margin one question. `null` never comes back: a server that does not
 * answer is `reason: 'unreachable'`, which the panel says differently from a
 * model that failed.
 */
export async function askAside(
  baseUrl: string,
  sessionId: string,
  question: string,
  turns: AsideTurn[],
  lang: 'es' | 'en',
  doFetch: (input: string, init: RequestInit) => Promise<Response>,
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
      signal: AbortSignal.timeout(120_000),
    });
    if (!res.ok) return { answer: null, reason: 'unreachable' };
    const body = (await res.json()) as AsideAnswer;
    return {
      answer: body.answer ?? null,
      ...(body.reason ? { reason: body.reason } : {}),
    };
  } catch {
    return { answer: null, reason: 'unreachable' };
  }
}
