import { test, expect } from 'bun:test';
import { turnDidSomething } from './turnProgress';

// Lote 147: a message that produced no call and no error left the chat mute —
// the person wrote a point three minutes later to wake it. These are the frames
// that prove a turn did something a person can see; without one, `done` means
// the message was never answered.

test('the answer, the reasoning and the cards are something', () => {
  for (const type of [
    'chunk',
    'thinking',
    'canvas_preview',
    'stream_catchup',
    'tool_request',
    'tool_not_run',
    'tool_result',
    'tool_progress',
    'ask_user_question',
    'skill_notice',
    'compacted',
    'error',
  ]) {
    expect(turnDidSomething(type)).toBe(true);
  }
});

test('a turn that only closes is not something', () => {
  for (const type of ['done', 'new_generation', 'connected', 'session_loaded', 'user_message_injected']) {
    expect(turnDidSomething(type)).toBe(false);
  }
});

test('an unknown frame is not guessed to be an answer', () => {
  expect(turnDidSomething('something_the_server_added_later')).toBe(false);
});
