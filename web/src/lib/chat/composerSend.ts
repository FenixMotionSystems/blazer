/** What the composer does with Send right now. */
export type ComposerSend = 'send' | 'empty' | 'preparing';

/** Everything the Send gate looks at. */
export interface ComposerState {
  /** What is typed in the box. */
  text: string;
  /** Attachments already in the box, registered with the server or not. */
  attachments: number;
  /** Some chip is still waiting for the server to register it. */
  chipsWaitingForServer: boolean;
  /** Attachments being read or uploaded this very moment. The count is raised
   *  before the first `await`, so a file that has not produced its chip yet is
   *  still counted. */
  preparing: number;
}

/** Whether a send carries anything at all: words or an attachment. */
export function hasSomethingToSend(text: string, attachments: number): boolean {
  return text.trim().length > 0 || attachments > 0;
}

/** Whether the message may leave the composer, and if not, why.
 *
 *  Lote 138. Pasting an image starts work that finishes later: the chip waits
 *  for the server, or the file is still being read on its way to a remote
 *  session. Sending meanwhile is the bug Claude Code has — the message goes out
 *  without the image and the paste turns up in the next one. The composer
 *  therefore refuses, and says it is still preparing, instead of sending half a
 *  message.
 *
 *  An image with no text is a message of its own, so it is held back by the same
 *  rule: it must not go out empty while it is being read.
 */
export function composerSend(state: ComposerState): ComposerSend {
  // The wait is answered first: an Enter pressed while the image is still being
  // read is a message with an image in it, and the person has to be told why it
  // did not go — "nothing to send" would be a lie.
  if (state.chipsWaitingForServer || state.preparing > 0) return 'preparing';
  if (!hasSomethingToSend(state.text, state.attachments)) return 'empty';
  return 'send';
}
