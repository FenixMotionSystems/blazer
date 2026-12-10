// The drawer closes itself when you pick something in it.
//
// 09-12: on a phone, picking a job — or *New job* — left the sidebar lying on
// top of the pane, and it had to be closed by hand. Conversations did close it,
// with the same sum copied into every handler (`window.innerWidth < 768`) and
// two holes: the exact width at which the sidebar is already a drawer
// (`max-width: 768px` in `Sidebar.svelte`) fell outside the sum, and the Coder's
// list never closed it at all. Here it is fixed that the mechanism is one and
// serves both lists.

import { afterEach, beforeEach, describe, expect, test } from 'bun:test';
import { flushSync, mount, stubFetch, target, unmount } from '$lib/testing/svelte-client';
import { app } from '$lib/stores/app.svelte';
import { conn } from '$lib/stores/connection.svelte';
import { remoteList, stopRemoteListSync } from '$lib/stores/remote.svelte';
import type { ChatSession, CoderJob } from '$lib/types';
import Sidebar from './Sidebar.svelte';

/** No socket: the sidebar is not tested against a server. */
class DeadSocket {
  static readonly OPEN = 1;
  readyState = 0;
  send(): void {}
  close(): void {}
  addEventListener(): void {}
  removeEventListener(): void {}
}

const job: CoderJob = {
  id: 'job-1',
  session_id: 'cs-1',
  agent_branch: 'blazer-auto-1',
  repo: 'Fenx/blazer-coder-playground',
  base_branch: 'main',
  task: 'Arreglar la barra',
  status: 'running',
  created_at: new Date().toISOString(),
  agentMessages: [],
};

const session: ChatSession = {
  id: 'sess-1',
  title: 'Una conversación',
  preview: 'hola',
  lastAt: new Date().toISOString(),
  messageCount: 2,
};

let mounted: unknown = null;
const width = (px: number) => {
  window.innerWidth = px;
};

function render(): void {
  mounted = mount(Sidebar, { target: target() });
  flushSync();
}

beforeEach(() => {
  stubFetch();
  globalThis.WebSocket = DeadSocket as unknown as typeof WebSocket;
  stopRemoteListSync();
  remoteList.rows = [];
  remoteList.archived = [];
  app.locale = 'es';
  conn.config.mode = 'server';
  conn.config.serverUrl = 'http://localhost:8097';
  conn.status = 'connected';
  conn.caps.coder = true;
  app.mode = 'coder';
  app.coderJobs = [job];
  app.activeJobId = null;
  app.activeRemoteId = null;
  app.projects = [];
  app.chatSessions = [session];
  app.activeChatId = null;
  app.chatSearchQuery = '';
  app.sidebarOpen = true;
  width(360);
});

afterEach(() => {
  if (mounted) unmount(mounted as never);
  mounted = null;
  stopRemoteListSync();
  width(1400);
});

describe('the sidebar drawer when something is picked', () => {
  test('picking a job closes it on a phone', () => {
    render();
    document.querySelector<HTMLButtonElement>('.coder-job')?.click();
    flushSync();
    expect(app.activeJobId).toBe('job-1');
    expect(app.sidebarOpen).toBe(false);
  });

  test('*New job* closes it too', () => {
    render();
    document.querySelector<HTMLButtonElement>('.new-btn')?.click();
    flushSync();
    expect(app.activeJobId).toBeNull();
    expect(app.sidebarOpen).toBe(false);
  });

  test('picking a conversation closes it at the drawer width itself', () => {
    app.mode = 'chat';
    width(768);
    render();
    document.querySelector<HTMLElement>('.sess-item:not(.deep-search-card)')?.click();
    flushSync();
    expect(app.activeChatId).toBe('sess-1');
    expect(app.sidebarOpen).toBe(false);
  });

  test('on a desktop the column stays where it is', () => {
    width(1200);
    render();
    document.querySelector<HTMLButtonElement>('.coder-job')?.click();
    flushSync();
    expect(app.activeJobId).toBe('job-1');
    expect(app.sidebarOpen).toBe(true);
  });
});
