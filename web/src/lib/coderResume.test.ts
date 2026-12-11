import { describe, expect, test } from 'bun:test';
import { coderResumeOffer } from './coderResume';
import type { CoderJobStatus } from '$lib/types';

/**
 * Lote 193: only a stopped job can be continued, and the button that does it is
 * the whole answer to "a job that stops cannot be resumed". A job that is
 * running (or cloning, or done, or failed) has nothing to resume — and one whose
 * workspace the runner cleaned up has nothing to go back to, so the honest offer
 * there is a new job with the same task, not a button that cannot work.
 */
describe('what a person can do with a job that stopped', () => {
  const stopped = (resumeError: { code?: string; message: string } | null = null) => ({
    status: 'cancelled' as CoderJobStatus,
    resumeError,
  });

  test('a stopped job offers to be resumed', () => {
    expect(coderResumeOffer(stopped())).toBe('resume');
  });

  test('a job that is not stopped offers nothing to resume', () => {
    for (const status of [
      'running',
      'cloning',
      { type: 'done', pr_url: null },
      { type: 'error', message: 'boom' },
    ] as CoderJobStatus[]) {
      expect(coderResumeOffer({ status, resumeError: null })).toBe('none');
    }
  });

  // The workspace was cleaned up (or never got prepared): there is nothing to
  // continue, and the only thing that can run is a new job with the same task.
  test('a stopped job whose workspace is gone offers a new job instead', () => {
    expect(
      coderResumeOffer(
        stopped({
          code: 'coder_workspace_gone',
          message: 'This job\'s workspace is gone.',
        }),
      ),
    ).toBe('new-job');
  });

  // Anything else that went wrong is worth another try: the button comes back.
  test('another refusal leaves the resume button where it was', () => {
    expect(
      coderResumeOffer(stopped({ code: 'coder_not_stopped', message: 'Already running.' })),
    ).toBe('resume');
    expect(coderResumeOffer(stopped({ message: 'The runner could not be reached.' }))).toBe(
      'resume',
    );
  });

  // A refusal belongs to the stop it answered: a job that has moved on (done,
  // running again) must not keep showing the reason the last resume failed.
  test('a refusal is not shown on a job that moved on', () => {
    expect(
      coderResumeOffer({
        status: 'running',
        resumeError: { code: 'coder_workspace_gone', message: 'gone' },
      }),
    ).toBe('none');
  });
});
