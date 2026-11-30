import { describe, expect, test } from 'bun:test';
import { hasLiveCoderJob, mergeCoderJobs, CODER_POLL_MS } from './coderPoll';
import type { CoderJob, CoderJobStatus } from '$lib/types';

function job(id: string, status: CoderJobStatus, agentMessages: string[] = [], pendingQuestion?: string | null): CoderJob {
  return {
    id,
    session_id: `s-${id}`,
    repo: 'owner/repo',
    base_branch: 'main',
    agent_branch: 'blazer-auto-x',
    task: 'do the thing',
    status,
    created_at: '2026-11-30T10:00:00Z',
    agentMessages,
    pendingQuestion,
  };
}

describe('coder progress after a reload', () => {
  // 2026-11-30, captures 20/43: `coder_job_progress` goes to the connection
  // that launched the job, so a tab that reloaded froze on whatever it had
  // fetched. Asking again while a job is alive is what moves it.
  test('a job that is still working is worth asking about', () => {
    expect(hasLiveCoderJob([job('a', 'running')])).toBe(true);
    expect(hasLiveCoderJob([job('a', 'cloning')])).toBe(true);
    expect(hasLiveCoderJob([job('a', { type: 'done' }), job('b', 'cancelled')])).toBe(false);
    expect(hasLiveCoderJob([job('a', { type: 'error', message: '401' })])).toBe(false);
    expect(hasLiveCoderJob([])).toBe(false);
  });

  // A reload in the middle of a job: what the tab had plus what the server has
  // since. The transcript is written as the agent works, so the answer grows.
  test('what the server has grown by is added, in order', () => {
    const local = [job('a', 'running', ['[tool:read_file]', 'Leo el repo.'])];
    const polled = [
      job('a', 'running', ['[tool:read_file]', 'Leo el repo.', '[tool:bash]', 'cargo test: 4 pasan']),
    ];
    expect(mergeCoderJobs(local, polled)[0].agentMessages).toEqual([
      '[tool:read_file]',
      'Leo el repo.',
      '[tool:bash]',
      'cargo test: 4 pasan',
    ]);
  });

  // The feed can be ahead of the transcript on disk (it flushes a whole message
  // at a time). Going back to the short copy would make the line vanish and
  // come back on the next tick; pasting both would paint it twice.
  test('a line the tab already has is never lost and never painted twice', () => {
    const local = [job('a', 'running', ['uno', 'dos', 'tres'])];
    const polled = [job('a', 'running', ['uno', 'dos'])];
    expect(mergeCoderJobs(local, polled)[0].agentMessages).toEqual(['uno', 'dos', 'tres']);
  });

  test('the job the server no longer has is gone, and the order is the server one', () => {
    const local = [job('old', { type: 'done' }), job('a', 'running', ['uno'])];
    const polled = [job('a', 'running', ['uno', 'dos']), job('b', 'cloning')];
    expect(mergeCoderJobs(local, polled).map(j => j.id)).toEqual(['a', 'b']);
  });

  // Task 2's question has to survive the refresh: the poll must not clear what
  // the tab knows while the server has not said anything about it.
  test('a question the tab already knows is not dropped by a refresh', () => {
    const local = [job('a', 'running', ['[ask:¿y ahora?]'], '¿y ahora?')];
    expect(mergeCoderJobs(local, [job('a', 'running', ['[ask:¿y ahora?]'])])[0].pendingQuestion).toBe('¿y ahora?');
    expect(mergeCoderJobs(local, [job('a', 'running', [], 'otra')])[0].pendingQuestion).toBe('otra');
  });

  // Three seconds is "a few seconds while it runs": often enough to watch a
  // job move, rare enough that the endpoint is not doing this for ever.
  test('the poll is a few seconds apart', () => {
    expect(CODER_POLL_MS).toBeGreaterThanOrEqual(2000);
    expect(CODER_POLL_MS).toBeLessThanOrEqual(5000);
  });
});
