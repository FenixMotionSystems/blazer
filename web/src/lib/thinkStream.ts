// ── <think> tag stream splitter ────────────────────────────────────────
// Pure, testable helper that splits a raw streaming chunk into visible answer
// text and hidden reasoning ("thinking") text, honouring a REAL leading
// <think>…</think> reasoning block while treating any <think> that appears once
// the visible answer has started (or after a thinking block already closed) as
// literal content. Kept in a plain .ts module (not the .svelte.ts store) so it
// can be unit-tested without the Svelte runtime.

/** Result of splitting one raw streaming chunk into visible/thinking parts. */
export interface ThinkSplit {
  /** Text destined for the visible answer (append to msg.content). */
  visible: string;
  /** Text destined for the hidden thinking panel (append to msg.thinkingContent). */
  thinking: string;
  /** Whether we ended this chunk still inside a <think> block. */
  inThinking: boolean;
  /** Held-back partial <think>/</think> tag that spans into the next chunk. */
  tagBuffer: string;
  /** True once any visible answer content has been produced in this message. */
  answerStarted: boolean;
  /** True once a thinking block has closed in this message. */
  thinkingResolved: boolean;
}

/** Mutable per-message state threaded across streaming chunks. */
export interface ThinkState {
  inThinking: boolean;
  tagBuffer: string;
  /** True once the message has emitted visible answer content. */
  answerStarted: boolean;
  /** True once a thinking block has closed in this message. */
  thinkingResolved: boolean;
}

/** Returns how many chars at the END of `s` form a prefix of `tag`. */
export function partialTagSuffix(s: string, tag: string): number {
  for (let len = Math.min(tag.length - 1, s.length); len > 0; len--) {
    if (s.endsWith(tag.slice(0, len))) return len;
  }
  return 0;
}

/**
 * Pure think-tag splitter. Splits one raw chunk into `visible` and `thinking`
 * text. A real reasoning block only exists before any visible answer content and
 * before a thinking block has already resolved; afterwards every `<think>` is
 * literal content (emitted verbatim, no holdback, no entering thinking).
 *
 * The `tagBuffer` field carries a partial tag across chunk boundaries; feed it
 * back as `state.tagBuffer` on the next call (this helper prepends it to `raw`).
 */
export function splitThinkingChunk(raw: string, state: ThinkState): ThinkSplit {
  let inThinking = state.inThinking;
  let answerStarted = state.answerStarted;
  let thinkingResolved = state.thinkingResolved;
  let tagBuffer = '';

  let visible = '';
  let thinking = '';

  let rest = state.tagBuffer + raw;

  const emitVisible = (chunk: string) => {
    if (chunk.length > 0) {
      visible += chunk;
      if (chunk.trim().length > 0) answerStarted = true;
    }
  };

  while (rest.length > 0) {
    if (!inThinking) {
      // A real reasoning block only exists before any visible answer content and
      // before a thinking block already closed. Once the answer has started (or
      // thinking already closed), every '<think>' is literal content.
      const honorThink = !answerStarted && !thinkingResolved;

      if (!honorThink) {
        // Everything left is literal — no delimiter scanning, no holdback.
        emitVisible(rest);
        break;
      }

      const idx = rest.indexOf('<think>');
      if (idx === -1) {
        // Only hold back a partial '<think>' prefix if the answer hasn't started
        // yet AND the leading part of this chunk is whitespace-only — otherwise
        // we'd honor a '<think>' there, which by now would be literal anyway.
        const partial = partialTagSuffix(rest, '<think>');
        const holdEligible =
          partial > 0 &&
          !answerStarted &&
          rest.slice(0, rest.length - partial).trim().length === 0;
        const emit = holdEligible ? rest.slice(0, rest.length - partial) : rest;
        if (holdEligible) tagBuffer = rest.slice(rest.length - partial);
        emitVisible(emit);
        break;
      }
      // If there is any non-whitespace content before the tag, the visible answer
      // has started at that point — so this '<think>' is literal, not a delimiter.
      // Emit everything (tag included) as visible and stop honoring tags.
      if (rest.slice(0, idx).trim().length > 0) {
        emitVisible(rest);
        break;
      }
      // Leading whitespace before a real reasoning block: keep it visible.
      if (idx > 0) emitVisible(rest.slice(0, idx));
      inThinking = true;
      rest = rest.slice(idx + 7); // skip '<think>'
    } else {
      const idx = rest.indexOf('</think>');
      if (idx === -1) {
        const partial = partialTagSuffix(rest, '</think>');
        const emit = partial > 0 ? rest.slice(0, rest.length - partial) : rest;
        if (partial > 0) tagBuffer = rest.slice(rest.length - partial);
        thinking += emit;
        break;
      }
      thinking += rest.slice(0, idx);
      inThinking = false;
      thinkingResolved = true;
      rest = rest.slice(idx + 8); // skip '</think>'
    }
  }

  return { visible, thinking, inThinking, tagBuffer, answerStarted, thinkingResolved };
}
