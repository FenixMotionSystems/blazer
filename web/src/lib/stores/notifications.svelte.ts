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
import type { RemoteSessionRow, RemoteState } from '$lib/remote/sessions';

const STORAGE_KEY = 'blazer_notify_enabled';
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
  // Stored as a preference, but only on while the browser has actually given
  // permission: a switch claiming "on" with nothing able to show is a lie.
  enabled: readEnabled() && currentPermission() === 'granted',
  permission: currentPermission(),
  /** Whether the server can wake this browser with the tab closed. */
  push: 'off' as PushState,
});

function readEnabled(): boolean {
  try {
    return localStorage.getItem(STORAGE_KEY) !== '0';
  } catch {
    return true;
  }
}

function writeEnabled(enabled: boolean): void {
  try {
    localStorage.setItem(STORAGE_KEY, enabled ? '1' : '0');
  } catch {
    /* private mode: the switch lasts this session */
  }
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

export function notify(reason: NotifyReason, target: NoticeTarget, toolName?: string): void {
  if (!shouldNotify(notifyCheck(), target.id)) return;
  show(notificationText(reason, target, notifyCopy(), toolName), target, reason);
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
    notifyState.enabled = false;
    writeEnabled(false);
    await unsubscribePush();
    return;
  }
  if (notifyState.permission === 'unsupported') {
    notifyState.enabled = false;
    writeEnabled(false);
    return;
  }
  // Asked here and nowhere else: the permission prompt needs a gesture.
  const permission = await Notification.requestPermission();
  notifyState.permission = permission;
  if (permission !== 'granted') {
    notifyState.enabled = false;
    writeEnabled(false);
    return;
  }
  notifyState.enabled = true;
  writeEnabled(true);
  await ensureServiceWorker();
  await subscribePush();
}

export function refreshNotificationPermission(): void {
  notifyState.permission = currentPermission();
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

/** Each poll of `GET /api/sessions`. Only a state that changed since the last
 *  look is news, and a session that just came back is not. */
export function observeRemoteRows(rows: RemoteSessionRow[]): void {
  for (const row of rows) {
    const previous = remembered.get(row.id);
    remembered.set(row.id, { state: row.state, connected: row.connected });
    if (!row.connected || previous?.connected === false) continue;
    const reason = remoteTransitionReason(previous?.state, row.state);
    if (reason) notify(reason, { id: row.id, title: row.title, machine: row.machine, origin: 'remote' });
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
  const reason = remoteTransitionReason(previous?.state, state);
  if (!reason) return;
  notify(reason, { id, title: row.title, machine: row.machine, origin: 'remote' });
}

/** Every frame `/ws/chat` delivers, before the panes route it. */
export function observeServerFrame(frame: Record<string, unknown>): void {
  const reason = serverFrameReason(frame);
  if (!reason) return;
  const sessionId = typeof frame.session_id === 'string' ? frame.session_id : '';
  if (!sessionId) return;
  const session = app.chatSessions.find((entry) => entry.id === sessionId);
  // The agent builder and other non-session sockets ride this one too; a
  // session the list does not know is not one of the person's.
  if (!session) return;
  notify(
    reason,
    { id: sessionId, title: session.title ?? '', origin: 'chat' },
    typeof frame.name === 'string' ? frame.name : undefined,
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
  // A reload keeps the subscription the browser already holds; sending it
  // again also repairs a server whose data folder was wiped.
  if (notifyState.enabled && notifyState.permission === 'granted') {
    void subscribePush();
  }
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
