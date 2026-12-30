// Local-accounts auth for the web client.
//
// The server replaced the global BLAZER_API_TOKEN with local accounts: an admin
// is created once (setup mode), then everyone logs in to get a JWT. This store
// drives the setup/login gate and stores the resulting token where the rest of
// the app already reads it (`conn.config.apiToken`, sent as Bearer / `?token=`).
//
// We never reimplement auth here — we only call the server's endpoints and keep
// the token. The server validates every request.

import {
  conn,
  persistConfig,
  serverFetch,
  setUnauthorizedHandler,
  effectiveServerUrl,
} from './connection.svelte';
import { app } from './app.svelte';
import { copyFor } from '$lib/i18n';
import { RENEW_EVERY_MS, renewalDue, renewSession, revokeSession } from '$lib/authSession';

export type AuthGate = 'unknown' | 'setup' | 'login' | 'authed';

export const auth = $state({
  /** Which screen the app should show. `authed` lets the normal UI through. */
  gate: 'unknown' as AuthGate,
  checking: false,
  busy: false,
  error: '',
  /** Username of the signed-in account, for display once authed. */
  username: '',
  /** Role of the signed-in account. */
  role: '',
});

function serverBase(): string {
  return effectiveServerUrl();
}

/** Persist a freshly obtained token where every server call already looks for it. */
function storeToken(token: string): void {
  conn.config.apiToken = token.trim();
  persistConfig();
}

// ── Renewing while the tab is being used ───────────────────────────────────
//
// The token used to be renewed only when the page loaded: a tab left open kept
// the one it started with and, seven days later, sent you to the sign-in screen
// mid-sentence. It now renews itself while there is somebody here (`authSession`
// holds the rules: visible tab, recent activity).

/** When the person last did something in this tab. */
let lastActivity = Date.now();
let renewalTimer: ReturnType<typeof setInterval> | null = null;
let activityWired = false;

function noteActivity(): void {
  lastActivity = Date.now();
}

/**
 * Renew now, if the tab is in use.
 *
 * A 401 means the server no longer accepts the token (it expired, or it was
 * logged out somewhere else): the gate goes back to the sign-in screen, which
 * is where the next request would have sent it anyway.
 */
export async function renewNow(): Promise<void> {
  const base = serverBase();
  if (!base) return;
  const token = conn.config.apiToken?.trim();
  if (!token) return;
  const visible = typeof document === 'undefined' || document.visibilityState === 'visible';
  if (!renewalDue({ visible, hasToken: true, lastActivity, now: Date.now() })) return;
  try {
    const answer = await renewSession(base, token, fetch);
    if (answer.token) storeToken(answer.token);
    else if (answer.refused) auth.gate = 'login';
  } catch {
    /* keep the token we have; the next tick tries again */
  }
}

/** Start renewing the session while this tab is being used. Idempotent. */
export function startSessionRenewal(): void {
  if (typeof window === 'undefined') return;
  if (!activityWired) {
    activityWired = true;
    // Capture and passive: these events are read, never consumed.
    for (const event of ['pointerdown', 'keydown', 'wheel', 'touchstart']) {
      window.addEventListener(event, noteActivity, { passive: true, capture: true });
    }
    document.addEventListener('visibilitychange', noteActivity);
  }
  if (renewalTimer !== null) return;
  renewalTimer = setInterval(() => {
    void renewNow();
  }, RENEW_EVERY_MS);
}

/** Stop the timer: the session is over, or another tab is driving it. */
export function stopSessionRenewal(): void {
  if (renewalTimer === null) return;
  clearInterval(renewalTimer);
  renewalTimer = null;
}

/**
 * Decide which gate to show. Fail OPEN on any network/legacy error so a server
 * without accounts (or an unreachable one) never traps the user behind a login
 * they can't satisfy — a manually pasted token must keep working.
 */
