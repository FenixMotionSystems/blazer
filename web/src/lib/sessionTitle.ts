// Names a chat carries before it has a real title. The server always says
// "New conversation" (it does not know the web's language), so every
// language's placeholder has to count, not just the current one.
const PLACEHOLDER_TITLES = new Set(['new conversation', 'nueva conversación', 'nuevo chat']);

export function isPlaceholderSessionTitle(title: string | null | undefined): boolean {
  const normalized = (title ?? '').trim().toLowerCase();
  return normalized === '' || PLACEHOLDER_TITLES.has(normalized);
}

/** The bits of a chat the sidebar's "Recientes" list needs. */
export interface RecentSessionish {
  id: string;
  projectSlug?: string | null;
  /** Messages the session holds. `undefined` means nobody said, which is not
   *  the same as zero. */
  messageCount?: number;
}

/**
 * What "Recientes" lists: the loose chats (not inside a project) somebody has
 * written in, plus the one on screen.
 *
 * The empty session is the server's: it opens one and lists it before a single
 * message exists (PENDIENTES 21-11 shows "New conversation" sitting in Recientes
 * for that reason). It stays listed while it is the chat on screen — hiding the
 * conversation you are typing in would lose it. A session whose count is
 * unknown stays listed too: hiding a chat with content is worse than showing an
 * empty one.
 *
 * Order is the caller's (the sidebar sorts by real recency first).
 */
export function recentSessions<T extends RecentSessionish>(
  sessions: readonly T[],
  options: { activeId?: string | null; projectSessionIds?: ReadonlySet<string> },
): T[] {
  const inProject = options.projectSessionIds;
  const activeId = options.activeId ?? null;
  return sessions.filter((session) => {
    if (inProject?.has(session.id) || session.projectSlug) return false;
    return session.messageCount !== 0 || session.id === activeId;
  });
}
