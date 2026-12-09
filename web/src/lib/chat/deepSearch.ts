// «Buscar a fondo»: the words inside the conversations, from the chat.
//
// The sidebar's search filters sessions by title and preview — what the list
// already holds. When it finds nothing, the person can ask the server to look
// inside the messages themselves (`GET /api/sessions/deep-search`, see
// `crates/blazer-server/src/session_search.rs`). The server does the matching
// (case- and accent-insensitive) and hands back each fragment already cut into
// before / matched / after, so there is exactly one normalization rule in the
// system and it is the one the tests pin.

import { serverFetch } from '$lib/stores/connection.svelte';

/** One place inside a message where the words appear. */
export interface DeepSearchFragment {
  role: 'user' | 'assistant';
  /** Where the message sits in the conversation the chat will hydrate. */
  message_index: number;
  before: string;
  matched: string;
  after: string;
}

/** One conversation that talks about it, with its fragments. */
export interface DeepSearchGroup {
  session_id: string;
  title: string;
  updated_at: string;
  fragments: DeepSearchFragment[];
}

export interface DeepSearchResult {
  query: string;
  results: DeepSearchGroup[];
  /** `too_short` when the server refused to read every conversation for one
   *  letter. Absent on a real answer, empty or not. */
  reason?: string;
}

/** The floor the server applies too: one letter matches everything. */
export const MIN_DEEP_SEARCH_CHARS = 2;

/** `GET /api/sessions/deep-search?q=…&limit=…`, built in one place so a test
 *  can read it. */
export function deepSearchUrl(baseUrl: string, query: string, limit?: number): string {
  const url = new URL(`${baseUrl.replace(/\/+$/, '')}/api/sessions/deep-search`);
  url.searchParams.set('q', query);
  if (limit !== undefined) url.searchParams.set('limit', String(limit));
  return url.toString();
}

function isFragment(value: unknown): value is DeepSearchFragment {
  if (typeof value !== 'object' || value === null) return false;
  const fragment = value as Record<string, unknown>;
  return (
    (fragment.role === 'user' || fragment.role === 'assistant') &&
    typeof fragment.message_index === 'number' &&
    typeof fragment.before === 'string' &&
    typeof fragment.matched === 'string' &&
    typeof fragment.after === 'string'
  );
}

function isGroup(value: unknown): value is DeepSearchGroup {
  if (typeof value !== 'object' || value === null) return false;
  const group = value as Record<string, unknown>;
  return (
    typeof group.session_id === 'string' &&
    typeof group.title === 'string' &&
    typeof group.updated_at === 'string' &&
    Array.isArray(group.fragments) &&
    group.fragments.every(isFragment)
  );
}

/**
 * The server's answer, kept only where it is well formed.
 *
 * A group with nothing in it is not a result (the server never sends one, and a
 * version that did would leave an empty heading in the modal). Junk from an
 * older or newer server is dropped rather than crashing the panel.
 */
export function parseDeepSearchResult(value: unknown): DeepSearchResult {
  const body = (typeof value === 'object' && value !== null ? value : {}) as Record<string, unknown>;
  const groups = Array.isArray(body.results) ? body.results.filter(isGroup) : [];
  return {
    query: typeof body.query === 'string' ? body.query : '',
    results: groups.filter((group) => group.fragments.length > 0),
    reason: typeof body.reason === 'string' ? body.reason : undefined,
  };
}

/** Ask the server for the words, inside the conversations. */
export async function searchConversations(
  baseUrl: string,
  query: string,
  limit?: number,
): Promise<DeepSearchResult> {
  const asked = query.trim();
  if (asked.length < MIN_DEEP_SEARCH_CHARS) {
    return { query: asked, results: [], reason: 'too_short' };
  }
  const res = await serverFetch(deepSearchUrl(baseUrl, asked, limit));
  if (!res.ok) throw new Error(`deep search failed: ${res.status}`);
  return parseDeepSearchResult(await res.json());
}
