/** Renaming a session from the sidebar.
 *
 *  The title a person types travels to the same place `/session rename` writes
 *  it from the TUI: `POST /api/sessions/{id}/rename`, which stores it in the
 *  transcript with the title locked, so the auto-namer never overwrites it.
 *  Kept out of the component so the rules below can be tested without a DOM.
 */

/** One line, trimmed. A title with a newline breaks the row it lives in, and a
 *  blank one leaves a row nobody can find, so it is refused instead. */
export function cleanSessionTitle(raw: string): string {
  return raw.replace(/\s+/g, ' ').trim();
}

/** A session that runs on somebody's computer keeps its title there: renaming
 *  the copy here would say something the session itself does not say. Those
 *  rows come from `remoteList` and carry no actions at all; this is the guard
 *  for a row that ever grows an origin of its own. */
export function canRenameSession(session: unknown): boolean {
  const origin = (session as { origin?: unknown } | null | undefined)?.origin;
  return origin !== 'remote';
}

export type RenameOutcome =
  | { ok: true; title: string }
  | { ok: false; reason: 'empty' | 'server' };

export async function renameSessionOnServer(
  baseUrl: string,
  id: string,
  rawTitle: string,
  doFetch: (input: string, init: RequestInit) => Promise<Response>,
): Promise<RenameOutcome> {
  const title = cleanSessionTitle(rawTitle);
  if (!title) return { ok: false, reason: 'empty' };
  if (!id.trim()) return { ok: false, reason: 'server' };
  let res: Response | null = null;
  try {
    res = await doFetch(`${baseUrl}/api/sessions/${encodeURIComponent(id)}/rename`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ title }),
    });
  } catch {
    res = null;
  }
  // The row follows the server only when the server took it: a failed save
  // must not leave the sidebar telling a title the session does not have.
  if (!res || !res.ok) return { ok: false, reason: 'server' };
  return { ok: true, title };
}
