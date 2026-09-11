/** The section index a long report needs to be navigable.
 *
 *  Built from the markdown source rather than read back out of the rendered
 *  frame: the preview is sandboxed without `allow-same-origin`, so its DOM is
 *  unreachable from here. The ids match `headingSlug`, which is what the
 *  renderer stamps on each heading, so an entry can address its section.
 */

import { createSlugger } from './markdown';

export interface TocEntry {
  level: 1 | 2 | 3;
  text: string;
  id: string;
}

/**
 * Headings of a markdown document, in order.
 *
 * Fenced code is skipped — `#!/bin/sh` in a shell block is a comment, not a
 * section, and a report that showed it in its index would be wrong about its
 * own shape. Levels below h3 are ignored: an index is a map, and a map that
 * lists every street name stops being one.
 */
export function tableOfContents(markdown: string): TocEntry[] {
  const entries: TocEntry[] = [];
  // The SAME allocator the renderer uses, fed the same headings in the same
  // order, so every entry addresses an anchor that actually exists.
  const slugger = createSlugger();
  let inFence = false;

  for (const line of markdown.split('\n')) {
    if (/^\s*(```|~~~)/.test(line)) {
      inFence = !inFence;
      continue;
    }
    if (inFence) continue;

    const heading = line.match(/^(#{1,3})\s+(.*\S)\s*$/);
    if (!heading) continue;

    const text = heading[2].trim();
    entries.push({
      level: heading[1].length as 1 | 2 | 3,
      text,
      id: slugger(text),
    });
  }

  return entries;
}
