import { uniqueBy } from '$lib/unique';

/**
 * The asset manager's list: loose files and collapsed project rows, together.
 *
 * The screen exists so someone can see what is filling the disk and remove it.
 * Two consequences shape everything here:
 *
 *  - **A project is one row, not a section.** It competes for position with the
 *    loose files instead of sitting in its own block, so touching a project
 *    lifts its row to the top without expanding the list. The global view stays
 *    short while still saying openly that there is more inside — which is what
 *    keeps hard per-project isolation from leaving you blind about the total.
 *  - **Size is the headline, not the count.** "10 artefactos" cannot tell you
 *    whether opening it is worth the click: ten can be 500 MB and forty can be
 *    2 MB. Counts are the secondary line.
 *
 * Server side: `GET /api/assets` (crates/blazer-server/src/file_handlers.rs).
 */

export interface AssetFile {
  id: string;
  sessionId: string;
  originalName: string;
  storedName: string;
  sizeBytes: number;
  createdAt: string;
  mimeType: string;
  kind: string;
}

export interface ProjectAssetSummary {
  slug: string;
  fileCount: number;
  artifactCount: number;
  sizeBytes: number;
  newestAt: string | null;
}

/** One file inside a chat's group: a published artifact or an upload. */
export interface ChatAssetItem {
  id: string;
  sessionId: string;
  name: string;
  storedName: string;
  mimeType: string;
  kind: string;
  sizeBytes: number;
  createdAt: string;
  /** `model` for something the agent published, `user` for an upload. */
  origin: 'model' | 'user';
}

/** A chat without a project, with everything it has produced or received. */
export interface ChatAssetGroup {
  sessionId: string;
  title: string;
  sizeBytes: number;
  newestAt: string | null;
  items: ChatAssetItem[];
}

export type AssetRow =
  | { type: 'file'; key: string; name: string; sizeBytes: number; at: string; file: AssetFile }
  | {
      type: 'project';
      key: string;
      name: string;
      sizeBytes: number;
      at: string;
      summary: ProjectAssetSummary;
    }
  | {
      type: 'chat';
      key: string;
      name: string;
      sizeBytes: number;
      at: string;
      chat: ChatAssetGroup;
    };

export type AssetSort = 'recent' | 'largest';

/** The subtitle under a loose file. It used to be the session id — a uuid under
 * every row, which tells a person nothing. The conversation's title is what
 * identifies the row; the id stays only for a session with no title at all.
 * `titles` is id → title, built from the sessions the client already lists. */
export function assetSessionLabel(
  sessionId: string,
  titles: Record<string, string | undefined>,
): string {
  const title = titles[sessionId]?.trim();
  return title || sessionId;
}

/** Human size. Bytes are what the user is trying to reclaim, so never hide them. */
export function formatSize(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes < 0) return '—';
  if (bytes < 1024) return `${bytes} B`;
  const units = ['kB', 'MB', 'GB', 'TB'];
  let value = bytes / 1024;
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit++;
  }
  // One decimal below 10 so 1.4 GB does not read as 1 GB.
  return `${value < 10 ? value.toFixed(1) : Math.round(value)} ${units[unit]}`;
}

/**
 * One list from the two shapes the endpoint returns.
 *
 * A project with no timestamp (nothing in it yet) sorts last under `recent`
 * rather than first: an empty group is not news.
 */
