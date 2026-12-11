// The web's side of remote control (design 2026-11-12, points 5 and 6).
//
// Two halves, both owned here so the UI only reads:
//
// - the LIST: `GET /api/sessions` carries the sessions that run on the
//   person's computer, marked `origin: "remote"`. Their state lives on the
//   server and changes without telling anybody, so the list is refreshed every
//   few seconds while there are remote rows (and less often when there are
//   none, just to notice the first one).
// - the WATCH: one socket per session being followed,
//   `GET /ws/remote/watch/{id}?token=…`. It needs no `hello`: the browser
//   arrives and listens. Orders go back over the same socket.
//
// Everything a frame does to the pane lives in `$lib/remote/watch` (pure and
// tested); this file only opens sockets and keeps the store in step.

import { app, closeRemoteSession, confirmModal } from './app.svelte';
import { copyFor } from '$lib/i18n';
import { conn, effectiveServerUrl, isServerMode, serverFetch, serverRemoteWatchUrl } from './connection.svelte';
import { pushToast } from './toasts.svelte';
import { observeRemoteRows, observeRemoteState } from './notifications.svelte';
import {
  remoteRowsFromSessions,
  type RemoteSessionRow,
  type RemoteState,
} from '$lib/remote/sessions';
import {
  archiveCopyOnServer,
  deleteCopyOnServer,
  partitionRemoteCopies,
  type CopyOutcome,
} from '$lib/remote/copies';
import {
  clearQuestion,
  emptyRemoteView,
  reduceRemoteFrame,
  shouldReopenWatch,
  withMode,
  withToolDecision,
  withUserMessage,
  viewFromRow,
  type RemoteContext,
  type RemoteMode,
  type RemoteView,
} from '$lib/remote/watch';
import type { Attachment } from '$lib/types';
import type { InjectionDelivery } from '$lib/messageQueue';

export const remoteList = $state({
  rows: [] as RemoteSessionRow[],
  /** The copies put away on purpose (`GET /api/sessions?archived=1`). They are
   *  hidden from the list and shown folded under it, so recovering is a click. */
  archived: [] as RemoteSessionRow[],
  /** True once the server has answered at least once, so "no remote sessions"
   *  is a fact and not just "nothing fetched yet". */
  loaded: false,
});

/** The session being followed right now, by the TUI's own id. */
export const remoteWatch = $state({
  views: {} as Record<string, RemoteView>,
});

const LIST_FAST_MS = 3_000;
const LIST_SLOW_MS = 15_000;
const RETRY_MIN_MS = 2_000;
const RETRY_MAX_MS = 15_000;

const sockets = new Map<string, WebSocket>();
const retryTimers = new Map<string, ReturnType<typeof setTimeout>>();
const retryAttempts = new Map<string, number>();

let listRunning = false;
let listTimer: ReturnType<typeof setTimeout> | null = null;

function clockLabel(timestamp: string): string {
  const date = new Date(timestamp);
  if (Number.isNaN(date.getTime())) return '';
  return date.toLocaleTimeString(app.locale === 'en' ? 'en-US' : 'es-ES', {
    hour: '2-digit',
    minute: '2-digit',
  });
}

function context(): RemoteContext {
  const copy = copyFor(app.locale);
  return {
    labels: {
      orderRejected: copy.remoteOrderRejected,
      modeChangedTo: copy.modeChangedTo,
      ownerGone: copy.remoteOwnerGone,
    },
    clock: clockLabel,
    newId: () => crypto.randomUUID(),
  };
}

// ── The list ───────────────────────────────────────────────────────────────

/** Read the remote rows out of the server's session list.
 *
 *  Two lists, one round trip each: the ordinary one and `?archived=1`, which is
 *  how a copy put away is found again. The archived ones are counted even when
 *  they are not unfolded, so «Archivadas (N)» can say how many there are.
 */
