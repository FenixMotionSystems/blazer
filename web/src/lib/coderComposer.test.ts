import { describe, expect, test } from 'bun:test';
import { coderComposerKey, type CoderComposerKey } from './coderComposer';
import { I18N } from './i18n';
import type { CoderJobStatus } from '$lib/types';

// Lote 167: the Coder's box said "Envía una aclaración (sin detener)…" for
// every job, finished ones included — a box offering to steer a job that has
// no agent left to steer. The hint follows the job now, and each state only
// promises what the server takes there: a running job takes a clarification
// (injected at the agent's next boundary) and a job waiting on a question
// takes the answer; nothing else reaches an agent, because the pipeline that
// reads `injection_rx`/`host_rx` is gone once the job ends.
describe('what the Coder box says, by the state of the job', () => {
  test('a job that is working takes a clarification without stopping', () => {
    expect(coderComposerKey('running', null)).toBe('sendClarification');
    expect(coderComposerKey('cloning', null)).toBe('sendClarification');
  });

  test('a job waiting on an answer asks for the answer', () => {
    // The question wins over the state: it is what the next submit does.
    expect(coderComposerKey('running', '¿Keep a Changelog?')).toBe('answerAgent');
    expect(coderComposerKey('cloning', '¿Keep a Changelog?')).toBe('answerAgent');
  });

  test('a finished job says the box no longer reaches the agent', () => {
    expect(coderComposerKey({ type: 'done', pr_url: 'https://x/pull/7' }, null)).toBe(
      'coderComposerFinished',
    );
    expect(coderComposerKey({ type: 'done' }, null)).toBe('coderComposerFinished');
  });

  test('a job that was stopped says so', () => {
    expect(coderComposerKey('cancelled', null)).toBe('coderComposerStopped');
  });

  test('a job that failed says so', () => {
    expect(coderComposerKey({ type: 'error', message: 'HTTP 401' }, null)).toBe(
      'coderComposerFailed',
    );
  });

  test('a status this build does not know never promises a send', () => {
    // `CoderJobStatus` is narrowed in `coderJobs.ts` from whatever the server
    // sent, so an unknown state has to land on the safe side: closed.
    expect(coderComposerKey('paused' as unknown as CoderJobStatus, null)).toBe(
      'coderComposerFinished',
    );
  });

  test('every hint has words in both languages', () => {
    const keys: CoderComposerKey[] = [
      'answerAgent',
      'sendClarification',
      'coderComposerFinished',
      'coderComposerStopped',
      'coderComposerFailed',
    ];
    for (const key of keys) {
      expect((I18N.es as Record<string, string>)[key]).toBeTruthy();
      expect((I18N.en as Record<string, string>)[key]).toBeTruthy();
    }
  });

  test('the three closed states do not read the same', () => {
    // A person looking at a finished job and a person looking at a stopped one
    // are in different situations (the branch is still there; reopen it or
    // start over), so one sentence for all three would say nothing.
    const es = I18N.es as Record<string, string>;
    const en = I18N.en as Record<string, string>;
    for (const copy of [es, en]) {
      expect(new Set([copy.coderComposerFinished, copy.coderComposerStopped, copy.coderComposerFailed]).size).toBe(3);
    }
  });
});
