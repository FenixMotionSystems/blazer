import type { Attachment } from '$lib/types';
import { hasSomethingToSend } from './composerSend';

/** How a failed message goes out again. */
export type RetryMode =
  /** The same words and the same attachments: what «Reintentar» does. */
  | 'same'
  /** The same words, with every attachment left behind. */
  | 'without-attachments';

/** What a retry sends. */
export interface RetryPlan {
  content: string;
  attachments: Attachment[];
}

/**
 * What goes out when a failed message is retried, or `null` when there would be
 * nothing to send.
 *
 * 09-12: a phone's audio (m4a, ogg/opus from WhatsApp) that the provider
 * refuses left the error card offering only «Reintentar», which carried the
 * same file and failed again — the conversation could not go on. Dropping the
 * attachments is the way out, so the rule for what is left lives here, next to
 * the same `hasSomethingToSend` the composer uses: words, or a chip, or nothing
 * goes.
 *
 * A message that was only an attachment has nothing to send once it is dropped;
 * saying so is the card's job (`retryWithoutAttachmentsHint`), not a silent
 * empty turn.
 */
export function retryPlan(
  message: { content: string; attachments?: Attachment[] },
  mode: RetryMode,
): RetryPlan | null {
  const attachments = mode === 'same' ? [...(message.attachments ?? [])] : [];
  if (!hasSomethingToSend(message.content, attachments.length)) return null;
  return { content: message.content, attachments };
}

/** Whether the failed message carried any attachment at all. */
export function carriedAttachments(message: { attachments?: Attachment[] }): boolean {
  return (message.attachments?.length ?? 0) > 0;
}

/**
 * The attachments left after taking one out, for the per-chip removal in the
 * error card: one file the provider refuses is no reason to lose the others.
 * An index that is not there leaves the list as it was.
 */
export function withoutAttachment(attachments: Attachment[], index: number): Attachment[] {
  if (index < 0 || index >= attachments.length) return [...attachments];
  return attachments.filter((_, position) => position !== index);
}