export async function refreshAuthGate(): Promise<void> {
  const base = serverBase();
  if (!base) {
    // Direct mode / no server configured — nothing to gate.
    auth.gate = 'authed';
    return;
  }
  auth.checking = true;
  auth.error = '';
  try {
    const res = await fetch(`${base}/api/auth/status`, { signal: AbortSignal.timeout(5000) });
    if (!res.ok) {
      // 404 (legacy server without accounts) or any other status → don't block.
      auth.gate = 'authed';
      return;
    }
    const data = (await res.json()) as { setupRequired?: boolean };
    if (data.setupRequired) {
      auth.gate = 'setup';
      return;
    }
    // Accounts exist. A token is required — check whether the one we have works.
    const token = conn.config.apiToken?.trim();
    if (!token) {
      auth.gate = 'login';
      return;
    }
    const me = await fetch(`${base}/api/auth/me`, {
      headers: { authorization: `Bearer ${token}` },
      signal: AbortSignal.timeout(5000),
    });
    if (me.ok) {
      try {
        const body = (await me.json()) as { username?: string; role?: string };
        auth.username = body.username ?? '';
        auth.role = body.role ?? '';
      } catch { /* username is cosmetic */ }
      auth.gate = 'authed';
      startSessionRenewal();

      // Best-effort session sliding refresh
      try {
        const r = await fetch(`${base}/api/auth/refresh`, {
          method: 'POST',
          headers: { authorization: `Bearer ${token}` },
        });
        if (r.ok) {
          const body = (await r.json()) as { token?: string };
          if (body.token) storeToken(body.token);
        }
      } catch {
        /* keep existing token; refresh is best-effort */
      }
    } else {
      auth.gate = 'login';
    }
  } catch {
    // Network error — let the normal connection flow surface it; don't trap.
    auth.gate = 'authed';
  } finally {
    auth.checking = false;
  }
}

async function errorText(res: Response): Promise<string> {
  try {
    const body = (await res.json()) as { error?: string; retryAfterSecs?: number };
    // 429 is the login throttle: say it in the reader's language, with the
    // wait the server asked for, instead of showing the server's English.
    if (res.status === 429) {
      const secs = body?.retryAfterSecs ?? Number(res.headers.get('retry-after') ?? 0);
      return copyFor(app.locale).loginTooManyAttempts.replace('{secs}', String(secs));
    }
    if (body?.error) return body.error;
  } catch { /* not JSON */ }
  return `HTTP ${res.status}`;
}

/** Create the admin account (setup mode), then log straight in. */
export async function setupAdmin(username: string, password: string): Promise<void> {
  const base = serverBase();
  if (!base) throw new Error('Configure a server URL first');
  auth.busy = true;
  auth.error = '';
  try {
    const res = await fetch(`${base}/api/auth/setup`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ username, password }),
    });
    if (!res.ok) throw new Error(await errorText(res));
    // Account created — obtain a token for it.
    await login(username, password);
  } catch (e) {
    auth.error = (e as Error).message;
    throw e;
  } finally {
    auth.busy = false;
  }
}

/** Log in and store the returned JWT. On success the gate opens. */
export async function login(username: string, password: string): Promise<void> {
  const base = serverBase();
  if (!base) throw new Error('Configure a server URL first');
  auth.busy = true;
  auth.error = '';
  try {
    const res = await fetch(`${base}/api/auth/login`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ username, password }),
    });
    if (!res.ok) throw new Error(await errorText(res));
    const body = (await res.json()) as { token?: string };
    if (!body.token) throw new Error('server did not return a token');
    storeToken(body.token);
    auth.username = username.trim();
    auth.gate = 'authed';
    // Reload so the WebSocket and backend-state fetches start fresh WITH the
    // token (they ran once at load, before auth, and don't re-init on gate
    // change). persistConfig has already written the token to localStorage, so
    // the reloaded app comes up authenticated. Avoids the manual-refresh step.
    if (typeof window !== 'undefined') {
      setTimeout(() => window.location.reload(), 50);
    }
  } catch (e) {
    auth.error = (e as Error).message;
    throw e;
  } finally {
    auth.busy = false;
  }
}

