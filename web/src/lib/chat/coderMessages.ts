import type { ChatMessage, CoderJobStatus } from '$lib/types';
import { copyFor } from '$lib/i18n';
// Type-only: erased at run time, so this module stays usable without the store.
import type { Locale } from '$lib/stores/app.svelte';
import { serverText } from '$lib/serverText';

/** es/en text for a coder-log compaction marker, mirroring the main chat's
 *  `compact-marker-*` strings (blazer-client's Fluent files) closely enough
 *  to read as the same feature, without pulling in the full i18n machinery
 *  here — the coder log has no locale switch of its own yet. */
const RUNG_LABEL: Record<string, string> = {
  auto: 'resumen',
  micro: 'poda de herramientas',
  emergency: 'emergencia',
};

function formatTokenCount(value: number): string {
  if (!Number.isFinite(value)) return '0';
  if (value < 1000) return String(value);
  return `${(value / 1000).toFixed(1)}k`;
}

/** Build the marker text for a finished compaction rung — "Sesión
 *  compactada · resumen · 182.0k → 41.0k tokens", same shape as the main
 *  chat's collapsed marker (see `compact-marker-*` in blazer-client). */
export function compactedMarkerText(rung: string, tokensBefore: number, tokensAfter: number): string {
  const label = RUNG_LABEL[rung] ?? rung;
  return `Sesión compactada · ${label} · ${formatTokenCount(tokensBefore)} → ${formatTokenCount(tokensAfter)} tokens`;
}

/** True while the job's LAST compaction event is a start with no matching
 *  finish yet — i.e. the ladder is mid-rung right now. Mirrors the main
 *  chat's `app.compactingSessions` affordance (ChatView.svelte /
 *  MessageList.svelte's `compacting` prop): CoderView drives the same
 *  spinner line from this instead of rendering a transient message, so a
 *  job's compaction looks exactly like the main chat's. */
export function coderIsCompacting(raw: string[]): boolean {
  const lastCompactingAt = raw.lastIndexOf('[compacting]');
  if (lastCompactingAt === -1) return false;
  const lastCompactedAt = raw.reduce(
    (found, text, i) => (/^\[compacted:[a-z]+:\d+:\d+\]$/.test(text) ? i : found),
    -1,
  );
  return lastCompactingAt > lastCompactedAt;
}

/**
 * The question an `[ask:…]` progress line carries, and the options to offer.
 *
 * A line written since 2026-12-01 carries `{"question", "options"}`: the list is
 * data, so the surface can word it ("Opciones:", "Options:") instead of reading
 * a Spanish label in an English UI. A line written before that is a plain
 * sentence with the old label already baked in — it is shown as it is, because
 * that is what the transcript says.
 */
export function askFromProgressLine(line: string): { question: string; options: string[] } | null {
  const match = line.match(/^\[ask:([\s\S]*)\]$/);
  if (!match) return null;
  const payload = match[1];
  if (payload.trimStart().startsWith('{')) {
    try {
      const parsed = JSON.parse(payload) as { question?: unknown; options?: unknown };
      if (typeof parsed.question === 'string') {
        return {
          question: parsed.question.trim(),
          options: Array.isArray(parsed.options)
            ? parsed.options.filter(
                (option): option is string => typeof option === 'string' && option.trim() !== '',
              )
            : [],
        };
      }
    } catch {
      // An old line that happens to start with a brace: a question, not JSON.
    }
  }
  return { question: payload.trim(), options: [] };
}

/** The question a live `[ask:…]` line leaves the job waiting on: the question
 *  alone, with none of the line's own scaffolding. The poll (`GET
 *  /api/coder/jobs`) answers `pending_question`, which is the question and
 *  nothing else; the live frame used to store the raw payload instead, so a
 *  reloaded tab showed one question and the tab that watched it showed JSON
 *  (or the old sentence with its label baked in). */
export function pendingQuestionFromProgressLine(line: string): string | null {
  return askFromProgressLine(line)?.question ?? null;
}

