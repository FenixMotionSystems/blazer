/**
 * Sources panel — turn a turn's web tool calls into a checkable list.
 *
 * When the agent searches the web, the reader has no way to tell which claims
 * came from which page unless the sources are shown. This collects them from
 * the tool results the server already sends, so nothing new has to cross the
 * wire.
 *
 * The parsing is deliberately POSITIONAL, not pattern-scanning, and that is the
 * whole security argument of this file. `web_search` appends up to two
 * "highlights" per result — raw text lifted from the fetched page — and
 * `web_fetch` appends the entire page body. Both are attacker-controlled the
 * moment the agent reads a hostile page. A parser that scanned every line for
 * `URL:` would let that page inject sources the search never returned, and they
 * would render as trustworthy links with the app's own styling. So:
 *
 *   - web_search: a result is a numbered title line; its URL is the line
 *     IMMEDIATELY after it, and its date the line immediately after that.
 *     Everything else in the block is a highlight and is ignored.
 *   - web_fetch: only the header block, i.e. the lines before the first blank
 *     line. Everything past that is page body.
 *
 * The URL is then re-validated as http/https, because these strings end up in
 * `href` and `javascript:` is a URL too.
 *
 * Shapes come from crates/blazer-core/src/tools/web.rs. The fixtures in
 * citations.test.ts mirror it exactly: if the Rust rendering changes, those
 * tests are what should go red first.
 */

import type { ToolCall } from './types';

export interface Citation {
  url: string;
  title: string;
  domain: string;
  published?: string;
}

/** A crawl of forty pages must not produce a forty-entry wall in the bubble. */
export const MAX_CITATIONS = 24;

/** Tools whose output is a source. MCP servers may namespace them. */
const WEB_TOOLS = new Set(['web_search', 'web_fetch', 'youtube_search', 'youtube_inspect']);

function isWebTool(name: string): boolean {
  const bare = name.split(/__|\./).pop() ?? name;
  return WEB_TOOLS.has(bare.trim().toLowerCase());
}

/**
 * Accept only what is safe to put in an href. `new URL` happily parses
 * `javascript:alert(1)` — the protocol check is the part that matters.
 */
function safeUrl(raw: string): URL | null {
  const trimmed = raw.trim();
  if (!trimmed) return null;
  try {
    const parsed = new URL(trimmed);
    if (parsed.protocol !== 'http:' && parsed.protocol !== 'https:') return null;
    return parsed;
  } catch {
    return null;
  }
}

const NUMBERED_TITLE = /^\s*\d+\.\s+(.+?)\s*$/;
const URL_LINE = /^\s*-?\s*URL:\s*(.+?)\s*$/;
const TITLE_LINE = /^\s*-\s*Title:\s*(.+?)\s*$/;
const PUBLISHED_LINE = /^\s*-?\s*Published:\s*(.+?)\s*$/;

function parseSearch(output: string): Citation[] {
  const lines = output.split('\n');
  const found: Citation[] = [];

  for (let i = 0; i < lines.length; i++) {
    const title = lines[i].match(NUMBERED_TITLE);
    if (!title) continue;

    // The URL is the very next line or the result is malformed. Scanning ahead
    // would be exactly the hole this parser exists to close.
    const urlMatch = lines[i + 1]?.match(URL_LINE);
    if (!urlMatch) continue;
    const url = safeUrl(urlMatch[1]);
    if (!url) continue;

    const published = lines[i + 2]?.match(PUBLISHED_LINE)?.[1];
    found.push(citation(url, title[1], published));
    i += published ? 2 : 1;
  }
  return found;
}

function parseFetch(output: string): Citation[] {
  // Header only: everything from the first blank line on is page body.
  const header: string[] = [];
  for (const line of output.split('\n')) {
    if (!line.trim()) break;
    header.push(line);
  }

  let url: URL | null = null;
  let title: string | undefined;
  for (const line of header) {
    const urlMatch = line.match(URL_LINE);
    if (urlMatch && !url) {
      url = safeUrl(urlMatch[1]);
      continue;
    }
    const titleMatch = line.match(TITLE_LINE);
    if (titleMatch && title === undefined) title = titleMatch[1];
  }
  return url ? [citation(url, title)] : [];
}

