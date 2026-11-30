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

import { app } from './app.svelte';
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
  clearQuestion,
  emptyRemoteView,
  reduceRemoteFrame,
  withMode,
  withToolDecision,
  withUserMessage,
  viewFromRow,
  type RemoteContext,
  type RemoteMode,
  type RemoteView,
} from '$lib/remote/watch';
import type { Attachment } from '$lib/types';

export const remoteList = $state({
  rows: [] as RemoteSessionRow[],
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

/** Read the remote rows out of the server's session list. */
export async function refreshRemoteSessions(): Promise<void> {
  if (!isServerMode(conn.config)) {
    remoteList.rows = [];
    remoteList.loaded = false;
    return;
  }
  try {
    const res = await serverFetch(`${effectiveServerUrl()}/api/sessions`);
    if (!res.ok) return;
    const body = await res.json().catch(() => null);
    const rows = remoteRowsFromSessions(body);
    remoteList.rows = rows;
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

function openWatchSocket(id: string): void {
  if (sockets.has(id)) return;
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
  if (!sockets.has(id) && !retryTimers.has(id)) openWatchSocket(id);
  return remoteWatch.views[id];
}

/** Stop following: the socket and its retries go with it. */
export function unwatchRemoteSession(id: string): void {
  const timer = retryTimers.get(id);
  if (timer) clearTimeout(timer);
  retryTimers.delete(id);
  retryAttempts.delete(id);
  const socket = sockets.get(id);
  sockets.delete(id);
  if (socket) {
    socket.onclose = null;
    socket.onmessage = null;
    socket.onerror = null;
    try {
      socket.close();
    } catch {
      /* already gone */
    }
  }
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
 *  what is typed is the answer to it. */
export function sendRemoteMessage(id: string, content: string, attachments: Attachment[] = [], opts: { steer?: boolean } = {}): void {
  const body = content.trim();
  // A file from the phone rides inside the message: the session runs on the
  // person's computer, and the PC is what writes it into the session's assets.
  const files = attachments
    .map((attachment) => attachment.dataUrl?.trim())
    .filter((value): value is string => Boolean(value));
  if (!body && files.length === 0) return;
  const view = remoteWatch.views[id];
  if (!view) return;
  if (view.question) {
    answerRemoteQuestion(id, body);
    return;
  }
  if (files.length && view.state === 'working') {
    // Mid-turn there is no message to attach to: the file waits for the next
    // turn instead of being dropped without a word.
    const copy = copyFor(app.locale);
    pushToast({ kind: 'warning', title: copy.remoteListLabel, body: copy.remoteAttachmentsNextTurn, sticky: false });
    return;
  }
  // Mid-turn, a message is an injection; idle, it starts a turn of its own.
  const sent = view.state === 'working'
    ? sendOrder(id, { type: 'inject_user_message', content: body, steer: opts.steer === true })
    : sendOrder(id, { type: 'message', content: body, ...(files.length ? { attachments: files } : {}) });
  if (!sent) return;
  remoteWatch.views[id] = withUserMessage(view, body, context());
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
