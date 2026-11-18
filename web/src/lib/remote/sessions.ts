// The sessions that run on somebody's computer, as the sidebar shows them.
//
// The server keeps every session in one list and marks the remote ones with
// `origin: "remote"` (see crates/blazer-server/src/remote.rs). Everything here
// is pure so the list's wording and colours are pinned by tests rather than by
// looking at a screenshot.

import type { TranslationKey } from '$lib/i18n';

export type RemoteState = 'idle' | 'working' | 'waiting_permission' | 'waiting_answer';

export interface RemoteSessionRow {
  id: string;
  title: string;
  /** The computer's name ("workstation", "portatil"). Empty when the server sent none. */
  machine: string;
  state: RemoteState;
  connected: boolean;
  workspace: string;
  lastAt: string;
}

const REMOTE_STATES: readonly RemoteState[] = [
  'idle',
  'working',
  'waiting_permission',
  'waiting_answer',
];

/** A state the client understands; anything else is idle, never a blank row. */
export function asRemoteState(value: unknown): RemoteState {
  return REMOTE_STATES.includes(value as RemoteState) ? (value as RemoteState) : 'idle';
}

/** The remote rows of a `GET /api/sessions` answer, in the order the server sent them. */
export function remoteRowsFromSessions(payload: unknown): RemoteSessionRow[] {
  const sessions = (payload as { sessions?: unknown } | null)?.sessions;
  if (!Array.isArray(sessions)) return [];

  const rows: RemoteSessionRow[] = [];
  for (const entry of sessions) {
    if (!entry || typeof entry !== 'object') continue;
    const row = entry as Record<string, unknown>;
    if (row.origin !== 'remote') continue;
    const id = typeof row.id === 'string' ? row.id.trim() : '';
    if (!id) continue;
    const title = typeof row.title === 'string' && row.title.trim() ? row.title.trim() : id;
    rows.push({
      id,
      title,
      machine: typeof row.machine === 'string' ? row.machine.trim() : '',
      state: asRemoteState(row.state),
      connected: row.connected !== false,
      workspace: typeof row.project_dir === 'string' ? row.project_dir : '',
      lastAt: typeof row.last_updated === 'string' ? row.last_updated : '',
    });
  }
  return rows;
}

/** What the row says it is doing. A missing owner outranks whatever it was doing. */
export function remoteStateLabelKey(row: { connected: boolean; state: RemoteState }): TranslationKey {
  if (!row.connected) return 'remoteDisconnected';
  switch (row.state) {
    case 'working':
      return 'remoteWorking';
    case 'waiting_permission':
      return 'remoteWaitingPermission';
    case 'waiting_answer':
      return 'remoteWaitingAnswer';
    default:
      return 'remoteIdle';
  }
}

/** The dot beside the computer icon: green means it is there and free. */
export function remoteStateDotClass(row: { connected: boolean; state: RemoteState }): string {
  if (!row.connected) return 'dot-dim';
  switch (row.state) {
    case 'working':
      return 'dot-accent';
    case 'waiting_permission':
    case 'waiting_answer':
      return 'dot-yellow';
    default:
      return 'dot-green';
  }
}
