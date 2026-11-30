/** Decides whether a `session_updated` for the open conversation needs a
 *  reload. The server sends one when a turn ends and again when the title
 *  arrives; reloading replaces every message on screen, and that repaint was
 *  the flicker (30-11). A tab that streamed the turn itself already shows it,
 *  so the first update after that turn only records the server's message
 *  count; a later update reloads only when that count moved, which means
 *  messages this tab did not see (another device or tab). */
export class ReloadGate {
  private streamed = new Set<string>();
  private counts = new Map<string, number>();

  /** A turn of this conversation streamed and finished in this tab. */
  turnStreamedHere(sessionId: string): void {
    this.streamed.add(sessionId);
  }

  /** The conversation was (re)loaded from the server with this many messages. */
  loaded(sessionId: string, messageCount: number): void {
    this.counts.set(sessionId, messageCount);
  }

  shouldReload(sessionId: string, messageCount: number): boolean {
    const known = this.counts.get(sessionId);
    this.counts.set(sessionId, messageCount);
    if (this.streamed.delete(sessionId)) return false;
    return known !== messageCount;
  }
}