export async function refreshRemoteSessions(): Promise<void> {
  if (!isServerMode(conn.config)) {
    remoteList.rows = [];
    remoteList.archived = [];
    remoteList.loaded = false;
    return;
  }
  try {
    const base = effectiveServerUrl();
    const [ordinaryRes, archivedRes] = await Promise.all([
      serverFetch(`${base}/api/sessions`),
      serverFetch(`${base}/api/sessions?archived=1`),
    ]);
    if (!ordinaryRes.ok) return;
    const ordinary = remoteRowsFromSessions(await ordinaryRes.json().catch(() => null));
    // A server too old to know the flag answers with the ordinary list: then
    // nothing is archived and the section simply does not appear.
    const archived = archivedRes.ok
      ? remoteRowsFromSessions(await archivedRes.json().catch(() => null))
      : [];
    const list = partitionRemoteCopies(ordinary, archived);
    const rows = list.visible;
    remoteList.rows = rows;
    remoteList.archived = list.archived;
    remoteList.loaded = true;
    observeRemoteRows(rows);
    // A session that left the list has closed its TUI: a pane still open on it
    // must say so instead of looking alive.
    for (const [id, view] of Object.entries(remoteWatch.views)) {
      const row = rows.find((entry) => entry.id === id);
      if (row) {
        if (view.state !== row.state || view.connected !== row.connected) {
          remoteWatch.views[id] = { ...view, state: row.state, connected: row.connected };
        }
      } else if (view.connected) {
        remoteWatch.views[id] = { ...view, connected: false, state: 'idle' };
      }
    }
  } catch {
    // A refresh that fails is not news: the next one is a few seconds away.
  }
}

function scheduleListRefresh(): void {
  if (!listRunning) return;
  const delay = remoteList.rows.length > 0 ? LIST_FAST_MS : LIST_SLOW_MS;
  listTimer = setTimeout(async () => {
    await refreshRemoteSessions();
    scheduleListRefresh();
  }, delay);
}

/** Start polling while something is showing remote sessions. Idempotent. */
export function startRemoteListSync(): void {
  if (listRunning) return;
  listRunning = true;
  void refreshRemoteSessions().then(scheduleListRefresh);
}

export function stopRemoteListSync(): void {
  listRunning = false;
  if (listTimer) clearTimeout(listTimer);
  listTimer = null;
}

// ── The watch socket ───────────────────────────────────────────────────────

function applyFrame(id: string, frame: Record<string, unknown>): void {
  const view = remoteWatch.views[id] ?? emptyRemoteView(id);
  remoteWatch.views[id] = reduceRemoteFrame(view, frame, context());

  // Keep the sidebar in step with what the session says about itself, without
  // a round trip to the list.
  if (frame.type === 'remote_state_changed') {
    const state = (remoteWatch.views[id].state ?? 'idle') as RemoteState;
    remoteList.rows = remoteList.rows.map((row) => (row.id === id ? { ...row, state } : row));
    observeRemoteState(id, state, {
      title: remoteWatch.views[id].title,
      machine: remoteWatch.views[id].machine,
    });
  }
  if (frame.type === 'session_loaded') {
    const title = remoteWatch.views[id].title;
    const machine = remoteWatch.views[id].machine;
    if (title || machine) {
      remoteList.rows = remoteList.rows.map((row) =>
        row.id === id ? { ...row, title: title || row.title, machine: machine || row.machine } : row,
      );
    }
  }
  if (frame.type === 'error' && String(frame.message ?? '').includes('owner is not connected')) {
    remoteList.rows = remoteList.rows.map((row) =>
      row.id === id ? { ...row, connected: false, state: 'idle' } : row,
    );
  }
}

function retryLater(id: string): void {
  if (!remoteWatch.views[id]) return;
  if (retryTimers.has(id)) return;
  const attempt = (retryAttempts.get(id) ?? 0) + 1;
  retryAttempts.set(id, attempt);
  const delay = Math.min(RETRY_MIN_MS * attempt, RETRY_MAX_MS);
  retryTimers.set(
    id,
    setTimeout(() => {
      retryTimers.delete(id);
      openWatchSocket(id);
    }, delay),
  );
}

