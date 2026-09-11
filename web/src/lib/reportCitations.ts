/** Turning a research report's `[n]` markers into live citations.
 *
 *  A finished report ends with a sources section and carries `[n]` markers
 *  through its prose. Rendered plainly, those markers are dead text: the
 *  reader sees `[14]`, scrolls to the bottom, counts, and comes back. This
 *  module is the parsing half — finding the sources and rewriting the markers.
 *  The rendering half lives in markdown.ts, which owns the inline renderer.
 *
 *  Deliberately tolerant about the section's shape. The prompt asks for
 *  `## Sources` with `- [n] Title — URL`, but the model writes in the user's
 *  language and picks its own heading level, and reports written before the
 *  prompt was fixed have no list markers at all.
 */

export interface ReportSource {
  n: number;
  /** The entry minus its URL — title, authors, publisher, whatever it said. */
  text: string;
  url: string;
}

export interface SplitReport {
  /** Everything above the sources heading. */
  body: string;
  /** The heading line exactly as written, so its level and wording survive. */
  heading: string;
  sources: ReportSource[];
}

/** Headings that mean "the list of sources", in either language. */
const SOURCES_HEADING = /^(#{1,4})\s*(fuentes|sources|referencias|references|bibliografía|bibliography)\s*$/i;

/** `[12] Some title — https://example.com/x` with the marker required and the
 *  list dash optional. */
const SOURCE_ENTRY = /^\s*(?:[-*+]\s*)?\[(\d{1,3})\]\s*(.+)$/;

/** Trailing URL on an entry. Markdown link form wins when present, because an
 *  entry written as `[1] [Title](url)` has the URL inside parentheses. */
function extractUrl(entry: string): { text: string; url: string } | null {
  const mdLink = entry.match(/\[([^\]]+)\]\((https?:\/\/[^\s)]+)\)/);
  if (mdLink) {
    return { text: entry.replace(mdLink[0], mdLink[1]).trim(), url: mdLink[2] };
  }
  const bare = entry.match(/(https?:\/\/[^\s<>"']+)\s*$/);
  if (!bare) return null;
  const text = entry
    .slice(0, bare.index)
    .replace(/[\s—–-]+$/, '')
    .trim();
  return { text, url: bare[1] };
}

/**
 * Split a report into prose and sources.
 *
 * Returns null when the document is not a report — no sources heading, or one
 * with nothing parseable under it. Everything downstream is gated on that, so
 * an ordinary chat message goes through the normal renderer untouched.
 */
export function splitReportSources(markdown: string): SplitReport | null {
  const lines = markdown.split('\n');

  // The LAST such heading, not the first: a report may well discuss its
  // sources in the body ("## Fuentes consultadas por el revisor") before
  // listing them at the end.
  let headingAt = -1;
  for (let i = lines.length - 1; i >= 0; i--) {
    if (SOURCES_HEADING.test(lines[i].trim())) {
      headingAt = i;
      break;
    }
  }
  if (headingAt === -1) return null;

  const sources: ReportSource[] = [];
  const seen = new Set<number>();
  for (const line of lines.slice(headingAt + 1)) {
    const entry = line.match(SOURCE_ENTRY);
    if (!entry) continue;
    const parts = extractUrl(entry[2]);
    if (!parts) continue;
    const n = Number(entry[1]);
    if (seen.has(n)) continue;
    seen.add(n);
    sources.push({ n, text: parts.text, url: parts.url });
  }
  if (sources.length === 0) return null;

  return {
    body: lines.slice(0, headingAt).join('\n'),
    heading: lines[headingAt].trim(),
    sources,
  };
}

/** The site's own favicon, not a third-party favicon service.
 *
 *  A service like Google's would tell that service every domain a reader's
 *  report cites. Asking the cited site directly tells only that site, which
 *  the reader is one click from visiting anyway. Returns null for anything
 *  that is not http(s), so a `file://` or `data:` URL cannot become an image
 *  request. */
export function faviconFor(url: string): string | null {
  try {
    const parsed = new URL(url);
    if (parsed.protocol !== 'http:' && parsed.protocol !== 'https:') return null;
    return `${parsed.protocol}//${parsed.host}/favicon.ico`;
  } catch {
    return null;
  }
}

/** Bare host for the chip beside a source ("arxiv.org"). */
export function hostFor(url: string): string {
  try {
    return new URL(url).host.replace(/^www\./, '');
  } catch {
    return '';
  }
}

/** Regions of rendered HTML where a `[n]` is not a citation. */
const PROTECTED = /(<pre\b[\s\S]*?<\/pre>|<code\b[\s\S]*?<\/code>|<a\b[^>]*>[\s\S]*?<\/a>|<[^>]+>)/gi;

/**
 * Rewrite `[n]` markers in already-rendered prose as superscript links.
 *
 * Only numbers with a matching source are touched — `[0]` in a code sample or
 * an array index written in prose has no source, so it stays as it was. Code,
 * existing anchors and tag attributes are skipped whole, the same way bare-URL
 * linkification skips them.
 */
export function linkifyCitations(
  html: string,
  sources: ReportSource[],
  escapeAttr: (value: string) => string,
): string {
  if (sources.length === 0) return html;
  const byNumber = new Map(sources.map((s) => [s.n, s]));

  return html
    .split(PROTECTED)
    .map((part, index) => {
      if (index % 2 === 1) return part;
      return part.replace(/\[(\d{1,3})\]/g, (match, digits: string) => {
        const source = byNumber.get(Number(digits));
        if (!source) return match;
        const host = hostFor(source.url);
        const hint = host ? `${source.text} — ${host}` : source.text;
        return (
          `<sup class="cite"><a href="${escapeAttr(source.url)}" target="_blank"` +
          ` rel="noopener noreferrer" title="${escapeAttr(hint)}">${source.n}</a></sup>`
        );
      });
    })
    .join('');
}
