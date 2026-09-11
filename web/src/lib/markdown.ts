import katex from 'katex';
import { normalizeRunnableLang } from './codeRunner';
import {
  faviconFor,
  hostFor,
  linkifyCitations,
  splitReportSources,
  type ReportSource,
} from './reportCitations';

// Escapes the five HTML-significant characters. The quotes MUST be escaped:
// escHtml is used for attribute VALUES (href/src/alt) built from untrusted model
// output, so a bare `"` would break out of `href="…"` and inject an event handler
// (e.g. `[x](http://a" onmouseover="alert(1))`) — a DOM XSS in the app's origin.
export function escHtml(s: string) {
  return s
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&#39;');
}

// Markdown link targets come from untrusted model output. Allow only safe
// schemes; neutralise javascript:/data:/vbscript: etc. (which would execute on
// click inside the app's origin). Relative links, anchors, http(s), mailto and
// tel are permitted. Anything else collapses to '#'.
/** Inline-only markdown: bold, italic and code spans, nothing else.
 *
 *  For one-line strings that live inside an existing element — a plan step in
 *  a `<li>`, a card label — where the block renderer would inject `<p>` and
 *  code fences. The research plan card rendered `step.text` raw, so a model
 *  writing `**Transformers:** ...` (which is what a markdown checklist looks
 *  like, because the plan file IS markdown) showed the asterisks on screen.
 *
 *  Escapes FIRST, then adds tags: the text comes from a model via the plan
 *  file, so it is untrusted and must never reach the DOM as authored HTML.
 *  Code spans are lifted out before emphasis so `**` inside them stays
 *  literal. */
export function renderInlineMarkdown(raw: string): string {
  let html = escHtml(raw);
  const codes: string[] = [];
  html = html.replace(/`([^`]+)`/g, (_m, code: string) => {
    codes.push(code);
    return `\u0000CODE${codes.length - 1}\u0000`;
  });
  html = html.replace(/\*\*([^*]+)\*\*/g, '<strong>$1</strong>');
  // Single * or _ around a run with no other marker. Requires a non-word char
  // (or string edge) outside, so snake_case_names are not italicised.
  html = html.replace(/(^|[^\w*_])[*_]([^*_\n]+)[*_](?![\w*_])/g, '$1<em>$2</em>');
  html = html.replace(
    /\u0000CODE(\d+)\u0000/g,
    (_m, i: string) => `<code>${codes[Number(i)]}</code>`,
  );
  return html;
}

export function safeUrl(raw: string): string {
  const url = raw.trim();
  // Strip whitespace + ASCII control chars that could smuggle a scheme
  // (e.g. "java\tscript:" or "java\x00script:"), then test on the cleaned value.
  const stripped = Array.from(url)
    .filter((ch) => {
      const code = ch.charCodeAt(0);
      return code > 0x20 && code !== 0x7f;
    })
    .join('');
  if (/^(https?:|mailto:|tel:)/i.test(stripped)) return url;
  // Path/anchor/relative links have no scheme: no ':' before the first '/#?'.
  const firstColon = stripped.indexOf(':');
  const firstSep = stripped.search(/[/#?]/);
  const hasScheme = firstColon !== -1 && (firstSep === -1 || firstColon < firstSep);
  if (!hasScheme) return url; // relative / anchor / query — safe
  return '#'; // unknown/dangerous scheme (javascript:, data:, vbscript:, ...)
}

/** Entities the escaping pass produces. A trailing `;` must not be trimmed off
 *  one of these, or `&amp;` becomes `&amp` and the query string dies. */
const ENTITY_TAIL = /&(amp|lt|gt|quot|#39)$/;

/** Trailing characters that end a sentence rather than an address.
 *
 * `)` is conditional: a Wikipedia path closes its own bracket and keeps it,
 * while a URL merely wrapped in parentheses does not.
 */
function trimUrlTail(url: string): string {
  let out = url;
  for (;;) {
    const last = out[out.length - 1];
    if (last === undefined) break;
    if ('.,:!?'.includes(last)) {
      out = out.slice(0, -1);
      continue;
    }
    if (last === ';') {
      const without = out.slice(0, -1);
      if (ENTITY_TAIL.test(without)) break;
      out = without;
      continue;
    }
    if (last === ')') {
      const opens = (out.match(/\(/g) || []).length;
      const closes = (out.match(/\)/g) || []).length;
      if (closes > opens) {
        out = out.slice(0, -1);
        continue;
      }
    }
    break;
  }
  return out;
}

/** Link a bare `https://…` written without markdown around it.
 *
 * The models write addresses plainly — no brackets, no `[text](url)` — so
 * without this a set of part links arrives as prose you cannot click.
 *
 * The link text stays the address, deliberately. Fetching a page title would
 * mean the words a person reads and the place they land are two different
 * things, and no amount of styling makes that difference visible afterwards.
 *
 * Runs on already-escaped HTML, so `&` arrives as `&amp;` — which is the right
 * encoding for an attribute value and is left exactly as it is. Re-escaping it
 * would produce `&amp;amp;` and break every query string.
 */
