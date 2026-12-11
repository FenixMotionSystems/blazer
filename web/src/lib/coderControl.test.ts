import { describe, expect, test } from 'bun:test';
import { coderAnswer, coderResume, coderSteer, coderStop } from './coderControl';

describe('the orders a Coder job takes', () => {
  // 2026-11-30, §4.1 step 6: stop, clarify and answer were addressed by
  // `session_id`, and the server found the job with `values().find(…)` — the
  // first job of that session, whichever tab was looking. A job id is what the
  // tab knows and what the order means.
  test('stopping names the job, never the session', () => {
    const order = coderStop('job-9');
    expect(order).toEqual({ type: 'cancel_coder_job', job_id: 'job-9' });
    expect(JSON.stringify(order)).not.toContain('session_id');
  });

  test('a clarification names the job it is meant for', () => {
    const order = coderSteer('job-9', 'usa tests antes');
    expect(order).toEqual({ type: 'steer_coder_job', job_id: 'job-9', text: 'usa tests antes' });
    expect(JSON.stringify(order)).not.toContain('session_id');
  });

  // The answer is the half that matters most: a job blocked on a question only
  // moves when ITS answer arrives (2026-11-30, capture 21).
  test('an answer names the job that asked', () => {
    const order = coderAnswer('job-9', 'Keep a Changelog');
    expect(order).toEqual({ type: 'answer_coder_question', job_id: 'job-9', answer: 'Keep a Changelog' });
    expect(JSON.stringify(order)).not.toContain('session_id');
  });

  test('nothing typed sends nothing', () => {
    expect(coderSteer('job-9', '   ')).toBeNull();
    expect(coderAnswer('job-9', '')).toBeNull();
  });

  // Lote 193: a stopped job is continued by the job it is — same branch, same
  // workspace, same conversation — so the order names the job and nothing else.
  test('resuming names the job it continues', () => {
    const order = coderResume('job-9');
    expect(order).toEqual({ type: 'resume_coder_job', job_id: 'job-9' });
    expect(JSON.stringify(order)).not.toContain('session_id');
  });
});