/**
 * Log out: the server forgets this token, then so does the tab.
 *
 * It used to be the tab alone. A token copied off a phone that was lost kept
 * working for the rest of its seven days, which is the case this endpoint
 * exists for. A server that cannot be reached does not trap the person here:
 * the tab leaves anyway and the token expires on its own.
 */
export async function logout(): Promise<void> {
  const base = serverBase();
  const token = conn.config.apiToken?.trim();
  stopSessionRenewal();
  if (base && token) await revokeSession(base, token, fetch);
  conn.config.apiToken = '';
  persistConfig();
  auth.username = '';
  auth.role = '';
  auth.gate = 'login';
}

// ── API keys (long-lived tokens managed from settings) ──────────────────────

export interface ApiKeyInfo {
  id: string;
  label: string;
  createdAt: string;
  /** `null` when no use of it is known; absent from a server that keeps no note. */
  lastUsedAt?: string | null;
  /** Present on a service key: the only repositories it launches jobs on. */
  repos?: string[];
}

/**
 * Change the account's password, with the current one in hand.
 *
 * The refusal carries the server's `code` (`wrong_current_password`,
 * `password_too_short`) so the screen can say it in the reader's language; the
 * message is the fallback for a code this client does not know yet.
 */
export async function changePassword(
  currentPassword: string,
  newPassword: string,
): Promise<void> {
  const base = serverBase();
  if (!base) throw new Error('Configure a server URL first');
  const res = await serverFetch(`${base}/api/auth/password`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ currentPassword, newPassword }),
    signal: AbortSignal.timeout(8000),
  });
  if (res.ok) return;
  const body = (await res.json().catch(() => ({}))) as { error?: string; code?: string };
  throw Object.assign(new Error(body.error ?? `HTTP ${res.status}`), {
    code: body.code ?? null,
  });
}

/** The keys, and since when the server writes down their uses. */
export async function listApiKeys(): Promise<{ keys: ApiKeyInfo[]; usesSince?: string }> {
  const base = serverBase();
  if (!base) return { keys: [] };
  const res = await serverFetch(`${base}/api/auth/api-keys`, { signal: AbortSignal.timeout(8000) });
  if (!res.ok) throw new Error(await errorText(res));
  const body = (await res.json()) as { keys?: ApiKeyInfo[]; usesSince?: string };
  return { keys: body.keys ?? [], usesSince: body.usesSince };
}

/** Create a key; the raw secret is returned ONCE and must be copied now. */
export async function createApiKey(
  label?: string,
  repos: string[] = [],
): Promise<{ key: string; label: string }> {
  const base = serverBase();
  if (!base) throw new Error('Configure a server URL first');
  const res = await serverFetch(`${base}/api/auth/api-keys`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({
      label: label?.trim() || undefined,
      repos: repos.length ? repos : undefined,
    }),
    signal: AbortSignal.timeout(8000),
  });
  if (!res.ok) throw new Error(await errorText(res));
  return (await res.json()) as { key: string; label: string };
}

export async function revokeApiKey(id: string): Promise<void> {
  const base = serverBase();
  if (!base) throw new Error('Configure a server URL first');
  const res = await serverFetch(`${base}/api/auth/api-keys/${encodeURIComponent(id)}`, {
    method: 'DELETE',
    signal: AbortSignal.timeout(8000),
  });
  if (!res.ok) throw new Error(await errorText(res));
}

// Wire the 401 hook once: any protected request that comes back unauthenticated
// (token expired/revoked) bounces the UI back to the login screen.
setUnauthorizedHandler(() => {
  if (auth.gate !== 'authed') return;
  stopSessionRenewal();
  auth.gate = 'login';
});
