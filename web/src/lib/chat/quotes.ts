/** A selection the person asked to quote, waiting in the composer. */
export interface QuoteBlock {
  id: string;
  text: string;
}

/** A quote block with its own id, so several can wait at once and each can be
 *  removed on its own. */
export function makeQuote(text: string): QuoteBlock {
  return { id: crypto.randomUUID(), text };
}

/**
 * The text of a DOM selection as a quote keeps it.
 *
 * `Selection.toString()` already gives plain text — never HTML — so a selection
 * across messages, code blocks or tables arrives readable. What it does not do
 * is tidy up: a selection that crosses messages carries the blank lines between
 * them, and a drag can start or end mid-line. Those edges are trimmed here; the
 * interior lines keep their text exactly.
 */
export function normalizeQuoteText(raw: string): string {
  const unified = raw.replace(/\r\n?/g, '\n');
  const collapsed = unified.replace(/\n{3,}/g, '\n\n');
  const lines = collapsed.split('\n');
  let start = 0;
  let end = lines.length;
  while (start < end && !lines[start].trim()) start += 1;
  while (end > start && !lines[end - 1].trim()) end -= 1;
  return lines
    .slice(start, end)
    .map((line, at) => (at === 0 ? line.replace(/^\s+/, '') : line))
    .join('\n')
    .replace(/\s+$/, '');
}

/** One quote as markdown quote lines: every line marked, so the model reads all
 *  of it as the quote and the transcript renders it as a blockquote. */
export function formatQuote(text: string): string {
  return text
    .split('\n')
    .map((line) => (line ? `> ${line}` : '>'))
    .join('\n');
}

/** Several quotes as one markdown prefix: separate blocks, a blank line between. */
export function quotesMarkdown(quotes: QuoteBlock[]): string {
  return quotes.map((quote) => formatQuote(quote.text)).join('\n\n');
}

/**
 * The message that leaves the composer: the quotes first, as `> …` lines, then
 * the words. The quote rides inside the content on purpose — the queue, an
 * edit, a reload and a retry all carry the content whole, so the quote survives
 * every one of them the way the rest of the message does.
 */
export function withQuotes(quotes: QuoteBlock[], text: string): string {
  const markdown = quotesMarkdown(quotes);
  const body = text.trim();
  if (!markdown) return body;
  if (!body) return markdown;
  return `${markdown}\n\n${body}`;
}
