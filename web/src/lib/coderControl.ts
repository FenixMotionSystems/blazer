/** The orders a Coder job takes, addressed by the JOB.
 *
 *  They used to carry `session_id`, and the server looked the job up with
 *  `jobs.values().find(|j| j.session_id == …)`: the first job of that session
 *  wins, whichever one the tab was looking at, and a second job in the same
 *  conversation made the order ambiguous. The job id is what the tab knows and
 *  what the order means (2026-11-30, §4.1 step 6). */

export type CoderOrder =
  | { type: 'cancel_coder_job'; job_id: string }
  | { type: 'resume_coder_job'; job_id: string }
  | { type: 'steer_coder_job'; job_id: string; text: string }
  | { type: 'answer_coder_question'; job_id: string; answer: string };

/** Hard-stop a job. Its worktree stays on the server as the agent left it. */
export function coderStop(jobId: string): CoderOrder {
  return { type: 'cancel_coder_job', job_id: jobId };
}

/** Continue a stopped job: its own branch, its own workspace, its own
 *  conversation, running again (lote 193). By job id, like the other orders:
 *  the tab knows the job it is looking at, and a stopped job is what it has. */
export function coderResume(jobId: string): CoderOrder {
  return { type: 'resume_coder_job', job_id: jobId };
}

/** A clarification/pointer for a running job, which keeps going. `null` when
 *  there is nothing to say. */
export function coderSteer(jobId: string, text: string): CoderOrder | null {
  if (!text.trim()) return null;
  return { type: 'steer_coder_job', job_id: jobId, text };
}

/** The answer to the question the job is blocked on. `null` for a blank one. */
export function coderAnswer(jobId: string, answer: string): CoderOrder | null {
  if (!answer.trim()) return null;
  return { type: 'answer_coder_question', job_id: jobId, answer };
}
