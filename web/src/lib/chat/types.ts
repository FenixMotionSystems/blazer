import type { ChatMessage, Attachment } from '$lib/types';
import type { InjectionDelivery } from '$lib/messageQueue';
export type { ChatMessage };

export type ChatPaneMode = 'interactive' | 'observe';

/** The single seam every surface implements. The ChatPane talks ONLY to this. */
export interface ChatController {
  /** Reactive list the pane renders. */
  readonly messages: ChatMessage[];
  readonly status: 'idle' | 'running' | 'done' | 'error';
  /** interactive = the user initiates turns (chat, builder-designer).
   *  observe = an autonomous agent drives; the user can steer (coder). */
  readonly mode: ChatPaneMode;
  /** Whether the input can submit right now. */
  readonly canSend: boolean;
  /** A question the agent is waiting on (AskUserQuestion); else null. */
  readonly pendingQuestion: string | null;
  /** The hint this pane's composer carries, already worded for the reader, when
   *  the surface knows its own states (the coder: a clarification, an answer,
   *  or a job nobody can reach any more). Left out, the pane words it from
   *  `pendingQuestion` and `mode`. */
  readonly placeholder?: string;
  /** interactive: start a new turn. observe: steer/inject (or answer a
   *  pendingQuestion if one is set). */
  /** `delivery` is which of the three kinds the message is while the agent
   *  works (lote 192): Enter queues it for the end of the turn, Ctrl+Enter is a
   *  «ya» and Ctrl+Shift+Enter cuts the call and redirects. */
  send(text: string, attachments?: Attachment[], opts?: { delivery?: InjectionDelivery }): void;
  /** Cancel/stop the running turn or job. */
  stop(): void;
}
