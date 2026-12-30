import { isLiveCoderStatus } from '$lib/coderJobs';
import type { CoderJob } from '$lib/types';

/** How often a tab asks the server about the jobs that are still working.
 *
 *  `coder_job_progress` is broadcast to the connection that launched the job
 *  and nowhere else, so a tab that reloads — or a second tab — used to freeze
 *  on the last thing it had fetched (2026-11-30, captures 20 and 43). The
 *  transcript on disk is written as the agent works, so asking
 *  `GET /api/coder/jobs` again is enough to catch up; three seconds is often
 *  enough to watch a job move and rare enough not to be a load. */
export const CODER_POLL_MS = 3000;

/** A job that still has something to say. */
export function hasLiveCoderJob(jobs: CoderJob[]): boolean {
  return jobs.some(job => isLiveCoderStatus(job.status));
}

/** The server's list, keeping what this tab knows better.
 *
 *  The server is the truth about which jobs exist and how they are doing. What
 *  it cannot know is what this tab has been told in between: the live feed
 *  sends a whole message at a time and the transcript on disk is flushed at the
 *  same boundary, so the two lists are the same strings in the same order, one
 *  of them a little longer than the other — never two different lists. The
 *  longer one wins, and only when the shorter is its beginning, so a line is
 *  never painted twice nor taken back.
 */
export function mergeCoderJobs(local: CoderJob[], polled: CoderJob[]): CoderJob[] {
  return polled.map(fresh => {
    const mine = local.find(job => job.id === fresh.id);
    if (!mine) return fresh;
    // A question this tab learned from the live feed is on a list the poll has
    // not reached yet (the `[ask:…]` line is the last of the two): only then
    // can the poll be older than the question, and only then does its silence
    // mean nothing. Otherwise the server is the truth — it keeps the question
    // in the job, and the tab that answered it in another window is not the
    // tab that should keep asking (2026-12-01).
    const pollIsBehind = !isPrefix(mine.agentMessages, fresh.agentMessages);
    return {
      ...fresh,
      agentMessages: furthestProgress(mine.agentMessages, fresh.agentMessages),
      pendingQuestion: fresh.pendingQuestion
        ?? (pollIsBehind ? mine.pendingQuestion ?? null : null),
      // Why the last resume failed is news only this tab got (lote 193): the
      // server keeps no memory of it. It stays while the job is still stopped —
      // the state the refusal was about — and a job that moved on drops it.
      resumeError: fresh.status === 'cancelled' ? mine.resumeError ?? null : null,
    };
  });
}

function furthestProgress(local: string[], polled: string[]): string[] {
  return isPrefix(local, polled) ? polled : local;
}

function isPrefix(short: string[], long: string[]): boolean {
  return short.length <= long.length && short.every((line, i) => line === long[i]);
}
