import type { Attachment } from '$lib/types';

/**
 * Messages sent while the agent works.
 *
 * They used to be painted into the transcript the moment Enter was pressed,
 * which split the reply being streamed in two and glued what the model wrote
 * next onto it (2026-10-22). Now they wait here, pinned above the composer,
 * until the server says the model actually read them (`user_message_delivered`,
 * in send order); only then do they enter the conversation.
 */
export interface QueuedMessage {
  id: string;
  content: string;
  attachments: Attachment[];
  /** "Send now": the call in progress is cut so it is read at once. */
  steer: boolean;
  timestamp: string;
  /** Being edited: the server holds it back until it is saved. */
  editing?: boolean;
}

export function enqueue(queues: Record<string, QueuedMessage[]>, sessionId: string, message: QueuedMessage): void {
  // Read back through `queues`, not the `??=` expression: with a Svelte $state
  // record that expression is the raw array, and pushing to it updates nothing
  // on screen.
  queues[sessionId] ??= [];
  queues[sessionId].push(message);
}

/** The oldest waiting message of a chat: deliveries arrive in send order. */
export function takeDelivered(queues: Record<string, QueuedMessage[]>, sessionId: string): QueuedMessage | undefined {
  const queue = queues[sessionId];
  if (!queue?.length) return undefined;
  return queue.shift();
}

/** A delivery that names its message (the server's queue echoes the id). */
export function takeById(queues: Record<string, QueuedMessage[]>, sessionId: string, id: string): QueuedMessage | undefined {
  const queue = queues[sessionId];
  const at = queue?.findIndex((m) => m.id === id) ?? -1;
  if (!queue || at < 0) return undefined;
  return queue.splice(at, 1)[0];
}

export function takeAll(queues: Record<string, QueuedMessage[]>, sessionId: string): QueuedMessage[] {
  const queue = queues[sessionId] ?? [];
  delete queues[sessionId];
  return queue;
}

/** What never reached the model (the turn ended first) goes out as one new turn. */
export function mergeForResend(messages: QueuedMessage[]): { content: string; attachments: Attachment[] } {
  return {
    content: messages.map((m) => m.content.trim()).filter(Boolean).join('\n\n'),
    attachments: messages.flatMap((m) => m.attachments),
  };
}
