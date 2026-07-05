// Guards against a "ghost" session reappearing in the sidebar after the user
// deletes it. Session ids are server-generated UUIDs, so there's no session
// reuse to worry about — a permanent (until page reload) in-memory set is
// enough; no expiry logic needed.
//
// Why this exists: deleting a session while its agent is still generating
// removes it from app.chatSessions immediately (optimistic UI), but the
// server's DeleteSession handler races with the in-flight generation task —
// even with server-side cancellation, a chunk already in flight can still
// arrive after the optimistic removal. setChatSessionMetadata's upsert (which
// exists for a different, legitimate case: a metadata update arriving before
// the next session_list refresh) would otherwise recreate the just-deleted
// session as a placeholder entry, showing title/preview for a session that no
// longer exists on disk.

const deletedSessionIds = new Set<string>();

export function markSessionDeleted(id: string): void {
  deletedSessionIds.add(id);
}

export function isSessionDeleted(id: string): boolean {
  return deletedSessionIds.has(id);
}

/** Test-only reset — the module-level Set would otherwise leak between test files. */
export function _resetSessionTombstonesForTest(): void {
  deletedSessionIds.clear();
}
