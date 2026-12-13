// The person's switch, the browser's permission and the notices themselves.
//
// The decision and the wording are pure and live in `$lib/notifications`; this
// file is the half that talks to the browser: `Notification.permission`, the
// service worker that can also show a notice on Android, the push
// subscription, and the presence heartbeat the server reads to stay quiet for
// the session you are looking at.
//
// Remote sessions arrive here from the list poll and their watch socket;
// sessions on the server, from the frames `/ws/chat` already sends. Chat is
// opened by a window event so this module never has to import the socket
// store (which imports this one).

import { untrack } from 'svelte';
import { app, openRemoteSession, openCoderJob } from './app.svelte';
import { copyFor } from '$lib/i18n';
import { conn, effectiveServerUrl, isServerMode, serverFetch } from './connection.svelte';
import {
  notificationText,
  presenceBody,
  pushSupport,
  remoteTransitionReason,
  serverFrameReason,
  shouldNotify,
  type NotifyCopy,
  type NotifyReason,
  type NotifySubject,
  type PushSupport,
} from '$lib/notifications';
import {
  ASK_GRACE_MS,
  DEFAULT_NOTIFY_SETTINGS,
  claimFor,
  isLongTask,
  mayAnnounce,
  notifySettingsBody,
  parseNotifySettings,
  waitsOutItsGrace,
  type NotifySettings,
} from '$lib/notifySettings';
import type { RemoteSessionRow, RemoteState } from '$lib/remote/sessions';

/** This browser's push endpoint, once it has one. It is how the server knows
 *  whose session a tab is showing: `null` until push is on, and a tab without
 *  it claims no session (the notice then goes to every browser). */
let pushEndpoint: string | null = null;
const PRESENCE_MS = 30_000;
const SW_URL = '/push-sw.js';

export type NoticeOrigin = 'remote' | 'chat' | 'coder';

export interface NoticeTarget extends NotifySubject {
  origin: NoticeOrigin;
}

export type PushState = 'off' | 'on' | 'error';

export const notifyState = $state({
  /** The person's switch, as the server holds it: the master and the three
   *  boxes under it (`$lib/notifySettings`). Off until the server says
   *  otherwise — decision 6.4. */
  settings: { ...DEFAULT_NOTIFY_SETTINGS } as NotifySettings,
  /** The switch that this browser can actually honour: the master, on, and the
   *  browser's permission granted. A switch claiming «on» with nothing able to
   *  show is a lie. */
  enabled: false,
  permission: currentPermission(),
  /** Whether the server can wake this browser with the tab closed. */
  push: 'off' as PushState,
  /** How the last save to the server went, so Ajustes can say it out loud. */
  save: 'idle' as 'idle' | 'saving' | 'saved' | 'error',
});

/** Chats that finished while this tab was not in front. It is the only trace a
 *  normal chat leaves (decision 6.4): a mark in the tab's title, never a
 *  notice. Coming back to the tab clears it — the list is right there. */
export const chatUnread = $state({ ids: [] as string[] });

function applySettings(settings: NotifySettings): void {
  notifyState.settings = settings;
  notifyState.enabled = settings.enabled && notifyState.permission === 'granted';
}

/** GET /api/settings/notify. Called once on start and whenever Ajustes opens:
 *  a tab that has not heard from the server keeps the notices off. */
export async function loadNotifySettings(): Promise<void> {
  try {
    const response = await serverFetch(`${effectiveServerUrl()}/api/settings/notify`);
    if (!response.ok) return;
    applySettings(parseNotifySettings(await response.json()));
  } catch {
    /* the switch stays off until the server answers */
  }
}

/** POST only what changed; the answer carries the server's truth, so the tab
 *  echoes that instead of what it asked for. */
