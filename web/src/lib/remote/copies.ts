/** Archiving and deleting the copies of sessions that live on somebody's
 *  computer (design 2026-11-13, «Con copia» — D6).
 *
 *  A copy is an ordinary session folder on the server with a marker saying
 *  which computer wrote it. Archiving writes one more file in that folder and
 *  the row leaves the list; recovering takes the file away and the row comes
 *  back. Deleting is the only thing here that destroys anything, which is why
 *  `deleteCopyOnServer` cannot be called without a confirmation.
 *
 *  Kept out of the components so the rules below can be tested without a DOM.
 */

import type { RemoteSessionRow } from './sessions';

/** What the web may offer for one row. A session whose owner is connected is
 *  being worked on: archiving or deleting it from here would pull the floor
 *  from under a running turn, so neither is offered. */
export interface CopyActions {
  archive: boolean;
  delete: boolean;
}

export function copyActionsFor(row: { connected: boolean }): CopyActions {
  const offline = !row.connected;
  return { archive: offline, delete: offline };
}

/** The two lists the sidebar shows: what is left in «En el PC» and what the
 *  folded «Archivadas (N)» holds. The server already keeps them apart
 *  (`GET /api/sessions` and `?archived=1`), so this only makes sure a row the
 *  server still sends twice is listed once, and out of the ordinary list. */
export interface RemoteCopyLists {
  visible: RemoteSessionRow[];
  archived: RemoteSessionRow[];
  archivedCount: number;
}

export function partitionRemoteCopies(
  ordinary: RemoteSessionRow[],
  archived: RemoteSessionRow[],
): RemoteCopyLists {
  // A server that does not know `?archived=1` ignores the flag and answers the
  // ordinary list to both requests. Reading that as "everything is archived"
  // would empty «En el PC» without a word, so an answer that is the ordinary
  // list over again is not read as an archived list at all.
  const answeredTwice =
    archived.length === ordinary.length &&
    ordinary.every((row) => archived.some((entry) => entry.id === row.id));
  if (answeredTwice) return { visible: ordinary, archived: [], archivedCount: 0 };

  const putAway = new Set(archived.map((row) => row.id));
  return {
    visible: ordinary.filter((row) => !putAway.has(row.id)),
    archived,
    archivedCount: archived.length,
  };
}

/** What a request to archive or delete ended up doing. A refusal carries the
 *  server's own words so the row can say why instead of failing silently. */
export type CopyOutcome =
  | { ok: true }
  | { ok: false; reason: 'unconfirmed' }
  | { ok: false; reason: 'network' }
  | { ok: false; reason: 'server'; status: number; message: string };

type DoFetch = (input: string, init: RequestInit) => Promise<Response>;

async function copyRequest(
  url: string,
  init: RequestInit,
  doFetch: DoFetch,
): Promise<CopyOutcome> {
  let res: Response;
  try {
    res = await doFetch(url, init);
  } catch {
    return { ok: false, reason: 'network' };
  }
  if (res.ok) return { ok: true };
  const body = await res.json().catch(() => null);
  const message = String((body as { error?: unknown } | null)?.error ?? '').trim();
  return { ok: false, reason: 'server', status: res.status, message };
}

/** `POST /api/sessions/{id}/archive`. `browser` says who is asking: a browser
 *  has no installation of its own, and the server checks the copy's owner
 *  against the installation that wrote it (a TUI sends its own and is refused
 *  when the copy belongs to another computer). */
export async function archiveCopyOnServer(
  baseUrl: string,
  id: string,
  archived: boolean,
  doFetch: DoFetch,
): Promise<CopyOutcome> {
  return copyRequest(
    `${baseUrl}/api/sessions/${encodeURIComponent(id)}/archive`,
    {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ archived, browser: true }),
    },
    doFetch,
  );
}

/** `DELETE /api/sessions/{id}` — the folder and all its files go. Nothing here
 *  may happen without the person having said yes to a text that says so, so the
 *  call has to carry `confirmed`; asking is the caller's job. */
export async function deleteCopyOnServer(
  baseUrl: string,
  id: string,
  doFetch: DoFetch,
  opts: { confirmed: boolean },
): Promise<CopyOutcome> {
  if (!opts.confirmed) return { ok: false, reason: 'unconfirmed' };
  return copyRequest(
    `${baseUrl}/api/sessions/${encodeURIComponent(id)}?browser=1`,
    { method: 'DELETE' },
    doFetch,
  );
}
