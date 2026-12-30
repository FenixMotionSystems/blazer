import { describe, expect, test } from 'bun:test';
import { coderJobFromApi, coderJobsFromApi, coderSpendText, isLiveCoderStatus } from './coderJobs';

const running = { id: 'job-1', session_id: 's1', status: { type: 'running' }, agentMessages: ['hola'] };

describe('coder jobs as the API sends them', () => {
  // 2026-11-30, capture 21: after a reload the question was painted from the
  // transcript, but the job did not say it was waiting, so the input box
  // offered a clarification and the answer never reached the agent as one.
  test('a job that waits for an answer comes back knowing which question', () => {
    const job = coderJobFromApi({
      ...running,
      pendingQuestion: '¿Keep a Changelog?\n\nOpciones: Keep a Changelog · Formato libre',
    });
    expect(job.pendingQuestion).toBe('¿Keep a Changelog?\n\nOpciones: Keep a Changelog · Formato libre');
  });

  // The stored job is snake_case; the surface extras are camelCase. Reading
  // both means the field cannot get lost to a spelling.
  test('the question is also read with the spelling the store uses', () => {
    expect(coderJobFromApi({ ...running, pending_question: '¿Y ahora?' }).pendingQuestion).toBe('¿Y ahora?');
  });

  test('a job with no question has none, not an empty string', () => {
    expect(coderJobFromApi(running).pendingQuestion).toBeNull();
    expect(coderJobFromApi({ ...running, pendingQuestion: '   ' }).pendingQuestion).toBeNull();
  });

  // Guard for the rest of the mapping, which moved here unchanged.
  test('status, messages and the PR link arrive as the web expects them', () => {
    const done = coderJobFromApi({
      id: 'job-2',
      status: { type: 'done', pr_url: 'https://github.com/o/r/pull/2' },
      agentMessages: ['hecho'],
    });
    expect(done.status).toEqual({ type: 'done', pr_url: 'https://github.com/o/r/pull/2' });
    expect(done.pr_url).toBe('https://github.com/o/r/pull/2');
    expect(done.agentMessages).toEqual(['hecho']);
    expect(done.task).toBe('');

    const errored = coderJobFromApi({ id: 'job-3', status: { type: 'error', message: '401' }, agent_messages: ['a'] });
    expect(errored.status).toEqual({ type: 'error', message: '401' });
    expect(errored.agentMessages).toEqual(['a']);
    expect(coderJobFromApi({ id: 'j', status: 'cancelled' }).status).toBe('cancelled');
    expect(coderJobFromApi({ id: 'j', status: { type: 'cloning' } }).status).toBe('cloning');
  });

  test('a job that is stopping is still alive, and one at its limit is not', () => {
    const stopping = coderJobFromApi({ id: 'j', status: { type: 'stopping' } }).status;
    expect(stopping).toBe('stopping');
    expect(isLiveCoderStatus(stopping)).toBe(true);
    const budget = coderJobFromApi({ id: 'j', status: { type: 'budget', reason: 'limit' } }).status;
    expect(budget).toEqual({ type: 'budget', reason: 'limit' });
    expect(isLiveCoderStatus(budget)).toBe(false);
  });

  test('the spend says when it is a minimum and when nobody knows', () => {
    const usd = (n: number) => `$${n}`;
    const spent = (calls: number, unpriced_calls: number) => ({ cost_usd: 0.2, calls, unpriced_calls });
    expect(coderSpendText({ spent: spent(3, 0), max_cost: 1 }, usd)).toBe('$0.2 / $1');
    expect(coderSpendText({ spent: spent(3, 1) }, usd)).toBe('≥ $0.2');
    expect(coderSpendText({ spent: spent(2, 2) }, usd)).toBeNull();
    expect(coderSpendText({}, usd)).toBeNull();
  });

  test('a body that is not a job list is no jobs, not a crash', () => {
    expect(coderJobsFromApi({ jobs: [running] })).toHaveLength(1);
    expect(coderJobsFromApi({ projects: [] })).toEqual([]);
    expect(coderJobsFromApi(null)).toEqual([]);
  });
});