async function saveNotify(partial: Partial<NotifySettings>): Promise<void> {
  const body = notifySettingsBody(partial);
  applySettings({ ...notifyState.settings, ...body });
  notifyState.save = 'saving';
  try {
    const response = await serverFetch(`${effectiveServerUrl()}/api/settings/notify`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify(body),
    });
    if (!response.ok) {
      notifyState.save = 'error';
      return;
    }
    applySettings(parseNotifySettings(await response.json()));
    notifyState.save = 'saved';
  } catch {
    /* a save that did not land leaves the last answer in force */
    notifyState.save = 'error';
  }
}

/** One of the three boxes under the master switch. */
export async function setNotifyBox(box: 'coder' | 'long_tasks' | 'permissions', on: boolean) {
  const partial: Partial<NotifySettings> = {};
  partial[box] = on;
  await saveNotify(partial);
}

/** How long a turn has to take to count as a long one (60 s of factory). */
export async function setLongTaskSeconds(seconds: number): Promise<void> {
  if (!Number.isFinite(seconds) || seconds <= 0) return;
  await saveNotify({ long_task_seconds: Math.round(seconds) });
}

function currentPermission(): 'granted' | 'denied' | 'default' | 'unsupported' {
  if (typeof window === 'undefined' || !('Notification' in window)) return 'unsupported';
  return Notification.permission;
}

function pageVisible(): boolean {
  return typeof document !== 'undefined' && document.visibilityState === 'visible';
}

function isIos(): boolean {
  if (typeof navigator === 'undefined') return false;
  return (
    /iPad|iPhone|iPod/.test(navigator.userAgent) ||
    (navigator.platform === 'MacIntel' && navigator.maxTouchPoints > 1)
  );
}

function isStandalone(): boolean {
  if (typeof window === 'undefined') return false;
  const installed = window.matchMedia?.('(display-mode: standalone)').matches ?? false;
  return installed || (navigator as unknown as { standalone?: boolean }).standalone === true;
}

/** What this browser can do, read from the APIs themselves and not guessed
 *  from the user agent (the Huawei phone's browser is the reason). */
export function currentPushSupport(): PushSupport {
  if (typeof window === 'undefined') return 'no-notifications';
  return pushSupport({
    notifications: 'Notification' in window,
    serviceWorker: 'serviceWorker' in navigator,
    pushManager: 'PushManager' in window,
    secureContext: window.isSecureContext,
    ios: isIos(),
    standalone: isStandalone(),
  });
}

function notifyCopy(): NotifyCopy {
  const copy = copyFor(app.locale);
  return {
    permissionTool: copy.notifyPermissionTool,
    permission: copy.notifyPermission,
    answer: copy.notifyAnswer,
    done: copy.notifyDone,
  };
}

function notifyCheck() {
  return {
    enabled: notifyState.enabled,
    permission: notifyState.permission,
    openSessionId: openSessionId(),
    pageVisible: pageVisible(),
  };
}

/** The id of what this tab is showing: the session, the remote session or the
 *  coder job — the same id the notice carries and presence sends. */
function openSessionId(): string | null {
  if (app.mode === 'coder' && app.activeRemoteId) return app.activeRemoteId;
  if (app.mode === 'chat' && app.activeChatId) return app.activeChatId;
  if (app.mode === 'coder' && app.activeJobId) return app.activeJobId;
  return null;
}

// ── Showing a notice ───────────────────────────────────────────────────────

export function openNoticeTarget(target: NoticeTarget): void {
  switch (target.origin) {
    case 'remote':
      openRemoteSession(target.id);
      break;
    case 'coder':
      app.mode = 'coder';
      app.activeRemoteId = null;
      openCoderJob(target.id);
      app.coderState = 'running';
      break;
    default:
      // The tab that owns the socket must bind it before the pane can show the
      // transcript; layout listens for this.
      window.dispatchEvent(new CustomEvent('blazer:open-chat', { detail: { id: target.id } }));
  }
}

/** A normal chat leaves no notice, only a mark in the tab's title: you were
 *  elsewhere when it finished (decision 6.4). */
