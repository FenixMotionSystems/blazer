import type { ChatMessage, ToolCall } from './types';

/**
 * What the live card says while a tool runs.
 *
 * The transcript already has a row per call, but the row scrolls away: on a
 * long `workspace_exec` the person watches the dots at the bottom and learns
 * nothing. The TUI names the tool and counts the seconds (`render/chat.rs`,
 * `chrome.rs`); this is the same reading, from the calls the client already
 * holds — no extra server round trip.
 */

/** The newest call still running, or null.
 *
 *  A call waiting for approval is not "running" from the reader's side: the
 *  card above the composer is asking a question, and naming the tool as if it
 *  were working would hide the button they need to press. */
export function runningToolCall(messages: ChatMessage[]): ToolCall | null {
  for (let i = messages.length - 1; i >= 0; i -= 1) {
    const calls = messages[i]?.toolCalls ?? [];
    for (let j = calls.length - 1; j >= 0; j -= 1) {
      const call = calls[j];
      if (call.status === 'running' && !call.requires_approval) return call;
    }
  }
  return null;
}

/** Whole seconds since the call started.
 *
 *  `null` when the client never saw it start (a session loaded from disk keeps
 *  the running row but not the clock): saying "0 s" would be a claim, and a
 *  counter that restarts on reload is worse than no counter. */
export function secondsSince(startedAt: number | undefined, now: number): number | null {
  if (typeof startedAt !== 'number' || !Number.isFinite(startedAt) || startedAt <= 0) return null;
  return Math.max(0, Math.floor((now - startedAt) / 1000));
}

/** The line itself, from the two copy templates (Spanish and English). */
export function formatToolProgress(
  name: string,
  seconds: number | null,
  copy: { toolRunningName: string; toolRunningFor: string },
): string {
  if (seconds === null) return copy.toolRunningName.replace('{tool}', name);
  return copy.toolRunningFor.replace('{tool}', name).replace('{seconds}', String(seconds));
}