/** Let go of a socket without saying the session went away: the handlers go
 *  first, so the close this causes cannot schedule a retry of its own. */
function dropWatchSocket(id: string): void {
  const socket = sockets.get(id);
  sockets.delete(id);
  if (!socket) return;
  socket.onopen = null;
  socket.onclose = null;
  socket.onmessage = null;
  socket.onerror = null;
  try {
    socket.close();
  } catch {
    /* already gone */
  }
}

/** On the way back from the background (or from a network that changed): a
 *  socket that is not open is dead and one that survived a freeze is not
 *  trusted either. Opening it again is also what asks for the conversation, so
 *  nothing that happened while the phone slept is lost. */
function reopenWatches(hiddenForMs: number): void {
  for (const id of Object.keys(remoteWatch.views)) {
    const socket = sockets.get(id);
    if (!shouldReopenWatch(socket?.readyState ?? WebSocket.CLOSED, hiddenForMs)) continue;
    dropWatchSocket(id);
    const timer = retryTimers.get(id);
    if (timer) clearTimeout(timer);
    retryTimers.delete(id);
    retryAttempts.delete(id);
    openWatchSocket(id);
  }
}

let resumeHooksInstalled = false;
let hiddenSince: number | null = null;

function installResumeHooks(): void {
  if (resumeHooksInstalled || typeof document === 'undefined') return;
  resumeHooksInstalled = true;
  document.addEventListener('visibilitychange', () => {
    if (document.visibilityState === 'hidden') {
      hiddenSince = Date.now();
      return;
    }
    const hiddenFor = hiddenSince === null ? 0 : Date.now() - hiddenSince;
    hiddenSince = null;
    reopenWatches(hiddenFor);
  });
  // A phone that changes network keeps the page in front: the socket it was
  // holding is the one that just stopped working.
  window.addEventListener('online', () => reopenWatches(0));
}

function openWatchSocket(id: string): void {
  const existing = sockets.get(id);
  if (existing) {
    // A socket that is open (or still shaking hands) is the one to keep; one
    // that has closed while its handlers were late is rubbish to replace.
    if (
      existing.readyState === WebSocket.OPEN ||
      existing.readyState === WebSocket.CONNECTING
    ) {
      return;
    }
    dropWatchSocket(id);
  }
  if (!isServerMode(conn.config)) return;
  let socket: WebSocket;
  try {
    socket = new WebSocket(serverRemoteWatchUrl(effectiveServerUrl(), id));
  } catch {
    return;
  }
  sockets.set(id, socket);

  socket.onopen = () => {
    retryAttempts.delete(id);
  };
  socket.onmessage = (event) => {
    let frame: Record<string, unknown>;
    try {
      frame = JSON.parse(String(event.data)) as Record<string, unknown>;
    } catch {
      return;
    }
    applyFrame(id, frame);
  };
  socket.onclose = () => {
    sockets.delete(id);
    const view = remoteWatch.views[id];
    if (!view) return;
    if (view.connected) remoteWatch.views[id] = { ...view, connected: false };
    retryLater(id);
  };
  socket.onerror = () => {
    // The close that follows is where the retry is decided.
  };
}

/** Follow one session. Cheap to call twice: the socket is kept by id, and a
 *  pending retry is left alone (the socket's own loop owns reconnecting). */
export function watchRemoteSession(id: string): RemoteView {
  if (!remoteWatch.views[id]) {
    const row = remoteList.rows.find((entry) => entry.id === id);
    remoteWatch.views[id] = row ? viewFromRow(row) : emptyRemoteView(id);
  }
  installResumeHooks();
  if (!sockets.has(id) && !retryTimers.has(id)) openWatchSocket(id);
  return remoteWatch.views[id];
}

