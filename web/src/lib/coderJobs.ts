import type { CoderJob } from '$lib/types';

/** One job as `GET /api/coder/jobs` sends it, as the web keeps it.
 *
 *  The endpoint's job objects are the server's own struct (snake_case) with two
 *  camelCase extras it adds for the surface (`agentMessages`, and now
 *  `pendingQuestion`), so both spellings are read here instead of trusting the
 *  server's serializer to match the web's type. */
export function coderJobFromApi(raw: any): CoderJob {
  const rawStatus = raw?.status;
  let status: CoderJob['status'] = 'running';
  if (typeof rawStatus === 'string') {
    status = rawStatus as CoderJob['status'];
  } else if (rawStatus?.type === 'cloning') {
    status = 'cloning';
  } else if (rawStatus?.type === 'running') {
    status = 'running';
  } else if (rawStatus?.type === 'stopping') {
    status = 'stopping';
  } else if (rawStatus?.type === 'budget') {
    status = { type: 'budget', reason: rawStatus.reason ?? '' };
  } else if (rawStatus?.type === 'cancelled') {
    status = 'cancelled';
  } else if (rawStatus?.type === 'done') {
    status = { type: 'done', pr_url: rawStatus.pr_url ?? rawStatus.prUrl };
  } else if (rawStatus?.type === 'error') {
    status = {
      type: 'error',
      message: rawStatus.message ?? 'Coder job failed',
      // The key of a sentence the server worded, when it sent one.
      code: typeof rawStatus.code === 'string' ? rawStatus.code : undefined,
    };
  }

  const question = raw?.pendingQuestion ?? raw?.pending_question ?? null;

  return {
    ...raw,
    status,
    task: raw?.task ?? '',
    agentMessages: raw?.agentMessages ?? raw?.agent_messages ?? [],
    pr_url: raw?.pr_url ?? rawStatus?.pr_url ?? rawStatus?.prUrl,
    // What the agent is blocked on, if anything. A job that waits for an answer
    // says so here, so a tab that reloads (or another one) answers instead of
    // nudging (2026-11-30, capture 21).
    pendingQuestion: typeof question === 'string' && question.trim() ? question : null,
  } satisfies CoderJob;
}

/** The list endpoint's body, or an empty list when it is not what it should be. */
export function coderJobsFromApi(data: any): CoderJob[] {
  if (!Array.isArray(data?.jobs)) return [];
  return data.jobs.map(coderJobFromApi);
}

/** Still has something behind it: it cannot be deleted, and it is worth asking
 *  the server about. */
export function isLiveCoderStatus(status: CoderJob['status']): boolean {
  return status === 'cloning' || status === 'running' || status === 'stopping';
}

/** What a job has cost, as text, or null when nobody knows. `≥` when some call
 *  had no known price: the figure is a minimum. */
export function coderSpendText(
  job: Pick<CoderJob, 'spent' | 'max_cost'>,
  usd: (value: number) => string,
): string | null {
  const spent = job.spent;
  if (!spent || spent.calls <= spent.unpriced_calls) return null;
  const least = spent.unpriced_calls > 0 ? '≥ ' : '';
  const ceiling = job.max_cost ? ` / ${usd(job.max_cost)}` : '';
  return `${least}${usd(spent.cost_usd)}${ceiling}`;
}
