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