/** Stop following: the socket and its retries go with it. */
export function unwatchRemoteSession(id: string): void {
  const timer = retryTimers.get(id);
  if (timer) clearTimeout(timer);
  retryTimers.delete(id);
  retryAttempts.delete(id);
  dropWatchSocket(id);
  delete remoteWatch.views[id];
}

function sendOrder(id: string, frame: Record<string, unknown>): boolean {
  const socket = sockets.get(id);
  if (!socket || socket.readyState !== WebSocket.OPEN) return false;
  socket.send(JSON.stringify({ ...frame, session_id: id }));
  return true;
}

// ── Orders the person gives from the web ───────────────────────────────────

/** A message typed while following. While the session waits on a question,
 *  what is typed is the answer to it.
 *
 *  Answers whether the message left. `false` is the case the composer needs to
 *  hear about: a file cannot ride an injection, so mid-turn nothing goes out and
 *  the file waits in the box for the next turn (decision 7.1) instead of being
 *  dropped from it. */
export function sendRemoteMessage(id: string, content: string, attachments: Attachment[] = [], opts: { delivery?: InjectionDelivery } = {}): boolean {
  const body = content.trim();
  // A file from the phone rides inside the message: the session runs on the
  // person's computer, and the PC is what writes it into the session's assets.
  const files = attachments
    .map((attachment) => attachment.dataUrl?.trim())
    .filter((value): value is string => Boolean(value));
  if (!body && files.length === 0) return false;
  const view = remoteWatch.views[id];
  if (!view) return false;
  if (view.question) {
    answerRemoteQuestion(id, body);
    return true;
  }
  if (files.length && view.state === 'working') {
    // Mid-turn there is no message to attach to, and the file must not be lost:
    // it stays in the composer and leaves with the next turn. The notice says
    // that, because a send that did nothing has to say why.
    const copy = copyFor(app.locale);
    pushToast({ kind: 'warning', title: copy.remoteListLabel, body: copy.remoteAttachmentsNextTurn, sticky: false });
    return false;
  }
  // Mid-turn, a message is an injection; idle, it starts a turn of its own. The
  // session runs on somebody's machine, and that TUI knows two injections and no
  // queue (lote 192): a message sent with Enter there is read at the next safe
  // point, exactly as «ya» would be, instead of being lost.
  const sent = view.state === 'working'
    ? sendOrder(id, {
        type: 'inject_user_message',
        content: body,
        delivery: opts.delivery ?? 'queue',
        steer: opts.delivery === 'steer',
      })
    : sendOrder(id, { type: 'message', content: body, ...(files.length ? { attachments: files } : {}) });
  if (!sent) return false;
  remoteWatch.views[id] = withUserMessage(view, body, context());
  return true;
}

export function stopRemoteSession(id: string): void {
  sendOrder(id, { type: 'stop_generation' });
}

/** `payload` is the edited call a paid generation's card hands back; the TUI
 *  that owns the session runs it instead of what the model asked for. Every
 *  other approval has none, exactly as before. */
export function approveRemoteTool(
  id: string,
  toolId: string,
  payload?: Record<string, unknown>,
): void {
  if (!toolId) return;
  const order = payload
    ? { type: 'approve_tool_execution', id: toolId, payload }
    : { type: 'approve_tool_execution', id: toolId };
  if (!sendOrder(id, order)) return;
  const view = remoteWatch.views[id];
  if (view) remoteWatch.views[id] = withToolDecision(view, toolId, 'approve', '');
}

export function rejectRemoteTool(id: string, toolId: string): void {
  if (!toolId) return;
  if (!sendOrder(id, { type: 'reject_tool_execution', id: toolId })) return;
  const view = remoteWatch.views[id];
  if (view) {
    remoteWatch.views[id] = withToolDecision(view, toolId, 'reject', copyFor(app.locale).remoteToolDenied);
  }
}

