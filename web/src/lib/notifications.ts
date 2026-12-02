// What the browser announces when a session needs its person or finishes a
// turn.
//
// Everything here is pure: the wording, the decision to speak and the reading
// of a state change are pinned by tests. `$lib/stores/notifications.svelte`
// owns the permission, the sockets it listens to and the `Notification`
// objects themselves.

import type { RemoteState } from '$lib/remote/sessions';

export type NotifyReason = 'permission' | 'answer' | 'done';

/** The session a notification opens, and how it is named. */
export interface NotifySubject {
  id: string;
  title: string;
  /** The computer a remote session runs on; empty for the server's own. */
  machine?: string;
}

/** The four sentences the body can be, already in the person's language. */
export interface NotifyCopy {
  /** «espera tu permiso para», followed by the tool's name. */
  permissionTool: string;
  permission: string;
  answer: string;
  done: string;
}

export interface NotifyWords {
  title: string;
  body: string;
}

/** «Blazer · workstation» / «espera tu permiso para bash», as the design asks. The
 *  computer names a remote session; a server session is named by its title. */
export function notificationText(
  reason: NotifyReason,
  subject: NotifySubject,
  copy: NotifyCopy,
  toolName?: string,
): NotifyWords {
  const label = subject.machine?.trim() || subject.title?.trim() || '';
  const tool = toolName?.trim();
  let body: string;
  switch (reason) {
    case 'permission':
      body = tool ? `${copy.permissionTool} ${tool}` : copy.permission;
      break;
    case 'answer':
      body = copy.answer;
      break;
    default:
      body = copy.done;
  }
  return { title: label ? `Blazer · ${label}` : 'Blazer', body };
}

export interface NotifyCheck {
  /** The person's switch (Ajustes > Avisos). */
  enabled: boolean;
  /** `Notification.permission`, or `'unsupported'` where the API is absent. */
  permission: 'granted' | 'denied' | 'default' | 'unsupported';
  /** The session open in this tab right now, if any. */
  openSessionId: string | null;
  /** True when this tab is the one in front. */
  pageVisible: boolean;
}

/** A session that is open in the tab you are looking at needs no notice: you
 *  are watching it happen. Everything else does. */
export function shouldNotify(check: NotifyCheck, sessionId: string): boolean {
  if (!check.enabled || check.permission !== 'granted') return false;
  return !(check.pageVisible && check.openSessionId === sessionId);
}

/** What a remote session's state change is worth telling, if anything. A
 *  missing previous state (the first time the list shows it) is not news. */
export function remoteTransitionReason(
  previous: RemoteState | undefined,
  next: RemoteState | undefined,
): NotifyReason | null {
  if (!previous || previous === next) return null;
  if (next === 'waiting_permission') return 'permission';
  if (next === 'waiting_answer') return 'answer';
  if (next === 'idle' && previous === 'working') return 'done';
  return null;
}

/** What one frame of a session that lives on the server is worth telling. A
 *  call that needs no approval is not a question for the person; neither is a
 *  chunk of text. */
export function serverFrameReason(frame: {
  type?: unknown;
  requires_approval?: unknown;
}): NotifyReason | null {
  switch (frame.type) {
    case 'tool_request':
      return frame.requires_approval === true ? 'permission' : null;
    case 'ask_user_question':
      return 'answer';
    case 'done':
      return 'done';
    default:
      return null;
  }
}

/**
 * The note `POST /api/push/presence` carries: which session this tab is
 * showing, whether it is in front, and — when the browser has a push
 * subscription — which browser it is. The server keeps the endpoint as the
 * owner of that session, so the notice goes to this browser and not to every
 * browser the person happens to have. Blazer is one person: this is not a user
 * id, it is a tab's browser.
 */
export function presenceBody(
  sessionId: string,
  visible: boolean,
  endpoint: string | null | undefined,
): { session_id: string; visible: boolean; endpoint?: string } {
  const body: { session_id: string; visible: boolean; endpoint?: string } = {
    session_id: sessionId.trim(),
    visible,
  };
  const trimmed = endpoint?.trim();
  if (trimmed) body.endpoint = trimmed;
  return body;
}

export type PushSupport =
  | 'supported'
  | 'insecure'
  | 'ios-needs-install'
  | 'no-notifications'
  | 'no-service-worker'
  | 'no-push';

export interface PushEnvironment {
  notifications: boolean;
  serviceWorker: boolean;
  pushManager: boolean;
  secureContext: boolean;
  ios: boolean;
  standalone: boolean;
}

/** Whether this browser can be woken with the tab closed, and when not, the
 *  honest reason to show in Ajustes. In-page notices keep working either way. */
export function pushSupport(env: PushEnvironment): PushSupport {
  if (!env.secureContext) return 'insecure';
  // iOS only exposes the push APIs to a web app installed on the home screen.
  if (env.ios && !env.standalone) return 'ios-needs-install';
  if (!env.notifications) return 'no-notifications';
  if (!env.serviceWorker) return 'no-service-worker';
  if (!env.pushManager) return 'no-push';
  return 'supported';
}
