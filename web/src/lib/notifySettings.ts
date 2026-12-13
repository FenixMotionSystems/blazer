// The notices' switch, as every device reads it: `GET /api/settings/notify`.
//
// Decision 6.4 in the owner's words: notices are «desactivados por defecto y
// con interruptor; cuando están encendidos, solo para el Coder, las tareas
// largas y las sesiones que no están en foco; no para el chat normal». The
// research of lote 211 fixed the details: a long task is a turn (or a Coder
// job) that took 60 s or more of wall clock and is announced when it ends; a
// permission or a question is announced after 15 s with nobody in front of it
// and taken back when it is answered.
//
// The preference lives on the server (`notify-settings.json`), like the
// co-author switch, so the phone, the laptop and the TUI answer the same. What
// stays in each browser — the system permission, the push subscription — is
// not here.
//
// Absent means OFF. A page that has not heard from the server yet is not a yes.

import type { NotifyReason } from '$lib/notifications';

export type NoticeOrigin = 'remote' | 'chat' | 'coder';

/** The three boxes under the master switch. */
export type NotifyBox = 'coder' | 'long_tasks' | 'permissions';

export interface NotifySettings {
  /** The master switch. OFF unless somebody turned it on. */
  enabled: boolean;
  /** Coder jobs: they are never in front of the person by definition. */
  coder: boolean;
  /** Turns and jobs that took `long_task_seconds` or more, at the end. */
  long_tasks: boolean;
  /** Permissions and questions, after nobody has been in front of them. */
  permissions: boolean;
  long_task_seconds: number;
}

/** A turn of this many seconds or more is a long one (lote 211). */
export const DEFAULT_LONG_TASK_SECONDS = 60;

/** How long an ask waits with nobody in front of it: 15 s, the same clock the
 *  server uses (`push::ASK_GRACE`). A constant, not a preference. */
export const ASK_GRACE_MS = 15_000;

export const DEFAULT_NOTIFY_SETTINGS: NotifySettings = {
  enabled: false,
  coder: true,
  long_tasks: true,
  permissions: true,
  long_task_seconds: DEFAULT_LONG_TASK_SECONDS,
};

function boolean(value: unknown, fallback: boolean): boolean {
  return typeof value === 'boolean' ? value : fallback;
}

/** What the server said, made safe: a missing or unreadable field falls back to
 *  the factory answer. The master switch is the one that never guesses — a body
 *  without `enabled` is off. */
export function parseNotifySettings(body: unknown): NotifySettings {
  const record = (body && typeof body === 'object' ? body : {}) as Record<string, unknown>;
  const seconds = record.long_task_seconds;
  return {
    enabled: boolean(record.enabled, DEFAULT_NOTIFY_SETTINGS.enabled),
    coder: boolean(record.coder, DEFAULT_NOTIFY_SETTINGS.coder),
    long_tasks: boolean(record.long_tasks, DEFAULT_NOTIFY_SETTINGS.long_tasks),
    permissions: boolean(record.permissions, DEFAULT_NOTIFY_SETTINGS.permissions),
    long_task_seconds:
      typeof seconds === 'number' && Number.isFinite(seconds) && seconds > 0
        ? Math.round(seconds)
        : DEFAULT_NOTIFY_SETTINGS.long_task_seconds,
  };
}

/** A partial update: only what changed, so a tab that flips the master switch
 *  does not carry the three boxes underneath with it. */
export function notifySettingsBody(partial: Partial<NotifySettings>): Partial<NotifySettings> {
  const body: Partial<NotifySettings> = {};
  if (partial.enabled !== undefined) body.enabled = partial.enabled;
  if (partial.coder !== undefined) body.coder = partial.coder;
  if (partial.long_tasks !== undefined) body.long_tasks = partial.long_tasks;
  if (partial.permissions !== undefined) body.permissions = partial.permissions;
  if (partial.long_task_seconds !== undefined) body.long_task_seconds = partial.long_task_seconds;
  return body;
}

/** Whether `tookMs` of clock is a long task under these settings. */
export function isLongTask(settings: NotifySettings, tookMs: number | undefined): boolean {
  if (typeof tookMs !== 'number' || !Number.isFinite(tookMs)) return false;
  return tookMs >= settings.long_task_seconds * 1000;
}

/** Which box covers this notice, or `null` when nothing does. A Coder job is
 *  the Coder box; a permission or a question is its own; a finished turn is a
 *  long task or nothing at all — «el chat normal no avisa nunca» is exactly
 *  this `long_tasks` look, since a chat that answers in two seconds never gets
 *  there. Mirrors `push::is_announced`. */
export function claimFor(reason: NotifyReason, origin: NoticeOrigin): NotifyBox | null {
  if (origin === 'coder') return 'coder';
  if (reason === 'permission' || reason === 'answer') return 'permissions';
  if (reason === 'done') return 'long_tasks';
  return null;
}

/** Whether the person asked to be told about this one. */
export function mayAnnounce(
  settings: NotifySettings,
  claim: NotifyBox | null,
  longEnough: boolean,
): boolean {
  if (!settings.enabled || !claim) return false;
  if (claim === 'long_tasks') return settings.long_tasks && longEnough;
  return claim === 'coder' ? settings.coder : settings.permissions;
}

/** A permission or a question is not announced on the spot: it waits out
 *  `ASK_GRACE_MS` with nobody in front of it (`shouldNotify` is asked again at
 *  the deadline). */
export function waitsOutItsGrace(reason: NotifyReason): boolean {
  return reason === 'permission' || reason === 'answer';
}
