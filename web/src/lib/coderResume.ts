import type { CoderJobStatus } from '$lib/types';

/** What the panel offers a job that stopped (lote 193).
 *
 *  - `resume`: the job is stopped and there is something to go back to — its
 *    branch, its workspace and its conversation — so a button continues it.
 *  - `new-job`: the job is stopped but the workspace it was working in is gone
 *    (the runner cleaned it up, or the stop landed before the clone was ready).
 *    Nothing can be continued there, and the honest offer is a new job with the
 *    same task, not a button that cannot work.
 *  - `none`: the job is not stopped. A running, cloning, finished or failed job
 *    has nothing to resume, and a refusal that arrived for one of those is not
 *    shown either: it belongs to the stop it answered.
 */
export type CoderResumeOffer = 'none' | 'resume' | 'new-job';

/** Why the last resume of this job was refused, as the server sent it. */
export interface CoderResumeRefusal {
  code?: string;
  message: string;
}

/** The key of "the workspace this job was stopped in is gone". The words live in
 *  `i18n.ts` (`serverCoderWorkspaceGone`); this module only decides what is
 *  offered. */
export const CODER_WORKSPACE_GONE = 'coder_workspace_gone';

export function coderResumeOffer(job: {
  status: CoderJobStatus;
  resumeError?: CoderResumeRefusal | null;
}): CoderResumeOffer {
  if (job.status !== 'cancelled') return 'none';
  if (job.resumeError?.code === CODER_WORKSPACE_GONE) return 'new-job';
  return 'resume';
}