function markChatUnread(id: string): void {
  if (chatUnread.ids.includes(id)) return;
  chatUnread.ids = [...chatUnread.ids, id];
  syncDocumentTitle();
}

/** Back in front of the tab: the list is right there, so the marks go. */
function clearChatUnread(): void {
  if (!chatUnread.ids.length) return;
  chatUnread.ids = [];
  syncDocumentTitle();
}

function syncDocumentTitle(): void {
  if (typeof document === 'undefined') return;
  const base = document.title.replace(/^•\s*/, '');
  document.title = chatUnread.ids.length ? `• ${base}` : base;
}

/** One notice for one session and reason: the same event for the same session
 *  replaces the previous bubble instead of stacking. */
function show(words: { title: string; body: string }, target: NoticeTarget, reason: NotifyReason): void {
  const options = {
    body: words.body,
    tag: `${target.origin}:${target.id}:${reason}`,
    data: { session_id: target.id, origin: target.origin },
    icon: '/favicon.png',
  };
  const local = () => {
    try {
      const notice = new Notification(words.title, options);
      notice.onclick = () => {
        window.focus();
        openNoticeTarget(target);
        notice.close();
      };
    } catch {
      // Android browsers refuse the constructor; the service worker below is
      // the way there, and if it is missing the notice is simply lost.
    }
  };
  if ('serviceWorker' in navigator) {
    navigator.serviceWorker
      .getRegistration()
      .then((registration) => {
        if (!registration) return local();
        return registration.showNotification(words.title, options);
      })
      .catch(() => local());
    return;
  }
  local();
}

interface PendingAsk {
  timer: ReturnType<typeof setTimeout>;
  target: NoticeTarget;
}

/** Permissions and questions that have not waited out their grace yet. Keyed
 *  by what the notice would open, so a second ask for the same session
 *  replaces the first instead of stacking. */
const pendingAsks = new Map<string, PendingAsk>();

/** A permission or a question is only news if nobody has been in front of it
 *  for fifteen seconds: it waits, and an ask that is opened or answered in the
 *  meantime is thrown away before it is ever shown. */
function waitOutAsk(reason: NotifyReason, target: NoticeTarget, toolName?: string): void {
  const key = `${target.origin}:${target.id}`;
  const previous = pendingAsks.get(key);
  if (previous) clearTimeout(previous.timer);
  const timer = setTimeout(() => {
    pendingAsks.delete(key);
    if (!shouldNotify(notifyCheck(), target.id)) return;
    show(notificationText(reason, target, notifyCopy(), toolName), target, reason);
  }, ASK_GRACE_MS);
  pendingAsks.set(key, { timer, target });
}

/** The ask is no longer waiting for the person: they opened it, or answered. */
function forgetAsks(id: string): void {
  for (const [key, pending] of pendingAsks) {
    if (pending.target.id !== id) continue;
    clearTimeout(pending.timer);
    pendingAsks.delete(key);
  }
}

/** Why this event may or may not be announced, in one place: the master
 *  switch, the box that covers it (a Coder job, an ask, a long task) and — for
 *  a long task — how long the turn actually took. The normal chat never gets
 *  past the last step: a two-second answer is not a long task. */
export function notify(
  reason: NotifyReason,
  target: NoticeTarget,
  options: { toolName?: string; tookMs?: number } = {},
): void {
  if (reason === 'done' && target.origin === 'chat') markChatUnread(target.id);
  const claim = claimFor(reason, target.origin);
  const longEnough = claim === 'long_tasks' && isLongTask(notifyState.settings, options.tookMs);
  if (!mayAnnounce(notifyState.settings, claim, longEnough)) return;
  if (!shouldNotify(notifyCheck(), target.id)) return;
  if (waitsOutItsGrace(reason)) {
    waitOutAsk(reason, target, options.toolName);
    return;
  }
  show(notificationText(reason, target, notifyCopy(), options.toolName), target, reason);
}

