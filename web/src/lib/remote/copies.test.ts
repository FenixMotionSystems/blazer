import { describe, test, expect } from 'bun:test';
import {
  archiveCopyOnServer,
  copyActionsFor,
  deleteCopyOnServer,
  partitionRemoteCopies,
} from './copies';
import type { RemoteSessionRow } from './sessions';

// D6, the web's half (design 2026-11-13, «Con copia»): a copy of a session
// that runs on somebody's computer can be put away or thrown out from the
// browser. Archiving keeps every file and hides the row; deleting erases it
// from the server for good. A session whose TUI is connected is being worked
// on — neither is offered for it.
const row = (over: Partial<RemoteSessionRow> = {}): RemoteSessionRow => ({
  id: 'r-3',
  title: 'Sesión vieja',
  machine: 'portatil-javiju',
  state: 'idle',
  connected: false,
  workspace: '/home/user/proyectos/studio-deck',
  lastAt: '2026-12-01T09:00:00+00:00',
  ...over,
});

interface Call {
  url: string;
  init: RequestInit;
}

/** Records what the module asked for and answers like the server would. */
function recorder(answer: () => Response | Promise<Response> | Error) {
  const calls: Call[] = [];
  const doFetch = async (url: string, init: RequestInit): Promise<Response> => {
    calls.push({ url, init });
    const result = answer();
    if (result instanceof Error) throw result;
    return result instanceof Promise ? result : result;
  };
  return { calls, doFetch };
}

const json = (body: unknown, status = 200): Response =>
  new Response(JSON.stringify(body), { status, headers: { 'content-type': 'application/json' } });

describe('archived copies', () => {
  test('the list hides the archived ones and counts them', () => {
    const ordinary = [row({ id: 'r-1', connected: true }), row({ id: 'r-3' })];
    const archived = [row({ id: 'r-9', title: 'Pruebas del OCR' }), row({ id: 'r-10', title: 'Notas del viaje' })];

    const list = partitionRemoteCopies(ordinary, archived);

    expect(list.visible.map((entry) => entry.id)).toEqual(['r-1', 'r-3']);
    expect(list.archived.map((entry) => entry.id)).toEqual(['r-9', 'r-10']);
    expect(list.archivedCount).toBe(2);
  });

  test('a copy the server still sends in both lists is listed once, and out of the ordinary one', () => {
    const list = partitionRemoteCopies([row({ id: 'r-3' }), row({ id: 'r-4' })], [row({ id: 'r-4' })]);

    expect(list.visible.map((entry) => entry.id)).toEqual(['r-3']);
    expect(list.archived.map((entry) => entry.id)).toEqual(['r-4']);
    expect(list.archivedCount).toBe(1);
  });

  test('nothing archived means no section to fold out', () => {
    const list = partitionRemoteCopies([row()], []);

    expect(list.visible.map((entry) => entry.id)).toEqual(['r-3']);
    expect(list.archivedCount).toBe(0);
  });

  test('a server that ignores `?archived=1` does not hide every copy', () => {
    // An older server answers the ordinary list to both requests. Reading that
    // as "everything is archived" would empty «En el PC» without a word.
    const ordinary = [row({ id: 'r-3' }), row({ id: 'r-4' })];
    const sameAgain = [row({ id: 'r-3' }), row({ id: 'r-4' })];

    const list = partitionRemoteCopies(ordinary, sameAgain);

    expect(list.visible.map((entry) => entry.id)).toEqual(['r-3', 'r-4']);
    expect(list.archivedCount).toBe(0);
  });
});

describe('a live copy', () => {
  test('offers neither archive nor delete', () => {
    expect(copyActionsFor({ connected: true })).toEqual({ archive: false, delete: false });
  });

  test('a copy left behind by its computer offers both', () => {
    expect(copyActionsFor({ connected: false })).toEqual({ archive: true, delete: true });
  });
});

describe('archiving a copy', () => {
  test('goes to the copy’s own route, saying which way', async () => {
    const { calls, doFetch } = recorder(() => json({ id: 'r-3', archived: true }));

    const outcome = await archiveCopyOnServer('http://server', 'r-3', true, doFetch);

    expect(outcome).toEqual({ ok: true });
    expect(calls).toHaveLength(1);
    expect(calls[0]?.url).toBe('http://server/api/sessions/r-3/archive');
    expect(calls[0]?.init.method).toBe('POST');
    expect(JSON.parse(String(calls[0]?.init.body))).toEqual({ archived: true, browser: true });
  });

  test('recovering asks for the same route with archived off, and the row comes back', async () => {
    const { calls, doFetch } = recorder(() => json({ id: 'r-9', archived: false }));

    const outcome = await archiveCopyOnServer('http://server', 'r-9', false, doFetch);

    expect(outcome).toEqual({ ok: true });
    expect(JSON.parse(String(calls[0]?.init.body))).toEqual({ archived: false, browser: true });
    // The server's `?archived=1` list no longer carries it and the ordinary one
    // does: that is the row coming back, not a flag held here.
    const back = partitionRemoteCopies([row({ id: 'r-9' })], []);
    expect(back.visible.map((entry) => entry.id)).toEqual(['r-9']);
    expect(back.archivedCount).toBe(0);
  });

  test('an id travels escaped, so an id with a slash cannot invent a route', async () => {
    const { calls, doFetch } = recorder(() => json({}));

    await archiveCopyOnServer('http://server', 'r/3', true, doFetch);

    expect(calls[0]?.url).toBe('http://server/api/sessions/r%2F3/archive');
  });
});

describe('deleting a copy', () => {
  test('asks to be confirmed before anything is called', async () => {
    const { calls, doFetch } = recorder(() => json({ deleted: 'r-3' }));

    const outcome = await deleteCopyOnServer('http://server', 'r-3', doFetch, { confirmed: false });

    expect(outcome).toEqual({ ok: false, reason: 'unconfirmed' });
    expect(calls).toHaveLength(0);
  });

  test('confirmed, calls the session route with DELETE', async () => {
    const { calls, doFetch } = recorder(() => json({ deleted: 'r-3' }));

    const outcome = await deleteCopyOnServer('http://server', 'r-3', doFetch, { confirmed: true });

    expect(outcome).toEqual({ ok: true });
    expect(calls).toHaveLength(1);
    expect(calls[0]?.url).toBe('http://server/api/sessions/r-3?browser=1');
    expect(calls[0]?.init.method).toBe('DELETE');
  });

  test('the server’s refusal is kept with its reason, so the row can say it', async () => {
    const { doFetch } = recorder(() =>
      json({ error: 'only the computer that owns this copy can do that', owner_install: 'inst-workstation' }, 403),
    );

    const outcome = await deleteCopyOnServer('http://server', 'r-3', doFetch, { confirmed: true });

    expect(outcome).toEqual({
      ok: false,
      reason: 'server',
      status: 403,
      message: 'only the computer that owns this copy can do that',
    });
  });

  test('a network that never answers is a reason too, not a crash', async () => {
    const { doFetch } = recorder(() => new Error('offline'));

    const outcome = await deleteCopyOnServer('http://server', 'r-3', doFetch, { confirmed: true });

    expect(outcome).toEqual({ ok: false, reason: 'network' });
  });
});
