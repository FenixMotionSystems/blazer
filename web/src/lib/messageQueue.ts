import type { Attachment } from '$lib/types';

/**
 * Los tres tipos de mensaje que se mandan con el agente trabajando, los mismos
 * que tiene la TUI (lote 192): `queue` (Enter) espera al final del turno, `now`
 * (Ctrl+Enter) se lee en el siguiente punto seguro y `steer` (Ctrl+Shift+Enter)
 * corta la llamada en curso y redirige.
 */
export type InjectionDelivery = 'queue' | 'now' | 'steer';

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
  /** Which of the three kinds it is; `queue` waits for the end of the turn. */
  delivery: InjectionDelivery;
  timestamp: string;
  /** Being edited: the server holds it back until it is saved. */
  editing?: boolean;
}

/**
 * Whether the message goes to the server while the agent is working.
 *
 * Enter's queue does not: it waits in this tab, pinned, and goes out as the
 * next turn when the reply ends — which is exactly what "at the end of the
 * turn" means, and the same thing the TUI's own command queue does. The other
 * two are injections the running agent has to see, so they go now.
 */
export function goesToTheServerWhileWorking(delivery: InjectionDelivery): boolean {
  return delivery !== 'queue';
}

/**
 * Whether the row's «send now» still has something to send.
 *
 * While the agent works, only Enter's queue can be hurried: «ya» and the
 * redirect already left for the server's injection box, so there is nothing
 * left to send. When nothing runs, the message never left this tab and can
 * still go out as a new turn of its own.
 */
export function canSendNow(item: QueuedMessage, running: boolean): boolean {
  return running ? item.delivery === 'queue' : true;
}

/**
 * A queue with a message being edited never goes out: a half-written message
 * must not leave mid-edit. The server holds its own copy the same way (the
 * lock the web sends when an edit starts).
 */
export function heldByEdit(messages: QueuedMessage[]): boolean {
  return messages.some((m) => m.editing === true);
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
