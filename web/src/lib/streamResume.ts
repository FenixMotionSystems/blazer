import type { ChatMessage, ToolCall } from '$lib/types';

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
export function mergeInFlightAssistant<
  T extends { role: string; done?: boolean; toolCalls?: ToolCall[] },
>(
  serverMessages: T[],
  localMessages: T[],
  generating: boolean,
): T[] {
  if (!generating) return serverMessages;
  const partial = localMessages.at(-1);
  if (!partial || partial.role !== 'assistant' || partial.done) return serverMessages;
  const tail = serverMessages.at(-1);
  if (tail && tail.role === 'assistant') {
    // The server saved the sentence before the call, not the call still
    // running: hang that call on its reply so it shows until it finishes.
    const known = new Set((tail.toolCalls ?? []).map((call) => call.id));
    const running = (partial.toolCalls ?? []).filter(
      (call) => call.status === 'running' && !known.has(call.id),
    );
    if (!running.length) return serverMessages;
    return [
      ...serverMessages.slice(0, -1),
      { ...tail, done: false, toolCalls: [...(tail.toolCalls ?? []), ...running] },
    ];
  }
  return [...serverMessages, partial];
}

/** A tool call made while its chat was in the background, on the reply in progress. */
export function appendBackgroundToolCall(
  buf: ChatMessage[],
  call: ToolCall,
  create: () => ChatMessage,
): void {
  let target = buf.at(-1);
  if (!target || target.role !== 'assistant' || target.done) {
    target = create();
    buf.push(target);
  }
  // Assigned, not pushed: `(x ??= []).push()` pushes into the plain array the
  // assignment returns, not the one the Svelte state proxy keeps, and the
  // page never sees the call.
  target.toolCalls = [...(target.toolCalls ?? []), call];
}

/**
 * The generation that was writing into a background buffer is over.
 *
 * The next chunk belongs to the next generation, and a new one has to be a new
 * bubble: without this, text that followed a generation boundary (a steer, a
 * retry, a tool result) was appended to the words of the one before it.
 */
export function closeBackgroundReply(buf: ChatMessage[]): void {
  const tail = buf.at(-1);
  if (tail?.role === 'assistant' && !tail.done) tail.done = true;
}

/**
 * The reply in flight was thrown away: empty it, and leave it as the answer in
 * progress.
 *
 * The loop cuts a reply that degenerated into a loop and asks the model again,
 * and the generation that follows REPLACES it (`new_generation` with
 * `discards_previous`). The bubble has to stay — it is the one answer in
 * progress — but none of the discarded words may: the server kept none of them,
 * so showing them leaves a ghost that vanishes on the next reload. On 06-12 at
 * 19:00 the notice settled the bubble and the retry opened a second one, and
 * the person saw two «Blazer» answers at once.
 *
 * The bubble moves below the notice that explains it, because that is where the
 * answer being written belongs and what the next chunk grows.
 *
 * `id` is the bubble a notice settled on the way here. A retry that came with no
 * notice to settle one (`id` null) threw away the reply still being written, so
 * that trailing reply is the one — the frame says «what follows replaces the
 * answer on screen», and the answer on screen is the last one. Without this, the
 * discard was silently skipped and the retry opened a second bubble, which is
 * exactly the ghost the whole path exists to prevent.
 */
export function discardReplyInFlight(
  messages: ChatMessage[],
  id: string | null,
): ChatMessage | undefined {
  const at = id === null
    ? messages.findLastIndex((message) => message.role === 'assistant')
    : messages.findIndex((message) => message.id === id);
  if (at < 0) return undefined;
  const [reply] = messages.splice(at, 1);
  if (!reply || reply.role !== 'assistant') return undefined;
  reply.content = '';
  reply.thinkingContent = '';
  reply.isThinking = false;
  reply.isThinkingDone = undefined;
  reply.done = false;
  messages.push(reply);
  return reply;
}

/** The result of a background tool call: mark its row finished. */
export function settleBackgroundToolCall(
  buf: ChatMessage[],
  id: string,
  status: 'done' | 'error',
  output?: string,
): void {
  for (const message of [...buf].reverse()) {
    const call = message.toolCalls?.find((entry) => entry.id === id);
    if (call) {
      call.status = status;
      if (output) call.output = output;
      return;
    }
  }
}

