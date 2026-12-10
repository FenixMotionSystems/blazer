// The Coder opens at home: the form that starts a new job.
//
// Until now, entering the tab opened «the last one»: the job the server held as
// the newest (`jobToOpenOnRefresh`, called when the tab was pressed and on every
// refresh of the list) or the session on somebody's computer that was open
// before leaving for the chat (`activeRemoteId` survives the tab switch). The
// form —repo, task, model— was therefore never where it was expected, and the
// earlier jobs are already in the sidebar.
//
// A direct link does open its job: `/coder/<id>` names a thing, not a tab.

import { afterEach, beforeEach, describe, expect, test } from 'bun:test';
import { flushSync, mount, stubFetch, target, unmount } from '$lib/testing/svelte-client';
import { app, fetchCoderJobs } from '$lib/stores/app.svelte';
import { conn } from '$lib/stores/connection.svelte';
import { remoteList, stopRemoteListSync } from '$lib/stores/remote.svelte';
import type { CoderJob } from '$lib/types';
import { applyView } from '$lib/navigate';
import { parseRoute } from '$lib/routes';
import Sidebar from '$lib/components/Sidebar.svelte';

class DeadSocket {
  static readonly OPEN = 1;
  readyState = 0;
  send(): void {}
  close(): void {}
  addEventListener(): void {}
  removeEventListener(): void {}
}

/** A job the server has already finished: the refresh does not poll it. */
const DONE: CoderJob['status'] = { type: 'done' };

function job(id: string, status: CoderJob['status'] = 'running'): CoderJob {
  return {
    id,
    session_id: `cs-${id}`,
    agent_branch: `blazer-auto-${id}`,
    repo: 'Fenx/blazer-coder-playground',
    base_branch: 'main',
    task: `tarea ${id}`,
    status,
    created_at: new Date().toISOString(),
    agentMessages: [],
  };
}

/** The jobs endpoint, answering with the list the server would send. */
function jobsAnswer(jobs: CoderJob[]): void {
  globalThis.fetch = (async () =>
    new Response(JSON.stringify({ jobs }), {
      status: 200,
      headers: { 'content-type': 'application/json' },
    })) as unknown as typeof fetch;
}

/** The refresh is a promise chain of its own: let it finish. */
const settle = () => new Promise((resolve) => setTimeout(resolve, 10));

let mounted: unknown = null;

/** The real sidebar, with the Coder tab in it. */
function renderSidebar(): void {
  mounted = mount(Sidebar, { target: target() });
  flushSync();
}

function clickCoderTab(): void {
  const tab = [...document.querySelectorAll<HTMLButtonElement>('.mode-tab')].find((button) =>
    (button.textContent ?? '').includes('Coder'),
  );
  expect(tab).not.toBeUndefined();
  tab?.click();
  flushSync();
}

beforeEach(() => {
  stubFetch();
  globalThis.WebSocket = DeadSocket as unknown as typeof WebSocket;
  stopRemoteListSync();
  remoteList.rows = [];
  remoteList.archived = [];
  window.innerWidth = 1400;
  app.locale = 'es';
  app.sidebarOpen = true;
  app.mode = 'chat';
  app.activeChatId = null;
  app.activeJobId = null;
  app.activeRemoteId = null;
  app.coderJobs = [job('job-1'), job('job-2')];
  app.coderState = 'idle';
  conn.config.mode = 'server';
  conn.config.serverUrl = 'http://localhost:8097';
  conn.status = 'connected';
  conn.caps.coder = true;
});

afterEach(() => {
  if (mounted) unmount(mounted as never);
  mounted = null;
  stopRemoteListSync();
});

describe('the Coder tab', () => {
  test('opens the form, not the job that was open', () => {
    app.activeJobId = 'job-1';
    renderSidebar();
    clickCoderTab();
    expect(app.mode).toBe('coder');
    expect(app.activeJobId).toBeNull();
  });

  test('opens the form, not the newest job the server has', () => {
    renderSidebar();
    clickCoderTab();
    expect(app.mode).toBe('coder');
    expect(app.activeJobId).toBeNull();
  });

  test('does not reopen the session on the computer that was on screen', () => {
    app.activeRemoteId = 'remote-1';
    renderSidebar();
    clickCoderTab();
    expect(app.mode).toBe('coder');
    expect(app.activeRemoteId).toBeNull();
    expect(app.activeJobId).toBeNull();
  });
});

describe('the Coder address', () => {
  test('/coder is home, even with a job in front', () => {
    app.activeJobId = 'job-2';
    app.mode = 'coder';
    applyView(parseRoute('/coder'));
    expect(app.mode).toBe('coder');
    expect(app.activeJobId).toBeNull();
  });

  test('a direct link does open its job', () => {
    applyView(parseRoute('/coder/job-2'));
    expect(app.mode).toBe('coder');
    expect(app.activeJobId).toBe('job-2');
  });

  test('a direct link to a session on the computer opens that session', () => {
    applyView(parseRoute('/coder/remote/remote-9'));
    expect(app.mode).toBe('coder');
    expect(app.activeRemoteId).toBe('remote-9');
    expect(app.activeJobId).toBeNull();
  });
});

describe('a refresh of the list', () => {
  beforeEach(() => {
    app.mode = 'coder';
  });

  // 2026-12-01: the poll that catches the tab up opened the newest job three
  // seconds later. Now it opens none: the list refreshes, the screen stays.
  test('does not put the newest job in front', async () => {
    jobsAnswer([job('job-1', DONE), job('job-2', DONE)]);
    fetchCoderJobs();
    await settle();
    expect(app.coderJobs.map((j) => j.id)).toEqual(['job-1', 'job-2']);
    expect(app.activeJobId).toBeNull();
  });

  test('leaves the job that is open where it is', async () => {
    app.activeJobId = 'job-2';
    jobsAnswer([job('job-1', DONE), job('job-2', DONE)]);
    fetchCoderJobs();
    await settle();
    expect(app.activeJobId).toBe('job-2');
  });

  test('lets go of a job that is no longer in the list', async () => {
    app.activeJobId = 'job-borrado';
    jobsAnswer([job('job-1', DONE)]);
    fetchCoderJobs();
    await settle();
    expect(app.activeJobId).toBeNull();
  });
});