/** What the switch and the test button call, in the person's own gesture. */
export function sendTestNotice(): void {
  if (notifyState.permission !== 'granted') return;
  const copy = copyFor(app.locale);
  show({ title: copy.notifyTestTitle, body: copy.notifyTestBody }, {
    id: 'test',
    title: '',
    origin: 'chat',
  }, 'done');
}

// ── The switch ─────────────────────────────────────────────────────────────

export async function setNotificationsEnabled(enabled: boolean): Promise<void> {
  if (!enabled) {
    applySettings({ ...notifyState.settings, enabled: false });
    await saveNotify({ enabled: false });
    await unsubscribePush();
    return;
  }
  if (notifyState.permission === 'unsupported') return;
  // Asked here and nowhere else: the permission prompt needs a gesture.
  const permission = await Notification.requestPermission();
  notifyState.permission = permission;
  if (permission !== 'granted') {
    notifyState.enabled = false;
    return;
  }
  await saveNotify({ enabled: true });
  await ensureServiceWorker();
  await subscribePush();
}

export function refreshNotificationPermission(): void {
  notifyState.permission = currentPermission();
  notifyState.enabled = notifyState.settings.enabled && notifyState.permission === 'granted';
}

// ── Web Push ───────────────────────────────────────────────────────────────

async function ensureServiceWorker(): Promise<ServiceWorkerRegistration | null> {
  if (typeof navigator === 'undefined' || !('serviceWorker' in navigator)) return null;
  try {
    return await navigator.serviceWorker.register(SW_URL, { scope: '/' });
  } catch {
    return null;
  }
}

function keyBytes(base64: string): Uint8Array<ArrayBuffer> {
  const padded = (base64 + '='.repeat((4 - (base64.length % 4)) % 4))
    .replace(/-/g, '+')
    .replace(/_/g, '/');
  const raw = atob(padded);
  const bytes = new Uint8Array(new ArrayBuffer(raw.length));
  for (let i = 0; i < raw.length; i += 1) bytes[i] = raw.charCodeAt(i);
  return bytes;
}

async function subscribePush(): Promise<void> {
  notifyState.push = 'off';
  if (currentPushSupport() !== 'supported') return;
  const registration = await ensureServiceWorker();
  if (!registration) return;
  try {
    const config = await serverFetch(`${effectiveServerUrl()}/api/push/config`);
    if (!config.ok) throw new Error(`config ${config.status}`);
    const { publicKey } = (await config.json()) as { publicKey?: string };
    if (!publicKey) throw new Error('no public key');
    let subscription = await registration.pushManager.getSubscription();
    if (!subscription) {
      subscription = await registration.pushManager.subscribe({
        userVisibleOnly: true,
        applicationServerKey: keyBytes(publicKey),
      });
    }
    const json = subscription.toJSON();
    const saved = await serverFetch(`${effectiveServerUrl()}/api/push/subscriptions`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ endpoint: json.endpoint, keys: json.keys, locale: app.locale }),
    });
    if (!saved.ok) throw new Error(`subscribe ${saved.status}`);
    pushEndpoint = subscription.endpoint;
    notifyState.push = 'on';
  } catch {
    // No push is not a broken Blazer: in-page notices still work and Ajustes
    // says so.
    notifyState.push = 'error';
  }
}

async function unsubscribePush(): Promise<void> {
  notifyState.push = 'off';
  pushEndpoint = null;
  if (typeof navigator === 'undefined' || !('serviceWorker' in navigator)) return;
  try {
    const registration = await navigator.serviceWorker.getRegistration();
    const subscription = await registration?.pushManager.getSubscription();
    if (!subscription) return;
    const endpoint = subscription.endpoint;
    await serverFetch(`${effectiveServerUrl()}/api/push/subscriptions`, {
      method: 'DELETE',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ endpoint }),
    }).catch(() => null);
    await subscription.unsubscribe();
  } catch {
    /* a browser that cannot reach its own subscription has nothing to remove */
  }
}

