/** Frames a stop has already answered for. Pressing stop closes the turn on
 *  screen at once, but the model keeps writing for a moment until the server's
 *  cancel reaches it; those late frames used to reopen the turn — a new bubble
 *  with the last few letters and the typing dots stuck under it (30-11). From
 *  the stop until the server's `done` (or a new message in that conversation),
 *  the stopped conversation's streamed frames are dropped. */
const STREAMED = new Set([
  'chunk',
  'thinking',
  'new_generation',
  'tool_request',
  'tool_result',
  'canvas_preview',
]);

export class StopGuard {
  private stopping = new Set<string>();

  /** The person stopped this conversation's turn. */
  stopped(sessionId: string): void {
    this.stopping.add(sessionId);
  }

  /** The server closed the stopped turn (`done`). */
  turnClosed(sessionId: string): void {
    this.stopping.delete(sessionId);
  }

  /** The person sent a new message there: what streams next is the new turn. */
  newTurn(sessionId: string): void {
    this.stopping.delete(sessionId);
  }

  drops(sessionId: string | undefined, type: string): boolean {
    return Boolean(sessionId) && this.stopping.has(sessionId!) && STREAMED.has(type);
  }
}
