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
import type { LibraryChat, LibraryItem } from '$lib/artifactLibrary';

/** How long a listing is trusted before opening the picker fetches it again. */
const FRESH_MS = 30_000;

export const library = $state({
  chats: [] as LibraryChat[],
  loading: false,
  error: null as string | null,
  fetchedAt: 0,
});

/** GET /api/library — every conversation with something in it. */
export async function fetchLibrary(force = false): Promise<void> {
  const fresh = Date.now() - library.fetchedAt < FRESH_MS;
  if (!force && fresh) return;
  library.loading = true;
  library.error = null;
  try {
    const res = await serverFetch('/api/library');
    if (!res.ok) throw new Error(`HTTP ${res.status}`);
    const data = await res.json();
    library.chats = Array.isArray(data?.chats) ? data.chats : [];
    library.fetchedAt = Date.now();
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
