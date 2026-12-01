/**
 * Where a server `error` belongs while the Coder form is launching a job.
 *
 * A launch is asked for by the form, not by the chat: its session is a draft id
 * that no conversation owns, so the chat has nothing to show and nothing to
 * retry. The server tags its refusal with that session ("connect a GitHub
 * account first", broken request); the message belongs back in the form, next to
 * the button that asked for it (live 2026-11-30: it vanished — the form left the
 * "launching" state and no surface painted the reason).
 */
export interface CoderLaunchError {
  /** A launch from this tab is still waiting for an answer. */
  launching: boolean;
  /** The draft session the form launched with. */
  sessionId: string | null;
  /** The session the error frame carries ('' when the server sent none). */
  errorSessionId: string;
}

export function coderLaunchErrorGoesToForm({
  launching,
  sessionId,
  errorSessionId,
}: CoderLaunchError): boolean {
  if (!launching) return false;
  const tag = errorSessionId.trim();
  // Only the launch's own tag. "In flight" is not a reason to claim a message
  // that names nobody: a socket-level failure, or another feature's complaint,
  // would land in the form and push the launch's own reason out (2026-12-01).
  // The server tags every refusal (`coder_launch_refusal`), and an untagged
  // message has no owner to give it to.
  if (!tag || !sessionId) return false;
  return tag === sessionId;
}

/** How long the form waits for an answer to a launch before it gives up.
 *
 *  A launch is sent over the socket and is not queued (`sendSocketMessage`):
 *  with the connection down the frame is dropped — `ensureConnection` starts a
 *  reconnect, which is the last anyone hears of it. The button then said
 *  "Lanzando…" for ever, until the page was reloaded (2026-12-01). Long enough
 *  for a server that is thinking, short enough to come back while the person is
 *  still looking at the form and can try again. */
export const CODER_LAUNCH_TIMEOUT_MS = 20_000;

/** The wait is over: nothing came back for the launch asked at `startedAt`. */
export function launchIsStale(startedAt: number, now: number): boolean {
  return now - startedAt >= CODER_LAUNCH_TIMEOUT_MS;
}
