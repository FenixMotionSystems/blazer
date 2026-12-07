import { uniqueBy } from '$lib/unique';

/**
 * The library as the person sees it: two tabs, and inside each one the
 * conversations, newest first.
 *
 * One component feeds both places it is shown — the `@` picker above the
 * composer and the library page in Settings — because they are the same thing
 * asked twice: "what do I already have, in this chat or in this project?".
 * The shape comes from `GET /api/library` (crates/blazer-server/src/files.rs).
 *
 * The behaviour is the Fenix Deck's action selector, copied on purpose (the maintainer,
 * 03-12): a text filter that folds accents, groups that fold and unfold, and a
 * group header that stays stuck to the top while its rows scroll under it. The
 * header itself is CSS (`position: sticky`), which is also what pushes the next
 * group's header up over the previous one.
 */

/** `user` is what the person uploaded, `model` what an agent published. */
export type LibraryOrigin = 'user' | 'model';

/** One file in the library, as the server lists it. */
export interface LibraryItem {
  id: string;
  sessionId: string;
  name: string;
  storedName?: string;
  mimeType: string;
  kind: string;
  sizeBytes: number;
  createdAt: string;
  origin: LibraryOrigin;
}

/** One conversation with everything it holds, as `GET /api/library` returns it. */
export interface LibraryChat {
  sessionId: string;
  title: string;
  /** Project slug, or null for a chat with no project. */
  project: string | null;
  sizeBytes: number;
  newestAt: string | null;
  items: LibraryItem[];
}

/** One collapsible group of the list: a conversation. */
export interface LibrarySessionGroup {
  sessionId: string;
  /** The pretty session title; the caller's "untitled" when it has none. */
  title: string;
  project: string | null;
  items: LibraryItem[];
  /** Timestamp of the newest item, for ordering. */
  newestAt: string;
}

export interface LibraryTabs {
  user: LibrarySessionGroup[];
  agent: LibrarySessionGroup[];
}

export type LibraryTabId = 'user' | 'agent';

/**
 * What the picker asks the server for: the library of one project and nothing
 * else. `project === null` is the library page asking for everything; `''` is a
 * conversation with no project, and the server answers with the loose chats.
 *
 * The narrowing happens on the server (`?project=`), so the names of other
 * projects never travel to this machine: «solo el proyecto actual y sus
 * bindings» was the maintainer's answer on 04-12, and it is what the other harnesses
 * do with `@`.
 */
export function libraryPath(project: string | null): string {
  if (project === null) return '/api/library';
  return `/api/library?project=${encodeURIComponent(project)}`;
}

/**
 * Accents and case out of the way, like the Deck's filter: «informe» finds
 * «Informe_Q3.pdf» and «camion» finds «Camión». Spanish first because that is
 * what the person types, German and French because they appeared in the Deck
 * and cost one line each.
 */
export function fold(text: string): string {
  const map: Record<string, string> = {
    á: 'a', à: 'a', â: 'a', ä: 'a', ã: 'a', å: 'a',
    é: 'e', è: 'e', ê: 'e', ë: 'e',
    í: 'i', ì: 'i', î: 'i', ï: 'i',
    ó: 'o', ò: 'o', ô: 'o', ö: 'o', õ: 'o', ø: 'o',
    ú: 'u', ù: 'u', û: 'u', ü: 'u',
    ý: 'y', ÿ: 'y',
    ñ: 'n', ç: 'c', ł: 'l',
  };
  let out = '';
  for (const ch of text.toLowerCase()) {
    out += map[ch] ?? ch;
  }
  return out
    .replace(/ß/g, 'ss')
    .replace(/æ/g, 'ae')
    .replace(/œ/g, 'oe');
}

const newerFirst = (left: { createdAt: string }, right: { createdAt: string }) =>
  right.createdAt.localeCompare(left.createdAt);

/**
 * The whole library split into the two tabs, each tab grouped by conversation.
 *
 * A conversation appears in a tab only if it has something in it: an empty
 * group is a header with nothing under it. Within a group the newest file is
 * first; groups are ordered by their newest file, so what was just published
 * is at the top of its tab.
 */
export function buildLibrary(chats: LibraryChat[], untitled: string): LibraryTabs {
  const tabs: LibraryTabs = { user: [], agent: [] };
  for (const chat of chats ?? []) {
    const title = (chat.title ?? '').trim() || untitled;
    for (const tab of ['user', 'agent'] as const) {
      const origin: LibraryOrigin = tab === 'user' ? 'user' : 'model';
      // One row per file: the list keys each one by its id, and the server
      // builds `items` by putting artifacts and uploads together, where the
      // same id can arrive twice. The newest of each wins.
      const items = uniqueBy(
        (chat.items ?? []).filter((item) => item.origin === origin).sort(newerFirst),
        (item) => item.id,
      );
      if (items.length === 0) continue;
      // A conversation is one group: its id is the key of the header.
      if (tabs[tab].some((group) => group.sessionId === chat.sessionId)) continue;
      tabs[tab].push({
        sessionId: chat.sessionId,
        title,
        project: chat.project ?? null,
        items,
        newestAt: items[0].createdAt,
      });
    }
  }
  tabs.user.sort((left, right) => right.newestAt.localeCompare(left.newestAt));
  tabs.agent.sort((left, right) => right.newestAt.localeCompare(left.newestAt));
  return tabs;
}

/**
 * What the filter leaves: whole groups when the conversation's own name
 * matches (`planos` finds every file of «Planos de la cocina»), only the
 * matching files otherwise. Empty query keeps everything.
 */
export function filterLibrary(groups: LibrarySessionGroup[], query: string): LibrarySessionGroup[] {
  const needle = fold(query.trim());
  if (!needle) return groups;
  const kept: LibrarySessionGroup[] = [];
  for (const group of groups) {
    if (fold(group.title).includes(needle)) {
      kept.push(group);
      continue;
    }
    const items = group.items.filter((item) => fold(item.name).includes(needle));
    if (items.length > 0) kept.push({ ...group, items });
  }
  return kept;
}

/** How many files a tab would show with this filter: the number on the tab. */
export function countItems(groups: LibrarySessionGroup[]): number {
  return groups.reduce((total, group) => total + group.items.length, 0);
}

/** The tab that asks for a given origin, so `ofOrigin` and the tabs agree. */
export function tabOf(origin: LibraryOrigin): LibraryTabId {
  return origin === 'model' ? 'agent' : 'user';
}
