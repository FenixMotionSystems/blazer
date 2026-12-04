/**
 * The library, read from `GET /api/library`, and the one write it needs: making
 * a library item an attachment of the chat you are in.
 *
 * A picked item has to arrive with a real id, because that is all a sent
 * message carries (`attachment_ids` in `ws.svelte.ts`). The server copies it
 * into this chat's own pile and answers with the record — no bytes leave the
 * browser, which is the whole point of picking something already stored.
 */
import { serverFetch } from '$lib/stores/connection.svelte';
import { libraryPath, type LibraryChat, type LibraryItem } from '$lib/artifactLibrary';

/** How long a listing is trusted before opening the picker fetches it again. */
const FRESH_MS = 30_000;

export const library = $state({
  chats: [] as LibraryChat[],
  loading: false,
  error: null as string | null,
  fetchedAt: 0,
  /** Which library is in `chats`: a project slug, `''` for the loose chats, or
   *  `null` for the whole server. The page and the picker ask for different
   *  ones, so a listing is only fresh for the scope it was fetched for. */
  fetchedFor: null as string | null,
});

/**
 * GET /api/library — the conversations with something in them.
 *
 * `project` is the library the caller needs: a slug (the `@` picker of a chat
 * inside a project), `''` (a chat with no project) or `null` (the library
 * page, every project with its label). The narrowing is the server's job.
 */
export async function fetchLibrary(
  project: string | null = null,
  force = false,
): Promise<void> {
  const fresh =
    library.fetchedFor === project && Date.now() - library.fetchedAt < FRESH_MS;
  if (!force && fresh) return;
  library.loading = true;
  library.error = null;
  try {
    const res = await serverFetch(libraryPath(project));
    if (!res.ok) throw new Error(`HTTP ${res.status}`);
    const data = await res.json();
    library.chats = Array.isArray(data?.chats) ? data.chats : [];
    library.fetchedAt = Date.now();
    library.fetchedFor = project;
  } catch (error) {
    library.chats = [];
    library.error = String(error);
  } finally {
    library.loading = false;
  }
}

/** What the composer needs from the adopted record, and nothing else. */
export interface AdoptedAttachment {
  id: string;
  name: string;
  kind: string;
  mimeType: string;
  sizeBytes: number;
}

/**
 * POST /api/attachments/adopt/{session} — attach a library item to this chat.
 *
 * The item says where it comes from (`origin`) and which chat it lives in, so
 * the server can find the bytes of an upload or of an artifact and copy them
 * into the chat that is sending.
 */
export async function adoptLibraryItem(
  sessionId: string,
  item: LibraryItem,
): Promise<AdoptedAttachment> {
  const res = await serverFetch(`/api/attachments/adopt/${encodeURIComponent(sessionId)}`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({
      origin: item.origin,
      source_session_id: item.sessionId,
      item_id: item.id,
    }),
  });
  if (!res.ok) {
    const body = await res.text();
    throw new Error(body || `HTTP ${res.status}`);
  }
  const record = await res.json();
  return {
    id: record.id,
    name: record.originalName ?? item.name,
    kind: record.kind ?? item.kind,
    mimeType: record.mimeType ?? item.mimeType,
    sizeBytes: record.sizeBytes ?? item.sizeBytes,
  };
}
