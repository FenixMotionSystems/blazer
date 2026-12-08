// What a person should see of an assistant turn, from the text the session
// stores. The model's call is kept in that text on purpose — it re-reads its
// own `<tool_call>` block on the next turn — and the call itself also renders
// as a tool card, so painting the block as well showed the same thing twice
// (66 KB of JSON in one measured conversation).
//
// This mirrors `blazer_core::visible_answer_text`, the function the TUI hides
// the same blocks with (`crates/blazer-core/src/agent/thinking_parser.rs`):
// a tag inside an unclosed ``` fence is documentation and stays, an
// unterminated block is dropped whole (that is also what makes the rule usable
// while the block is still streaming in), and the answer ends where the prose
// ends. Keep the two in step: `visibleText.test.ts` and the Rust tests name
// the same cases.

const OPEN_TOOL_CALL = '<tool_call>';
const CLOSE_TOOL_CALL = '</tool_call>';
const OPEN_TOOL_RESULT = '<tool_result>';
const CLOSE_TOOL_RESULT = '</tool_result>';
const FENCE = '```';

/**
 * The visible part of a stored (or half-streamed) assistant message.
 *
 * Pure and stateless, so the bubble can call it on every chunk: a prefix of a
 * tag at the very end is held back and never flashes on screen.
 */
export function visibleAnswerText(raw: string): string {
  let out = '';
  let index = 0;
  let inFence = false;

  while (index < raw.length) {
    const hit = nextMarker(raw, index, inFence);
    if (!hit) {
      out += raw.slice(index);
      index = raw.length;
      break;
    }
    out += raw.slice(index, hit.position);
    index = hit.position;

    if (hit.marker === FENCE) {
      out += FENCE;
      index += FENCE.length;
      inFence = !inFence;
      continue;
    }
    if (hit.marker === OPEN_TOOL_CALL) {
      const close = toolCallClose(raw, index + OPEN_TOOL_CALL.length);
      // No close yet: the rest is the call. Streaming is the normal case.
      if (close < 0) {
        index = raw.length;
        break;
      }
      index = close + CLOSE_TOOL_CALL.length;
      continue;
    }
    const close = raw.indexOf(CLOSE_TOOL_RESULT, index + OPEN_TOOL_RESULT.length);
    if (close < 0) {
      index = raw.length;
      break;
    }
    index = close + CLOSE_TOOL_RESULT.length;
  }

  if (!inFence) out = out.slice(0, out.length - partialTagSuffix(out));
  // The model writes `\n\n<tool_call>` before each call; with the calls hidden
  // those newlines are blank lines under the answer. The stored text is not
  // touched — this is what is painted.
  return dropEchoedCallArguments(out.trimEnd());
}

/**
 * A call's arguments are not prose. Some endpoints stream them in the reply's
 * own `content` as well as in `tool_calls`, and the call already renders as a
 * card: a turn that ended in a line with `{}` alone (Ember on OpenRouter,
 * 08-12) was reading its own call out loud.
 *
 * Only the EMPTY object goes, and only as a line of its own under prose: an
 * object with fields is text the model chose to write, and a reply that is
 * nothing but `{}` is the reply. Mirrors `drop_echoed_call_arguments` in
 * `blazer_core::agent::thinking_parser`.
 */
function dropEchoedCallArguments(visible: string): string {
  if (!visible.endsWith('{}')) return visible;
  const body = visible.slice(0, -2);
  const before = body.replace(/[ \t]+$/, '');
  // Nothing above it: the object IS the answer.
  if (!before) return visible;
  // A line of its own, not the tail of a sentence or of a longer JSON value.
  if (!before.endsWith('\n')) return visible;
  return before.trimEnd();
}

type Marker = typeof FENCE | typeof OPEN_TOOL_CALL | typeof OPEN_TOOL_RESULT;

/** Earliest marker that matters here: a fence always, a call only outside one. */
function nextMarker(text: string, from: number, inFence: boolean): { position: number; marker: Marker } | null {
  const markers: Marker[] = inFence ? [FENCE] : [FENCE, OPEN_TOOL_CALL, OPEN_TOOL_RESULT];
  let best: { position: number; marker: Marker } | null = null;
  for (const marker of markers) {
    const position = text.indexOf(marker, from);
    if (position < 0) continue;
    if (!best || position < best.position) best = { position, marker };
  }
  return best;
}

/**
 * Byte index of the `</tool_call>` that closes the block: the first one
 * outside a JSON string. A closing tag inside the arguments (a literal example
 * the model was asked to repeat) is data, not markup.
 */
function toolCallClose(text: string, from: number): number {
  let inString = false;
  let escape = false;
  for (let index = from; index < text.length; index += 1) {
    const char = text[index];
    if (inString) {
      if (char === '\\' && !escape) {
        escape = true;
        continue;
      }
      if (char === '"' && !escape) inString = false;
      escape = false;
      continue;
    }
    if (char === '"') {
      inString = true;
      continue;
    }
    if (text.startsWith(CLOSE_TOOL_CALL, index)) return index;
  }
  return -1;
}

/** How many trailing characters could still become a tag with more bytes. */
function partialTagSuffix(text: string): number {
  const tags = [OPEN_TOOL_CALL, CLOSE_TOOL_CALL, OPEN_TOOL_RESULT, CLOSE_TOOL_RESULT];
  let longest = 0;
  for (const tag of tags) {
    const max = Math.min(tag.length - 1, text.length);
    for (let length = max; length > longest; length -= 1) {
      if (text.endsWith(tag.slice(0, length))) {
        longest = length;
        break;
      }
    }
  }
  return longest;
}
