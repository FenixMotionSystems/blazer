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
  // An empty tag is the defensive launch-failure arm (and every older server).
  // While a launch is in flight it can only be about that launch.
  if (!tag) return true;
  return Boolean(sessionId) && tag === sessionId;
}
