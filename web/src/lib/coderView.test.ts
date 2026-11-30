import { describe, expect, test } from 'bun:test';
import { coderPaneFor } from './coderView';
import type { CoderJobStatus } from '$lib/types';

/** The three things a job can be when it stops being "running". */
const FINISHED: CoderJobStatus[] = [
  { type: 'done', pr_url: 'https://github.com/o/r/pull/1' },
  { type: 'done', pr_url: undefined },
  { type: 'error', message: 'Agent error (provider: local): HTTP 401' },
  'cancelled',
];

describe('the Coder pane follows the job you are looking at', () => {
  // 2026-11-30, screenshots 28 and 29: the job ended while it was on screen
  // and the pane jumped to an empty form, so the result (or the error) was
  // nowhere to be seen. `coderState` says whether a turn is running; it must
  // not decide which pane you are on.
  test('a job that ends while you watch it stays on screen', () => {
    for (const status of FINISHED) {
      expect(coderPaneFor({ coderAvailable: true, activeJob: { status } })).toBe('job');
    }
  });

  test('a job that is still running is where it was', () => {
    expect(coderPaneFor({ coderAvailable: true, activeJob: { status: 'running' } })).toBe('job');
    expect(coderPaneFor({ coderAvailable: true, activeJob: { status: 'cloning' } })).toBe('job');
  });

  // Asking for a new job is the form: the sidebar and the panel's + clear the
  // open job, and what is left is no job at all.
  test('with no job open the form is what you get', () => {
    expect(coderPaneFor({ coderAvailable: true, activeJob: null })).toBe('form');
  });

  // A server without the coder lane still has nothing to show, and saying so
  // is better than offering a form that cannot work.
  test('a server without the lane says so, unless it has a job to show', () => {
    expect(coderPaneFor({ coderAvailable: false, activeJob: null })).toBe('locked');
    expect(
      coderPaneFor({ coderAvailable: false, activeJob: { status: { type: 'done' } } }),
    ).toBe('job');
  });
});
