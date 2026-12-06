/**
 * Attachments named in the reply, turned into links to the file itself.
 *
 * The model is told (in the note the server writes beside a message with
 * attachments) that a file of the turn is cited by its marker — `[Image 1]`,
 * `[File 2]` — or by its file name. It does exactly that, in plain text, and
 * until now the reader saw `[Image 1] → captura de Colab…` as five literal
 * characters and a sentence (06-12): the file was there, in the bubble
 * above, with no way to reach it from the sentence that talks about it.
 *
 * The link is made on the MARKDOWN, before it is rendered, and never by hand
 * with HTML: a marker replaced by an anchor gives the renderer a link it already
 * knows how to escape and validate, and the click is caught by the same
 * delegation that already routes a published artifact's link to its authenticated
 * download (`$lib/artifactLinks`). Building the `<a>` here would put untrusted
 * model text into an attribute by ourselves.
 *
 * The href carries the attachment's id and nothing else (`#att:<id>`), so it
 * never leaves the page and cannot become a URL that 404s.
 */

import type { Attachment } from './types';

/** What a marker's word may be. The server writes one by kind (`Image`, `Audio`,
 *  `Video`, and `File` for everything else); the others are accepted because a
 *  model that is unsure of the word still means the Nth file of the turn. */
const MARKER_WORDS = ['Image', 'Audio', 'Video', 'File', 'Document', 'Attachment'];

/** `#att:<id>`: the href every generated link carries. */
export const ATTACHMENT_HREF_PREFIX = '#att:';

/** A link the chat itself made, harvested once and restored after the rewrite. */
const PROTECTED =
  /```[\s\S]*?```|`[^`]*`|!?\[[^\]]*\]\([^)]*\)|https?:\/\/[^\s<>()]+/g;

/** Characters that would break a markdown link label or its target if a file
 *  name carried them. A name with one of these is still reachable by marker. */
const UNLINKABLE_NAME = /[[\]()<>`\u0000]/;

/** A literal string as a regex that matches it and nothing else. */
function escapeForRegex(value: string): string {
  return value.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
}

/** The attachments of the turn an assistant message is answering: the ones of
 *  the nearest user message above it, which is the numbering the note uses. */
export function turnAttachments(
  messages: ReadonlyArray<{ role: string; attachments?: Attachment[] }>,
  index: number,
): Attachment[] {
  for (let at = index; at >= 0; at -= 1) {
    const message = messages[at];
    if (message?.role === 'user' && message.attachments?.length) return message.attachments;
  }
  return [];
}

/** The attachment a generated href points at, or null for any other link. */
export function attachmentFromHref(
  href: string | null | undefined,
  attachments: readonly Attachment[] | undefined,
): Attachment | null {
  if (!href?.startsWith(ATTACHMENT_HREF_PREFIX) || !attachments?.length) return null;
  const id = href.slice(ATTACHMENT_HREF_PREFIX.length);
  return attachments.find((attachment) => attachment.id === id) ?? null;
}

/**
 * Rewrite `[Image 1]` and a file's own name into links to that file.
 *
 * Nothing inside code, an existing link or a bare URL is touched: what the model
 * already made clickable stays as it wrote it, and a code block that happens to
 * contain a file name is code.
 */
export function withAttachmentLinks(markdown: string, attachments: readonly Attachment[]): string {
  // A marker only needs the id; a name also has to survive being a link label.
  if (!markdown || !attachments.some((attachment) => attachment.id)) return markdown;
  const linkable = attachments.filter(
    (attachment) => attachment.id && attachment.name && !UNLINKABLE_NAME.test(attachment.name),
  );

  // Protect, rewrite, restore. The tokens are NUL-wrapped so no rule below can
  // match inside them (a NUL cannot appear in the markdown the model writes).
  const kept: string[] = [];
  let body = markdown.replace(PROTECTED, (match) => {
    kept.push(match);
    return `\u0000K${kept.length - 1}\u0000`;
  });

  // The names first, in ONE pass and longest first: one name may be part of
  // another, and a rewrite that ran twice would nest a link inside a label.
  const names = [...linkable].sort((a, b) => b.name.length - a.name.length);
  const byName = new RegExp(names.map((attachment) => escapeForRegex(attachment.name)).join('|'), 'g');
  body = body.replace(byName, (name) => {
    const attachment = names.find((entry) => entry.name === name);
    return attachment ? `[${name}](${ATTACHMENT_HREF_PREFIX}${attachment.id})` : name;
  });

  // Then the markers, numbered by the attachment's place in the turn.
  const marker = new RegExp(`\\[(${MARKER_WORDS.join('|')})\\s+(\\d{1,2})\\](?!\\()`, 'g');
  body = body.replace(marker, (whole, _word: string, number: string) => {
    const attachment = attachments[Number(number) - 1];
    if (!attachment?.id) return whole;
    return `[${whole}](${ATTACHMENT_HREF_PREFIX}${attachment.id})`;
  });

  return body.replace(/\u0000K(\d+)\u0000/g, (_match, at: string) => kept[Number(at)] ?? '');
}
