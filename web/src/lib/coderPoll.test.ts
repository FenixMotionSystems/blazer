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

  // The question lives in the job (`pending_question`, lote 13 task 2), so the
  // server is also the truth about it: when the poll names another one, that is
  // the one the agent is waiting on.
  test('the question the server has is the one that stays', () => {
    const local = [job('a', 'running', ['[ask:¿y ahora?]'], '¿y ahora?')];
    expect(mergeCoderJobs(local, [job('a', 'running', [], 'otra')])[0].pendingQuestion).toBe('otra');
  });

  // 2026-12-01: answered in tab A, tab B went on saying "Responde al agente…"
  // and the next thing typed there went out as the answer to a question that
  // no longer existed — so the agent took it as the clarification it was not.
  test('the tab that did not answer stops waiting too', () => {
    const local = [job('a', 'running', ['[ask:¿y ahora?]'], '¿y ahora?')];
    const polled = [job('a', 'running', ['[ask:¿y ahora?]'])];
    expect(mergeCoderJobs(local, polled)[0].pendingQuestion).toBeNull();
  });

  // A poll that left before the question arrived carries a list that is behind
  // this tab's own feed. It cannot answer for a question it has not seen.
  test('a refresh older than the question does not drop it', () => {
    const local = [job('a', 'running', ['[tool:read_file]', '[ask:¿y ahora?]'], '¿y ahora?')];
    const polled = [job('a', 'running', ['[tool:read_file]'])];
    expect(mergeCoderJobs(local, polled)[0].pendingQuestion).toBe('¿y ahora?');
  });

  // Three seconds is "a few seconds while it runs": often enough to watch a
  // job move, rare enough that the endpoint is not doing this for ever.
  test('the poll is a few seconds apart', () => {
    expect(CODER_POLL_MS).toBeGreaterThanOrEqual(2000);
    expect(CODER_POLL_MS).toBeLessThanOrEqual(5000);
  });

  // Lote 193: the server does not know why a resume of this tab failed (it kept
  // no memory of it), so a poll that replaced the job would wipe the reason from
  // the screen three seconds after it appeared. It stays while the job is still
  // stopped — the state the refusal was about — and goes when the job moves on.
  test('a refusal this tab was told about survives the poll of a stopped job', () => {
    const local = [
      {
        ...job('a', 'cancelled'),
        resumeError: { code: 'coder_workspace_gone', message: 'gone' },
      },
    ];
    const polled = [job('a', 'cancelled')];
    expect(mergeCoderJobs(local, polled)[0].resumeError).toEqual({
      code: 'coder_workspace_gone',
      message: 'gone',
    });
  });

  test('and it goes when the job is not stopped any more', () => {
    const local = [
      {
        ...job('a', 'cancelled'),
        resumeError: { code: 'coder_workspace_gone', message: 'gone' },
      },
    ];
    const polled = [job('a', 'running')];
    expect(mergeCoderJobs(local, polled)[0].resumeError ?? null).toBeNull();
  });
});