const YT_SEARCH_TITLE_LINE =
  /^\s*\d+\.\s+\*\*\[(.+?)\]\((https:\/\/www\.youtube\.com\/watch\?v=[A-Za-z0-9_-]{11})\)\*\*/;
const YT_SEARCH_META_LINE = /^\s*-\s*Channel:.*?·\s*(\d{4}-\d{2}-\d{2})\s*$/;
const YT_INSPECT_H1 = /^#\s+(.+?)\s*$/;
const YT_INSPECT_URL = /^-\s+\*\*URL\*\*:\s*(https:\/\/www\.youtube\.com\/watch\?v=[A-Za-z0-9_-]{11})\s*$/;
const YT_INSPECT_PUBLISHED = /^-\s+\*\*Published\*\*:\s*(\d{4}-\d{2}-\d{2})\b/;

function parseYoutubeSearch(output: string): Citation[] {
  const lines = output.split('\n');
  const found: Citation[] = [];
  for (let i = 0; i < lines.length; i++) {
    const match = lines[i].match(YT_SEARCH_TITLE_LINE);
    if (!match) continue;
    const url = safeUrl(match[2]);
    if (!url) continue;
    const published = lines[i + 1]?.match(YT_SEARCH_META_LINE)?.[1];
    found.push(citation(url, match[1], published));
  }
  return found;
}

function parseYoutubeInspect(output: string): Citation[] {
  const lines = output.split('\n');
  let title: string | undefined;
  let url: URL | null = null;
  let published: string | undefined;

  for (const line of lines) {
    // Stop at the first section heading (## Chapters / ## Links / ## Description / ## Transcript)
    if (line.startsWith('## ')) break;
    if (!title) {
      const h1 = line.match(YT_INSPECT_H1);
      if (h1) {
        title = h1[1];
        continue;
      }
    }
    if (!url) {
      const u = line.match(YT_INSPECT_URL);
      if (u) {
        url = safeUrl(u[1]);
        continue;
      }
    }
    if (!published) {
      const p = line.match(YT_INSPECT_PUBLISHED);
      if (p) published = p[1];
    }
  }
  return url ? [citation(url, title, published)] : [];
}

function citation(url: URL, title: string | undefined, published?: string): Citation {
  const domain = url.hostname.replace(/^www\./, '');
  const clean = title?.trim();
  const result: Citation = {
    url: url.toString(),
    // A source with no title still has to be clickable and recognisable.
    title: clean && clean !== url.toString() ? clean : domain,
    domain,
  };
  if (published?.trim()) result.published = published.trim();
  return result;
}

/**
 * Collect the sources behind one assistant turn, in the order they were found.
 *
 * Only finished calls count: a search still running has no results, and a
 * failed one has no sources to stand behind.
 */
export function extractCitations(toolCalls: ToolCall[] | undefined): Citation[] {
  if (!toolCalls?.length) return [];

  const byUrl = new Map<string, Citation>();
  for (const call of toolCalls) {
    if (call.status !== 'done' || !call.output || !isWebTool(call.name)) continue;
    const bare = (call.name.split(/__|\./).pop() ?? '').toLowerCase();
    const parsed =
      bare === 'web_search'
        ? parseSearch(call.output)
        : bare === 'youtube_search'
          ? parseYoutubeSearch(call.output)
          : bare === 'youtube_inspect'
            ? parseYoutubeInspect(call.output)
            : parseFetch(call.output);

    for (const cite of parsed) {
      const seen = byUrl.get(cite.url);
      if (!seen) {
        byUrl.set(cite.url, cite);
        continue;
      }
      // Same page found twice: keep the entry that actually names it, and any
      // date we only learned on the second sighting.
      if (seen.title === seen.domain && cite.title !== cite.domain) seen.title = cite.title;
      if (!seen.published && cite.published) seen.published = cite.published;
    }
  }

  return [...byUrl.values()].slice(0, MAX_CITATIONS);
}