export function answerRemoteQuestion(id: string, answer: string): void {
  const view = remoteWatch.views[id];
  const question = view?.question;
  const body = answer.trim();
  if (!view || !question || !body) return;
  if (!sendOrder(id, { type: 'answer_user_question', id: question.id, answer: body })) return;
  remoteWatch.views[id] = clearQuestion(view, question.id);
}

export function setRemotePermissionMode(id: string, mode: RemoteMode): void {
  const view = remoteWatch.views[id];
  if (!view) return;
  if (!sendOrder(id, { type: 'set_permission_mode', mode })) return;
  remoteWatch.views[id] = withMode(view, mode);
}

// ── Putting a copy away, and throwing it out ───────────────────────────────
//
// The rules (which rows may, which route, what a refusal means) live in
// `$lib/remote/copies`; this section only runs them and keeps the list in step.

function copyToast(kind: 'success' | 'error', body: string): void {
  pushToast({ kind, title: copyFor(app.locale).remoteCopiesTitle, body, sticky: false });
}

/** Why it did not happen, in the reader's language. A refusal is about the
 *  copy's owner, and that is worth saying by name; anything else is the
 *  server's own words, which is all there is to go on. */
function copyRefusal(
  outcome: Exclude<Extract<CopyOutcome, { ok: false }>, { reason: 'unconfirmed' }>,
  machine: string,
): string {
  const copy = copyFor(app.locale);
  if (outcome.reason === 'server' && outcome.status === 403) {
    return copy.remoteCopyNotOwner.replace('{machine}', machine || copy.remoteListLabel);
  }
  const reason =
    outcome.reason === 'server' ? `${outcome.status} ${outcome.message}`.trim() : '';
  return copy.remoteCopyFailed.replace('{error}', reason || copy.remoteCopyNoAnswer);
}

function reportCopyOutcome(
  outcome: CopyOutcome,
  done: string,
  machine: string,
): void {
  if (outcome.ok) {
    copyToast('success', done);
    return;
  }
  // Not confirmed means nothing left the browser: there is nothing to report.
  if (outcome.reason === 'unconfirmed') return;
  copyToast('error', copyRefusal(outcome, machine));
}

function copyRow(id: string): RemoteSessionRow | undefined {
  return [...remoteList.rows, ...remoteList.archived].find((entry) => entry.id === id);
}

/** A row that leaves the list must not leave its pane behind: the socket would
 *  keep retrying a session that is no longer there. */
function closePaneIfOpen(id: string): void {
  if (app.activeRemoteId === id) closeRemoteSession();
}

/** Archiving keeps every file and hides the row; `archived: false` is
 *  recovering, which puts it back. */
export async function setRemoteCopyArchived(id: string, archived: boolean): Promise<void> {
  const row = copyRow(id);
  const title = row?.title ?? id;
  const copy = copyFor(app.locale);
  const outcome = await archiveCopyOnServer(effectiveServerUrl(), id, archived, serverFetch);
  const done = (archived ? copy.remoteArchivedDone : copy.remoteRecoveredDone).replace('{title}', title);
  reportCopyOutcome(outcome, done, row?.machine ?? '');
  if (outcome.ok) closePaneIfOpen(id);
  await refreshRemoteSessions();
}

/** Deleting a copy asks first, in words that say what it costs. Nothing is
 *  sent until the person says yes: `deleteCopyOnServer` refuses to build the
 *  request without it. */
export function confirmDeleteRemoteCopy(id: string): void {
  const row = copyRow(id);
  const title = row?.title ?? id;
  const machine = row?.machine ?? '';
  const copy = copyFor(app.locale);
  confirmModal(
    copy.remoteDeleteConfirm.replace('{title}', title),
    () => {
      void (async () => {
        const outcome = await deleteCopyOnServer(effectiveServerUrl(), id, serverFetch, { confirmed: true });
        reportCopyOutcome(outcome, copy.remoteDeletedDone.replace('{title}', title), machine);
        if (outcome.ok) closePaneIfOpen(id);
        await refreshRemoteSessions();
      })();
    },
    copy.remoteDeleteConfirmAction,
  );
}
