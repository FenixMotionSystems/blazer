// Level-1 streaming resume (SPA navigation, no F5): when the user returns to a
// session that is still generating, the server snapshot from session_loaded
// does not contain the in-flight assistant reply — it only exists in the local
// per-session buffer (app.chatMessages), where background chunks accumulate
// while the session isn't the active one. Hydrating from the snapshot alone
// wipes the partial answer; these helpers merge it back so the stream stays
// visible and keeps growing.

/**
 * Merge the trailing in-flight assistant message from the local buffer into
 * the server snapshot for a session that is still generating.
 *
 * Only the trailing local message is considered, and only when it is an
 * unfinished assistant reply — everything else in the local buffer is already
 * represented in (or superseded by) the snapshot. If the snapshot itself ends
 * in an assistant message it is at least as fresh as the buffer (e.g. a
 * partial persist on cancel), so it wins to avoid duplicating the reply.
 */
export function mergeInFlightAssistant<T extends { role: string; done?: boolean }>(
  serverMessages: T[],
  localMessages: T[],
  generating: boolean,
): T[] {
  if (!generating) return serverMessages;
  const partial = localMessages.at(-1);
  if (!partial || partial.role !== 'assistant' || partial.done) return serverMessages;
  const tail = serverMessages.at(-1);
  if (tail && tail.role === 'assistant') return serverMessages;
  return [...serverMessages, partial];
}