// ── Watching for the moments worth a notice ────────────────────────────────

interface Remembered {
  state: RemoteState;
  connected: boolean;
}

const remembered = new Map<string, Remembered>();

/** When a remote session started working, so its turn's length is the clock
 *  and not a guess. Only a long one is announced at the end. */
const remoteWork = new Map<string, number>();

function noteRemoteWork(id: string, previous: RemoteState | undefined, next: RemoteState): number | undefined {
  if (next === 'working') {
    if (previous !== 'working') remoteWork.set(id, Date.now());
    return undefined;
  }
  const started = remoteWork.get(id);
  remoteWork.delete(id);
  return started === undefined ? undefined : Date.now() - started;
}

/** Each poll of `GET /api/sessions`. Only a state that changed since the last
 *  look is news, and a session that just came back is not. */
export function observeRemoteRows(rows: RemoteSessionRow[]): void {
  for (const row of rows) {
    const previous = remembered.get(row.id);
    remembered.set(row.id, { state: row.state, connected: row.connected });
    if (!row.connected || previous?.connected === false) continue;
    const tookMs = noteRemoteWork(row.id, previous?.state, row.state);
    const reason = remoteTransitionReason(previous?.state, row.state);
    if (!reason) continue;
    notify(
      reason,
      { id: row.id, title: row.title, machine: row.machine, origin: 'remote' },
      { tookMs },
    );
  }
}

/** The watch socket is fresher than the poll; both keep the same memory, so a
 *  state already announced is not announced again a few seconds later. */
export function observeRemoteState(
  id: string,
  state: RemoteState,
  row: { title: string; machine: string },
): void {
  const previous = remembered.get(id);
  remembered.set(id, { state, connected: previous?.connected ?? true });
  const tookMs = noteRemoteWork(id, previous?.state, state);
  const reason = remoteTransitionReason(previous?.state, state);
  if (!reason) return;
  notify(reason, { id, title: row.title, machine: row.machine, origin: 'remote' }, { tookMs });
}

/** When each session's turn started, so «a long task» is measured and not
 *  guessed: the first frame of a turn opens the clock and `done` closes it. */
const turnStarts = new Map<string, number>();

/** Every frame `/ws/chat` delivers, before the panes route it. */
export function observeServerFrame(frame: Record<string, unknown>): void {
  const reason = serverFrameReason(frame);
  const sessionId = typeof frame.session_id === 'string' ? frame.session_id : '';
  if (!sessionId) return;
  const session = app.chatSessions.find((entry) => entry.id === sessionId);
  // The agent builder and other non-session sockets ride this one too; a
  // session the list does not know is not one of the person's.
  if (!session) return;
  const type = String(frame.type ?? '');
  const started = turnStarts.get(sessionId);
  if (type === 'done') turnStarts.delete(sessionId);
  else if (started === undefined) turnStarts.set(sessionId, Date.now());
  if (!reason) return;
  notify(
    reason,
    { id: sessionId, title: session.title ?? '', origin: 'chat' },
    {
      toolName: typeof frame.name === 'string' ? frame.name : undefined,
      tookMs: type === 'done' && started !== undefined ? Date.now() - started : undefined,
    },
  );
}

interface CoderFrame {
  type?: unknown;
  job_id?: unknown;
  message?: unknown;
}

export function observeCoderFrame(frame: CoderFrame): void {
  const jobId = typeof frame.job_id === 'string' ? frame.job_id : '';
  if (!jobId) return;
  const job = app.coderJobs.find((entry) => entry.id === jobId);
  if (!job) return;
  const title = job.task || job.repo;
  if (frame.type === 'coder_job_done') {
    notify('done', { id: jobId, title, origin: 'coder' });
    return;
  }
  if (frame.type === 'coder_job_progress' && String(frame.message ?? '').startsWith('[ask:')) {
    notify('answer', { id: jobId, title, origin: 'coder' });
  }
}

