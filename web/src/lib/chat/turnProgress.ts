/**
 * The frames that prove a turn did something a person can see: words,
 * reasoning, a tool card, a question, a host notice, an error.
 *
 * `done` is not one of them. A turn that closes without any of these never
 * reached the model — a loop that returned an error, a stop that landed before
 * the first call — and the message that started it has to say so and offer the
 * retry instead of leaving the chat mute (lote 147: a web message produced no
 * call and no error, and the person wrote a point three minutes later).
 */
const TURN_PROGRESS_FRAMES: ReadonlySet<string> = new Set([
  'chunk',
  'thinking',
  'canvas_preview',
  // The catch-up replays what the stream already wrote: there is an answer.
  'stream_catchup',
  'tool_request',
  'tool_not_run',
  'tool_result',
  'tool_progress',
  'ask_user_question',
  // The repetition brake and the other host notices.
  'skill_notice',
  'compacted',
  'error',
]);

/** Whether this frame says the turn produced something visible. */
export function turnDidSomething(type: string): boolean {
  return TURN_PROGRESS_FRAMES.has(type);
}