/** The question as the ask card shows it: the words are ours, the list is data. */
function askText(ask: { question: string; options: string[] }, copy: { askOptions: string }): string {
  if (ask.options.length === 0) return ask.question;
  return `${ask.question}\n\n${copy.askOptions} ${ask.options.join(' · ')}`;
}

/** Map a coder job's progress strings into renderable ChatMessages.
 *  Each raw entry is one whole unit emitted by the server:
 *    "<think>…</think>" reasoning, "[tool:NAME]" tool marker,
 *    "[ask:Q]" question, "[stopped] …", "[pr] <url>",
 *    "[compacting]" / "[compacted:{rung}:{tokensBefore}:{tokensAfter}]"
 *    (design point E, 2026-09-28: the compaction ladder notifies the coder
 *    job's progress feed too, same as the TUI/web main chat), or plain
 *    assistant text.
 *  `[compacting]` itself renders nothing here — `coderIsCompacting` drives
 *  CoderView's live spinner line instead, same affordance as the main chat.
 *  `task` (the job's original instruction, shown elsewhere only in the sidebar
 *  panel) is prepended as the first user turn so the conversation reads like a
 *  normal chat — what was asked, then what the agent did — instead of opening
 *  straight into the agent's own messages with no visible prompt.
 *
 *  A failed job (`status.type === 'error'`) closes the conversation with that
 *  error: the panel says why while it is open, the log has to say it too, at the
 *  point it stopped happening. Live 2026-11-30: the failure lived only in the
 *  sidebar, so a collapsed panel turned a dead job into a silent one. */
export function coderMessagesToChat(
  raw: string[],
  task?: string,
  status?: CoderJobStatus,
  locale: Locale = 'es',
): ChatMessage[] {
  const copy = copyFor(locale);
  const taskMessage: ChatMessage[] = task?.trim()
    ? [{ id: 'coder-task', role: 'user', content: task.trim() }]
    : [];
  const failure = typeof status === 'object' && status.type === 'error'
    ? serverText(status.code, status.message, locale, copy).trim()
    : '';
  const failureMessage: ChatMessage[] = failure
    ? [{ id: 'coder-error', role: 'system', content: failure, kind: 'error' }]
    : [];
  return taskMessage.concat(
    raw
      .map((text, i): ChatMessage | null => {
        const id = `coder-${i}`;
        // "[tool:NAME]" or "[tool:NAME] {json args}" — the server appends the raw
        // call args (see coder_agent_messages_from_session in main.rs) so this can
        // render the same "description — detail" summary as the main chat via
        // formatToolArgsSummary(tc.args) in MessageList.svelte.
        const tool = text.match(/^\[tool:([^\]]+)\](?:\s([\s\S]*))?$/);
        if (tool) return { id, role: 'assistant', content: '', kind: 'tool',
          toolCalls: [{ id, name: tool[1], args: tool[2] ?? '', status: 'done' } as any] };
        const ask = askFromProgressLine(text);
        if (ask) return { id, role: 'assistant', content: askText(ask, copy), kind: 'ask' };
        const stopped = text.match(/^\[stopped\]\s*([\s\S]*)$/);
        if (stopped) return { id, role: 'system', content: stopped[1].trim(), kind: 'stopped' };
        const pr = text.match(/^\[pr\]\s*(\S+)$/);
        if (pr) return { id, role: 'system', content: pr[1].trim(), kind: 'pr' };
        if (text === '[compacting]') return null;
        const compacted = text.match(/^\[compacted:([a-z]+):(\d+):(\d+)\]$/);
        if (compacted) {
          const [, rung, before, after] = compacted;
          return {
            id,
            role: 'system',
            content: compactedMarkerText(rung, Number(before), Number(after)),
            kind: 'compaction',
          };
        }
        const think = text.match(/^<think>([\s\S]*)<\/think>$/);
        if (think) return { id, role: 'assistant', content: '', isThinking: true,
          thinkingContent: think[1].trim() };
        return { id, role: 'assistant', content: text, kind: 'normal' };
      })
      .filter((message): message is ChatMessage => message !== null),
    failureMessage,
  );
}