// ── Presence: stay quiet for the session in front of you ───────────────────

let lastPresence: { id: string } | null = null;
let heartbeat: ReturnType<typeof setInterval> | null = null;

function postPresence(sessionId: string, visible: boolean): void {
  if (!isServerMode(conn.config) || conn.status !== 'connected') return;
  void serverFetch(`${effectiveServerUrl()}/api/push/presence`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(presenceBody(sessionId, visible, pushEndpoint)),
  }).catch(() => null);
}

/** Tell the server which session this tab has open and in front, so it does
 *  not push for it. Cheap and idempotent: called on switches and on a timer. */
export function syncPresence(): void {
  const current = openSessionId();
  const visible = pageVisible();
  if (visible) {
    // In front of the tab: an ask that had not waited out its grace is not
    // news any more, and the marks a finished chat left go with it.
    clearChatUnread();
    if (current) forgetAsks(current);
  }
  if (lastPresence && (lastPresence.id !== current || !visible)) {
    postPresence(lastPresence.id, false);
    lastPresence = null;
  }
  if (visible && current) {
    postPresence(current, true);
    lastPresence = { id: current };
  }
}

/** The service worker opens a session by message when the page is already
 *  open; with no page it opens `/?session=…`, which `openSessionFromLocation`
 *  reads. */
export function startNotificationBridge(): () => void {
  if (typeof navigator === 'undefined' || !('serviceWorker' in navigator)) {
    return () => {};
  }
  const onMessage = (event: MessageEvent) => {
    const data = event.data as { type?: unknown; session_id?: unknown; origin?: unknown } | null;
    if (data?.type !== 'blazer:open-session' || typeof data.session_id !== 'string') return;
    const origin = data.origin === 'remote' || data.origin === 'coder' ? data.origin : 'chat';
    openNoticeTarget({ id: data.session_id, title: '', origin });
  };
  navigator.serviceWorker.addEventListener('message', onMessage);
  return () => navigator.serviceWorker.removeEventListener('message', onMessage);
}

/** Called once from the layout. Returns the cleanup. */
export function startNotificationPresence(): () => void {
  refreshNotificationPermission();
  // The switch is the server's answer, not this browser's memory: it is read
  // again on every start, and a server that does not answer leaves it off.
  void loadNotifySettings().then(() => {
    // A reload keeps the subscription the browser already holds; sending it
    // again also repairs a server whose data folder was wiped.
    if (notifyState.enabled && notifyState.permission === 'granted') void subscribePush();
  });
  const onChange = () => syncPresence();
  document.addEventListener('visibilitychange', onChange);
  heartbeat = setInterval(() => {
    if (heartbeat && pageVisible() && openSessionId()) syncPresence();
  }, PRESENCE_MS);
  return () => {
    document.removeEventListener('visibilitychange', onChange);
    if (heartbeat) clearInterval(heartbeat);
    heartbeat = null;
    if (lastPresence) {
      postPresence(lastPresence.id, false);
      lastPresence = null;
    }
  };
}

/** A click on a push notification lands on `/?session=…&origin=…`. */
export function openSessionFromLocation(): void {
  if (typeof window === 'undefined') return;
  const params = new URLSearchParams(window.location.search);
  const id = params.get('session')?.trim();
  if (!id) return;
  const origin = params.get('origin');
  const target: NoticeTarget =
    origin === 'remote'
      ? { id, title: '', origin: 'remote' }
      : origin === 'coder'
        ? { id, title: '', origin: 'coder' }
        : { id, title: '', origin: 'chat' };
  untrack(() => openNoticeTarget(target));
  params.delete('session');
  params.delete('origin');
  const query = params.toString();
  window.history.replaceState({}, '', `${window.location.pathname}${query ? `?${query}` : ''}`);
}