export function buildAssetRows(
  files: AssetFile[],
  projects: ProjectAssetSummary[],
  /** What an untitled chat is called, in the language the screen speaks. */
  untitled: string,
  sort: AssetSort = 'recent',
  chats: ChatAssetGroup[] = [],
): AssetRow[] {
  const rows: AssetRow[] = [
    ...files.map(
      (file): AssetRow => ({
        type: 'file',
        key: `file:${file.id}`,
        name: file.originalName || file.storedName || file.id,
        sizeBytes: file.sizeBytes ?? 0,
        at: file.createdAt ?? '',
        file,
      }),
    ),
    ...projects.map(
      (summary): AssetRow => ({
        type: 'project',
        key: `project:${summary.slug}`,
        name: summary.slug,
        sizeBytes: summary.sizeBytes ?? 0,
        at: summary.newestAt ?? '',
        summary,
      }),
    ),
    // A chat with nothing inside is not a row worth showing (the server
    // already drops them; this is the guard for a stale response).
    ...chats
      .filter((chat) => chat.items.length > 0)
      .map(
        (chat): AssetRow => ({
          type: 'chat',
          key: `chat:${chat.sessionId}`,
          name: chatRowName(chat, untitled),
          sizeBytes: chat.sizeBytes ?? 0,
          at: chat.newestAt ?? '',
          // One row per file inside the chat: the panel keys each one by its
          // id, and the server's list joins artifacts and uploads, so the same
          // id can appear twice. The first one wins.
          chat: { ...chat, items: uniqueBy(chat.items, (item) => item.id) },
        }),
      ),
  ];

  rows.sort((a, b) =>
    sort === 'largest' ? b.sizeBytes - a.sizeBytes : b.at.localeCompare(a.at),
  );
  return rows;
}

/**
 * The rows of one project, opened in the manager.
 *
 * The same shapes as the global view, one level down: a chat inside a project
 * is a group of its own, exactly like a chat without one (lote 17). The uploads
 * and artifacts no chat claims — a conversation that was deleted keeps its
 * records in the project's pile — stay flat rows, or those bytes could not be
 * deleted from here.
 */
export function buildScopeAssetRows(
  files: AssetFile[],
  chats: ChatAssetGroup[],
  /** What an untitled chat is called, in the language the screen speaks. */
  untitled: string,
  sort: AssetSort = 'recent',
): AssetRow[] {
  const grouped = new Set(chats.flatMap((chat) => chat.items.map((item) => item.id)));
  return buildAssetRows(files.filter((file) => !grouped.has(file.id)), [], untitled, sort, chats);
}

/** The name of a chat row. A conversation with no title still needs one to
 *  click, and the empty string would leave a blank row. `untitled` comes from
 *  the screen's own copy (`assetUntitled`), so the row speaks the app's
 *  language instead of the Spanish one it used to fall back to. */
export function chatRowName(group: ChatAssetGroup, untitled: string): string {
  return group.title.trim() || untitled;
}

/** The words a project row borrows from the screen's own copy. Passing them in
 *  is what makes the row speak the app's language instead of the Spanish one it
 *  used to fall back to. */
export interface ProjectRowCopy {
  yours: string;
  agent: string;
  empty: string;
}

/** What a project row says under its name. */
export function describeProject(summary: ProjectAssetSummary, copy: ProjectRowCopy): string {
  const parts: string[] = [];
  if (summary.fileCount) parts.push(copy.yours.replace('{count}', String(summary.fileCount)));
  if (summary.artifactCount) parts.push(copy.agent.replace('{count}', String(summary.artifactCount)));
  return parts.join(' · ') || copy.empty;
}

/**
 * The sentence shown before confirming a delete.
 *
 * Naming the sessions is the point: a delete whose consequences you cannot see
 * is one people either avoid or regret. When several hold the same bytes, say
 * that the file survives — otherwise the warning reads as "this destroys it"
 * and nobody dares press it.
 *
 * The three sentences are the screen's (`copy.*Del*`), not this module's: one
 * of these texts was still Spanish-only for an English reader.
 */
export interface DeleteImpactCopy {
  alone: string;
  keptByOne: string;
  keptByMany: string;
}

export function describeDeleteImpact(
  references: AssetFile[],
  currentId: string,
  copy: DeleteImpactCopy,
): string {
  const others = references.filter((ref) => ref.id !== currentId);
  if (others.length === 0) {
    return copy.alone;
  }
  const sessions = new Set(others.map((ref) => ref.sessionId));
  const count = sessions.size;
  return count === 1
    ? copy.keptByOne
    : copy.keptByMany.replace('{count}', String(count));
}