/**
 * Append one streamed piece to a session's background buffer.
 *
 * A buffer's tail is extended only while it is an unfinished assistant reply.
 * Thinking goes into `thinkingContent` on that same reply, so returning to the
 * session shows the thinking box the way the open chat does. Before, background
 * thinking was dropped outright and the thinking box was lost.
 *
 * A reply that already carries a tool call is closed to more text: the call ends
 * the generation that made it, so what streams next is a new one. Growing it
 * anyway welded two generations into one bubble («…lote 4.Bien el resultado…»)
 * with both reasonings in one box, seen on 2026-11-29 in a chat that was in the
 * background when the tool result arrived.
 */
export function appendBackgroundDelta(
  buf: ChatMessage[],
  kind: 'chunk' | 'thinking',
  text: string,
  create: () => ChatMessage,
): ChatMessage {
  const tail = buf.at(-1);
  const carriesACall = (tail?.toolCalls?.length ?? 0) > 0;
  let target = buf.at(-1);
  if (!target || target.role !== 'assistant' || target.done || carriesACall) {
    target = create();
    buf.push(target);
  }
  if (kind === 'chunk') {
    target.content = (target.content ?? '') + text;
    if (target.isThinking) target.isThinkingDone = true;
  } else {
    target.isThinking = true;
    target.thinkingContent = (target.thinkingContent ?? '') + text;
  }
  return target;
}

/** What the server has already written for the reply in flight (`stream_catchup`). */
export interface StreamCatchup {
  text: string;
  thinking: string;
}

/**
 * Paint a catch-up on a session's messages.
 *
 * A tab that reloads mid-answer comes back to a turn that never stopped, and the
 * transcript the server sends has no reply in it: the answer is written to disk
 * when the turn ends. Without this the bubble started blank and only grew from
 * the chunk after the reload onwards, so the beginning of the answer was lost
 * until the turn finished and a later reload repainted it from disk.
 *
 * The words REPLACE what the reply in flight holds. The server's copy is the
 * whole message, not a piece of it, so a local partial merged back on the way in
 * is not doubled, and the same catch-up arriving twice changes nothing.
 * A finished reply is never rewritten: the catch-up opens its own bubble, which
 * is also the bubble the chunks that follow keep growing.
 */
export function applyStreamCatchup(
  messages: ChatMessage[],
  catchup: StreamCatchup,
  create: () => ChatMessage,
): ChatMessage | undefined {
  if (!catchup.text && !catchup.thinking) return undefined;
  let target = messages.at(-1);
  if (!target || target.role !== 'assistant' || target.done) {
    target = create();
    messages.push(target);
  }
  target.content = catchup.text;
  target.thinkingContent = catchup.thinking;
  // The reasoning box spins while there is nothing but reasoning, and closes
  // once the answer it was reasoning about starts arriving.
  if (catchup.thinking) {
    target.isThinking = true;
    target.isThinkingDone = catchup.text ? true : undefined;
  }
  return target;
}

/** Catch-ups that arrived for a conversation whose transcript was not in
 *  place yet, keyed by session id.
 *
 *  Two frames decide whether a tab that opens a conversation mid-answer paints
 *  what is already written: the snapshot (the transcript, which carries no reply
 *  until the turn ends) and the catch-up (the reply so far). The server sends
 *  them in that order on one socket, and the tab is not obliged to do anything
 *  else — but a frame that arrives while the conversation is still being opened
 *  (another chat on screen, a hydration that has not run) used to be dropped,
 *  and the machine that joined mid-turn then watched nothing until the end. What
 *  arrives early waits here, and the snapshot applies it when it lands.
 */
export type PendingCatchups = Record<string, StreamCatchup>;

/** Hold a catch-up until the transcript it belongs to is on screen. */
export function rememberCatchup(
  pending: PendingCatchups,
  sessionId: string | undefined,
  catchup: StreamCatchup,
): void {
  if (!sessionId) return;
  pending[sessionId] = catchup;
}

/** Take the catch-up waiting for this session, if any. Once, and never twice:
 *  the words replace what the reply holds, and applying them after the turn has
 *  written more would cut the answer back to where it was. */
export function takeCatchup(
  pending: PendingCatchups,
  sessionId: string | undefined,
): StreamCatchup | undefined {
  if (!sessionId) return undefined;
  const found = pending[sessionId];
  delete pending[sessionId];
  return found;
}

/** Forget whatever was waiting for a session: its turn ended, and the
 *  transcript now carries the reply in full. */
export function forgetCatchup(pending: PendingCatchups, sessionId: string | undefined): void {
  if (!sessionId) return;
  delete pending[sessionId];
}
