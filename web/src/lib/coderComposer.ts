import type { CoderJobStatus } from '$lib/types';

/** Which sentence the Coder's composer carries, by what the job can take.
 *
 *  The box used to say "Envía una aclaración (sin detener)…" whatever the job
 *  was doing, finished included (batch 167). Each state promises only what the
 *  server really takes there:
 *
 *  - `cloning` / `running`: the text goes to `injection_tx` and the agent reads
 *    it at its next boundary, without stopping what it is doing.
 *  - a job waiting on an answer: `answer_coder_question` unblocks the agent
 *    that asked (`host_tx`), so what is typed is the answer.
 *  - `done`, `cancelled` and `error`: the pipeline that reads `injection_rx`
 *    and `host_rx` has returned, so both senders are dead — the order is
 *    dropped in silence. The box says so instead of offering a send that goes
 *    nowhere.
 */
export type CoderComposerKey =
  | 'answerAgent'
  | 'sendClarification'
  | 'coderComposerFinished'
  | 'coderComposerStopped'
  | 'coderComposerFailed';

/** The hint for the composer of a job in `status`, waiting on `pendingQuestion`
 *  when there is one. The question wins: it is what the next submit does. */
export function coderComposerKey(
  status: CoderJobStatus,
  pendingQuestion?: string | null,
): CoderComposerKey {
  if (pendingQuestion?.trim()) return 'answerAgent';
  if (status === 'cloning' || status === 'running') return 'sendClarification';
  if (status === 'cancelled') return 'coderComposerStopped';
  if (typeof status === 'object' && status.type === 'error') return 'coderComposerFailed';
  // `done`, and any state this build has not heard of: nothing can be sent, and
  // a status read from the server must never make the box promise otherwise.
  return 'coderComposerFinished';
}
