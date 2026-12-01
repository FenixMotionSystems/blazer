/**
 * `/recap` in the web chat: the card's two lines, asked of the server that
 * holds the transcript.
 *
 * A recap is not a turn and costs the conversation nothing: the server reads
 * the visible messages, asks the "loose work" route for a summary (the same
 * prompt the TUI's card uses, `blazer_core::recap`) and answers with the text.
 * Nothing is written to the session.
 */

/** What the server answered: the card, or the key that says why there is none. */
export interface ChatRecap {
  summary: string | null;
  nextAction: string | null;
  /** `too_short`, `no_model` or `model_failed`. The chat words them itself. */
  reason?: string;
}

/**
 * `POST /api/sessions/{id}/recap`. `null` when the server did not answer at
 * all, which the chat says differently from "the conversation is short".
 */
export async function fetchRecap(
  baseUrl: string,
  id: string,
  doFetch: (input: string, init: RequestInit) => Promise<Response>,
): Promise<ChatRecap | null> {
  if (!id.trim()) return null;
  try {
    const res = await doFetch(`${baseUrl}/api/sessions/${encodeURIComponent(id)}/recap`, {
      method: 'POST',
      signal: AbortSignal.timeout(60_000),
    });
    if (!res.ok) return null;
    const body = (await res.json()) as ChatRecap;
    return {
      summary: body.summary ?? null,
      nextAction: body.nextAction ?? null,
      ...(body.reason ? { reason: body.reason } : {}),
    };
  } catch {
    return null;
  }
}