export function linkifyBareUrls(html: string): string {
  // Two kinds of region are skipped whole.
  //
  // Anchors the rules above already produced: matching inside one would
  // linkify its own href and nest a tag inside its text.
  //
  // And any other tag, because a URL can sit in an attribute — `<img
  // src="https://...">` came out of the image rule earlier in the pipeline and
  // was being rewritten into `src="<a href=...>...</a>"`, which browsers treat
  // as a broken path. An attribute value is markup, not prose; only the text
  // between tags is prose, and only prose gets linkified.
  return html
    .split(/(<a\b[^>]*>[\s\S]*?<\/a>|<[^>]+>)/gi)
    .map((part, index) => {
      if (index % 2 === 1) return part;
      return part.replace(/https?:\/\/(?:&amp;|[^\s<>&"'`])+/g, (match) => {
        const url = trimUrlTail(match);
        if (!url) return match;
        // Already escaped, and the character class admits no bare quote, so the
        // match is safe in an attribute as-is.
        return `<a href="${url}" target="_blank" rel="noopener noreferrer">${url}</a>${match.slice(url.length)}`;
      });
    })
    .join('');
}

/** A slug allocator for one document.
 *
 *  Repeated headings cannot all answer to the same anchor, so the second
 *  "Fuentes" becomes `fuentes-2`. State is per-document, which is why this is
 *  a factory: two renders of the same text must produce the same ids, and a
 *  module-level counter would drift with every call.
 */
export function createSlugger(): (text: string) => string {
  const used = new Map<string, number>();
  return (text: string) => {
    const base = headingSlug(text);
    const seen = used.get(base) ?? 0;
    used.set(base, seen + 1);
    return seen === 0 ? base : `${base}-${seen + 1}`;
  };
}

/** Anchor id for a heading, derived from its visible text.
 *
 *  Accents fold rather than vanish, for the same reason download filenames
 *  fold them: `#evoluci-n` is a worse anchor than `#evolucion`. Any HTML the
 *  heading already contains is stripped — an id is plain text.
 */
export function headingSlug(text: string): string {
  const plain = text
    .replace(/<[^>]+>/g, '')
    .normalize('NFD')
    .replace(/[\u0300-\u036f]/g, '')
    .toLowerCase();
  let slug = '';
  for (const ch of plain) {
    if (/[a-z0-9]/.test(ch)) slug += ch;
    else if (!slug.endsWith('-')) slug += '-';
  }
  slug = slug.replace(/-+$/, '').slice(0, 60).replace(/-+$/, '');
  return slug || 'seccion';
}

/** Render a report's sources as a list that can be linked into and scanned.
 *
 *  Not left to the generic list renderer: each entry needs an id for its
 *  citation to target, the site's favicon, and its host shown separately from
 *  the title. The `[n]` stays visible — it is the handle the prose refers to.
 */
function renderSourceSection(
  heading: string,
  sources: ReportSource[],
  slugger: (text: string) => string
): string {
  const level = (heading.match(/^#{1,4}/) ?? ['##'])[0].length;
  const tag = `h${Math.min(level, 3)}`;
  const label = heading.replace(/^#{1,4}\s*/, '').trim();

  const items = sources
    .map((source) => {
      const favicon = faviconFor(source.url);
      const host = hostFor(source.url);
      // `this.remove()` rather than a hidden placeholder: a site with no
      // favicon.ico should leave no gap where an icon would have been.
      const icon = favicon
        ? `<img class="src-favicon" src="${escHtml(favicon)}" alt="" loading="lazy" onerror="this.remove()">`
        : '';
      return (
        `<li class="report-source" id="fuente-${source.n}">` +
        `<span class="src-n">${source.n}</span>` +
        icon +
        `<span class="src-text">${renderInlineMarkdown(source.text)}</span>` +
        `<a class="src-url" href="${escHtml(source.url)}" target="_blank" rel="noopener noreferrer">${escHtml(host || source.url)}</a>` +
        `</li>`
      );
    })
    .join('');

  return `<${tag} id="${slugger(label)}">${escHtml(label)}</${tag}><ul class="report-sources">${items}</ul>`;
}

/**
 * Render markdown, with research reports getting live citations.
 *
 * A document is treated as a report only when it actually ends in a parseable
 * sources list; anything else goes straight through the ordinary renderer, so
 * a chat message containing `[1]` is left exactly as it was.
 */
export function renderMarkdown(rawText: string): string {
  const report = splitReportSources(rawText);
  // ONE slugger for the whole document, shared across the split: the sources
  // heading is rendered separately, and a body section also called "Fuentes"
  // has to have already claimed the plain `fuentes` anchor by the time the
  // real list asks for one.
  const slugger = createSlugger();
  if (!report) return renderMarkdownCore(rawText, slugger);
  const body = linkifyCitations(renderMarkdownCore(report.body, slugger), report.sources, escHtml);
  return body + renderSourceSection(report.heading, report.sources, slugger);
}

function renderMarkdownCore(
  rawText: string,
  slugger: (text: string) => string = createSlugger()
): string {
  let html = rawText
    .replace(/^\s*\n+/, '')
    .replace(/\n+\s*$/, '')
    .replace(/\r\n/g, '\n')
    .replace(/\n{3,}/g, '\n\n');

  // 0.1 Temporarily store Code Blocks
  //
  // Code is parked FIRST — before math, before the backslash pass — because
  // what sits inside a fence is text, not markup, and every rule below is a way
  // to corrupt it. Math used to run first, which turned `echo $A$B` in a bash
  // block into KaTeX inside the <pre>, and let the escape pass swallow a
  // backslash out of `print("C:\\ruta")`.
  const codeBlocks: string[] = [];
  html = html.replace(/```(\w+)?\n([\s\S]*?)```/g, (_, lang, code) => {
    // Runnable languages also get a ChatGPT-style "Ejecutar" button; the click
    // is delegated from the chat container (see ChatPane.svelte) and the engine
    // lives in codeRunner.ts. data-lang carries the normalised engine name.
    const engine = normalizeRunnableLang(lang);
    const runBtn = engine
      ? `<button class="code-run" type="button" data-lang="${engine}" title="Ejecutar código" aria-label="Ejecutar código"><svg viewBox="0 0 24 24" width="13" height="13" fill="currentColor"><path d="M8 5v14l11-7z"></path></svg><span class="code-run-label">Ejecutar</span></button>`
      : '';
    codeBlocks.push(`<div class="pre-lang"><span>${lang || 'code'}</span>${runBtn}<button class="code-copy" type="button" title="Copiar código" aria-label="Copiar código"><svg viewBox="0 0 24 24" width="13" height="13" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="9" y="9" width="13" height="13" rx="2" ry="2"></rect><path d="M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1"></path></svg><span class="code-copy-label">Copiar</span></button></div><pre>${escHtml(code.trim())}</pre>`);
    return `%%%CB_${codeBlocks.length - 1}%%%`;
  });

  // 0.2 Temporarily store Inline Code (same reason as 0.1: it is text)
  const inlineCodes: string[] = [];
  html = html.replace(/`([^`\n]+)`/g, (_, code) => {
    inlineCodes.push(`<code>${escHtml(code)}</code>`);
    return `%%%IC_${inlineCodes.length - 1}%%%`;
  });

  // 0.3 Temporarily store Math Blocks
  const mathBlocks: string[] = [];

  // Display Math \[ ... \]
  html = html.replace(/\\\[([\s\S]*?)\\\]/g, (_, math) => {
    try {
      mathBlocks.push(katex.renderToString(math, { displayMode: true, throwOnError: false }));
      return `%%%MATH_${mathBlocks.length - 1}%%%`;
    } catch (e) { return _; }
  });

  // Display Math $$ ... $$
  html = html.replace(/\$\$([\s\S]*?)\$\$/g, (_, math) => {
    try {
      mathBlocks.push(katex.renderToString(math, { displayMode: true, throwOnError: false }));
      return `%%%MATH_${mathBlocks.length - 1}%%%`;
    } catch (e) { return _; }
  });

  // Inline Math \( ... \)
  html = html.replace(/\\\(([\s\S]*?)\\\)/g, (_, math) => {
    try {
      mathBlocks.push(katex.renderToString(math, { displayMode: false, throwOnError: false }));
      return `%%%MATH_${mathBlocks.length - 1}%%%`;
    } catch (e) { return _; }
  });

  // Inline Math $ ... $
  //
  // The delimiters need guards, because in chat prose two `$` on one line are
  // far more often two prices than one formula. Unguarded, this rule turned a
  // refund message — "...a cambio de los $35, ... La reclamación es por $42,35)"
  // — into a whole paragraph of KaTeX math italic, the console filling up with
  // unicodeTextInMathMode for every accented letter it tried to typeset.
  //
  // The guards are Pandoc's, the set most Markdown+math renderers settle on:
  //   - the opening `$` is followed by a non-space  (`$ x` opens nothing),
  //   - the closing `$` is preceded by a non-space  (`es por $42` cannot close),
  //   - the closing `$` is not followed by a digit  (kills `$5-$10`, `total:$50`).
  // The first alone fixes the message above; the third is what catches the other
  // shapes a price comes in, which the first lets straight through.
  //
  // The {1,200} is less a fourth rule than a blast radius. Inline math is short
  // — the longest formula worth writing inline runs to about a hundred
  // characters, and anything longer wants $$…$$ anyway — while prose that slips
  // past the guards runs the length of a paragraph. It bounds a miss to a few
  // words instead of a whole message.
  html = html.replace(/(?<!\$)\$(?!\s)([^$\n]{1,200}?)(?<!\s)\$(?![\d$])/g, (_, math) => {
    try {
      mathBlocks.push(katex.renderToString(math, { displayMode: false, throwOnError: false }));
      return `%%%MATH_${mathBlocks.length - 1}%%%`;
    } catch (e) { return _; }
  });

  // 0.5 Backslash escapes: replace `\<special>` with a placeholder so the
  // escaped char is never interpreted as markdown syntax; restored literally at
  // the very end (step 6.5). Runs AFTER math extraction (step 0.3) so math's own
  // backslashes (\[, \() are already pulled out and untouched. `\\` -> literal
  // backslash. Set matches CommonMark's punctuation escapes.
  const escapedChars: string[] = [];
  html = html.replace(/\\([\\`*_{}\[\]()#+\-.!~=>])/g, (_m, ch) => {
    escapedChars.push(ch);
    return `%%%ESC_${escapedChars.length - 1}%%%`;
  });

  // 3. Escape HTML to prevent injection
  html = escHtml(html);

  // 4. Parse Markdown headers, bold, italics, lists, hr, and links
  html = html
    .replace(/^###### (.*$)/gim, '<h6>$1</h6>')
    .replace(/^##### (.*$)/gim, '<h5>$1</h5>')
    .replace(/^#### (.*$)/gim, '<h4>$1</h4>')
    // Headings carry an id. Two things need one: a citation's superscript has
    // to point at its source entry, and the canvas builds its table of
    // contents from these anchors.
    //
    // ONE pass over all three levels, not three passes by level. Three passes
    // number duplicate slugs in level order, and the index — which reads the
    // document top to bottom — would then disagree about which "Fuentes" is
    // `fuentes-2`, sending that entry to an anchor nothing carries.
    .replace(
      /^(#{1,3}) (.*$)/gim,
      (_m, hashes: string, t: string) =>
        `<h${hashes.length} id="${slugger(t)}">${t}</h${hashes.length}>`
    )
    .replace(/^\s*(?:-{3,}|_{3,}|\*{3,})\s*$/gim, '<hr class="md-hr">')
    .replace(/\*\*(.*?)\*\*/g, '<strong>$1</strong>')
    .replace(/\*(.*?)\*/g, '<em>$1</em>')
    .replace(/~~(.*?)~~/g, '<del>$1</del>')
    // Highlight ==text== -> <mark>. Non-greedy, single line, non-empty.
    .replace(/==(.+?)==/g, '<mark>$1</mark>')
    // Images: MUST run before the link rule below, since ![alt](url) contains a
    // [..](..) the link regex would otherwise grab. url through safeUrl, alt
    // through escHtml (alt is untrusted model text).
    .replace(
      /!\[(.*?)\]\((.*?)\)/g,
      (_m, alt, url) =>
        `<img src="${escHtml(safeUrl(url))}" alt="${escHtml(alt)}" loading="lazy" style="max-width:100%">`
    )
    // Links: the URL is untrusted model output — run it through safeUrl so a
    // javascript:/data: target can't execute when the user clicks. The escHtml
    // pass above already neutralised quotes/brackets in the captured text.
    .replace(
      /\[(.*?)\]\((.*?)\)/g,
      (_m, text, url) =>
        `<a href="${escHtml(safeUrl(url))}" target="_blank" rel="noopener noreferrer">${text}</a>`
    )
    // Auto-links: <https://...> / <http://...>. escHtml (step 3) already turned
    // the angle brackets into &lt;/&gt;, so match the escaped form (mirrors the
    // blockquote rule). Only http(s) URLs — never raw tags like <div>.
    .replace(
      /&lt;(https?:\/\/[^\s&]+)&gt;/g,
      (_m, url) =>
        `<a href="${escHtml(safeUrl(url))}" target="_blank" rel="noopener noreferrer">${url}</a>`
    )
    // Auto-links: <user@example.com> -> mailto:. Email-shaped content only.
    .replace(
      /&lt;([^\s@&]+@[^\s@&]+\.[^\s@&]+)&gt;/g,
      (_m, addr) =>
        `<a href="${escHtml(safeUrl('mailto:' + addr))}" target="_blank" rel="noopener noreferrer">${addr}</a>`
    );

  // 4.4 Bare URLs, after every rule that makes its own anchors so none is
  // linked twice. Code is already parked in placeholders (steps 0.1-0.2), so a URL
  // inside backticks is never touched.
  html = linkifyBareUrls(html);

  // 4.5 Tables (Find contiguous lines starting and ending with |)
  const tableRegex = /(?:^\|.*?\|(?:\n|$))+/gm;
  html = html.replace(tableRegex, (match) => {
    const rows = match.trim().split('\n');
    let table = '<div class="table-wrap"><table>';
    rows.forEach((row, idx) => {
      // ignore separator rows: |---|---|
      if (row.replace(/[\s|:\-]/g, '').length === 0) return;
      const isHeader = idx === 0;
      const cells = row.split('|').slice(1, -1);
      table += '<tr>';
      cells.forEach(cell => table += `<${isHeader ? 'th' : 'td'}>${cell.trim()}</${isHeader ? 'th' : 'td'}>`);
      table += '</tr>';
    });
    table += '</table></div>';
    return table;
  });

  // 4.6 Blocks and generic layout
  html = html
    // task list checkboxes — MUST come before the generic bullet rule so a
    // `- [ ]`/`- [x]` line wins over the plain `- ` bullet.
    .replace(
      /^\s*[-*+] \[( |x|X)\] (.*)$/gim,
      (_m, mark, label) =>
        `<ul><li><input type="checkbox" disabled${mark === ' ' ? '' : ' checked'}> ${label}</li></ul>`
    )
    // lists
    .replace(/^\s*[-*+] (.*$)/gim, '<ul><li>$1</li></ul>')
    .replace(/<\/ul>\n<ul>/g, '\n') // fuse consecutive lists
    // blockquotes — the '>' marker was already turned into '&gt;' by the
    // escHtml pass above (step 3), so match the escaped form here.
    .replace(/^\s*&gt; (.*$)/gim, '<blockquote>$1</blockquote>')
    .replace(/<\/blockquote>\n<blockquote>/g, '\n')
    // new lines
    .replace(/\n\n/g, '<br><br>')
    .replace(/([^>])\n([^<])/g, '$1<br>$2');

  html = html
    .replace(/(?:<br>\s*){3,}/g, '<br><br>')
    .replace(/(<br>\s*)+(?=<h[1-3]>)/g, '')
    .replace(/(<\/h[1-3]>)(<br>\s*)+/g, '$1')
    .replace(/(<br>\s*)+(?=<blockquote>)/g, '')
    .replace(/(<\/blockquote>)(<br>\s*)+/g, '$1')
    .replace(/(<br>\s*)+(?=<ul>)/g, '')
    .replace(/(<\/ul>)(<br>\s*)+/g, '$1')
    .replace(/(<br>\s*)+(?=<div class="table-wrap">)/g, '')
    .replace(/(<\/table><\/div>)(<br>\s*)+/g, '$1')
    .replace(/(<br>\s*)+(?=<div class="pre-lang">)/g, '')
    .replace(/(<\/pre>)(<br>\s*)+/g, '$1')
    .replace(/(<br>\s*)+(?=<hr class="md-hr">)/g, '')
    .replace(/(<hr class="md-hr">)(<br>\s*)+/g, '$1');

  // 5. Restore Inline Code and Code Blocks
  html = html.replace(/%%%IC_(\d+)%%%/g, (_, idx) => inlineCodes[Number(idx)]);
  html = html.replace(/%%%CB_(\d+)%%%/g, (_, idx) => codeBlocks[Number(idx)]);

  // 6. Restore Math
  html = html.replace(/%%%MATH_(\d+)%%%/g, (_, idx) => mathBlocks[Number(idx)]);

  // 6.5 Restore backslash-escaped literals (as escaped HTML text so a `\<`
  // can't become a real tag). Done last so parsing never saw the raw char.
  html = html.replace(/%%%ESC_(\d+)%%%/g, (_, idx) => escHtml(escapedChars[Number(idx)]));

  return html;
}
