// Lote 193: the Reanudar button on the job's own view.
//
// A job that stops used to be the end: `stopped` was a state nothing could
// leave. The button that continues it belongs on the job — same branch, same
// workspace, same conversation — and it is only there when there is something to
// continue. When the workspace the job was stopped in is gone, the button that
// cannot work is gone with it and the pane offers a new job with the same task.

import { describe, expect, test, beforeEach } from 'bun:test';
import { mount, flushSync, stubFetch, target } from '$lib/testing/svelte-client';
import Pipeline from './Pipeline.svelte';
import { app } from '$lib/stores/app.svelte';
import type { CoderJob } from '$lib/types';

function job(overrides: Partial<CoderJob> = {}): CoderJob {
  return {
    id: 'job-9',
    session_id: 'sess-9',
    repo: 'owner/repo',
    base_branch: 'main',
    agent_branch: 'blazer-auto-9',
    task: 'rename the thing',
    status: 'running',
    created_at: new Date('2026-12-10T00:00:00Z').toISOString(),
    agentMessages: [],
    ...overrides,
  };
}

interface Seen {
  resume: string[];
  restart: string[];
}

/** Mounts the panel for one job, with the two actions recorded. */
function panel(forJob: CoderJob): Seen {
  const seen: Seen = { resume: [], restart: [] };
  app.locale = 'es';
  mount(Pipeline, {
    target: target(),
    props: {
      job: forJob,
      onresume: (id: string) => seen.resume.push(id),
      onrestart: (restarted: CoderJob) => seen.restart.push(restarted.id),
    },
  });
  flushSync();
  return seen;
}

function button(text: string): HTMLButtonElement | null {
  const buttons = Array.from(document.querySelectorAll('button'));
  return (buttons.find((b) => (b.textContent ?? '').trim() === text) as HTMLButtonElement) ?? null;
}

describe('the Reanudar button of a stopped job', () => {
  beforeEach(() => {
    stubFetch();
    app.coderJobs = [];
  });

  test('a stopped job offers to be resumed, and the click names that job', () => {
    const seen = panel(job({ status: 'cancelled' }));

    const resume = button('Reanudar');
    expect(resume).not.toBeNull();
    resume?.click();
    flushSync();
    expect(seen.resume).toEqual(['job-9']);
  });

  test('a job that is not stopped offers nothing to resume', () => {
    for (const status of [
      'running',
      'cloning',
      { type: 'done', pr_url: null },
      { type: 'error', message: 'boom' },
    ] as CoderJob['status'][]) {
      panel(job({ status }));
      expect(button('Reanudar')).toBeNull();
      expect(button('Empezar uno nuevo con el mismo encargo')).toBeNull();
    }
  });

  // The workspace was cleaned up (or never got prepared): resuming it would hand
  // the agent an empty directory. The pane says what is gone and offers the one
  // thing that can work — a new job with the same task.
  test('a stopped job whose workspace is gone says so and offers a new one', () => {
    const seen = panel(
      job({
        status: 'cancelled',
        resumeError: {
          code: 'coder_workspace_gone',
          message: "This job's workspace is gone.",
        },
      }),
    );

    expect(button('Reanudar')).toBeNull();
    const text = document.body.textContent ?? '';
    expect(text).toContain('El espacio de trabajo de este trabajo ya no existe');

    const restart = button('Empezar uno nuevo con el mismo encargo');
    expect(restart).not.toBeNull();
    restart?.click();
    flushSync();
    expect(seen.restart).toEqual(['job-9']);
  });
});
