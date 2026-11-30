import { describe, test, expect } from 'bun:test';
import { StopGuard } from './stopGuard';

// 30-11: pressing stop closed the turn on screen, llama.cpp still sent a few
// tokens before it stopped, and those frames reopened the turn: «tus cal» in a
// bubble of its own and the typing dots stuck under it. Between the stop and
// the server's `done`, a stopped conversation's streamed frames are dropped.

describe('StopGuard', () => {
  test('a stopped conversation drops the frames that arrive after the stop', () => {
    const guard = new StopGuard();
    guard.stopped('s1');
    for (const type of ['chunk', 'thinking', 'new_generation', 'tool_request', 'tool_result', 'canvas_preview']) {
      expect(guard.drops('s1', type)).toBe(true);
    }
  });

  test('the done that closes the stopped turn still gets through, and ends the guard', () => {
    const guard = new StopGuard();
    guard.stopped('s1');
    expect(guard.drops('s1', 'done')).toBe(false);
    guard.turnClosed('s1');
    expect(guard.drops('s1', 'chunk')).toBe(false);
  });

  test('a new message in that conversation ends the guard', () => {
    const guard = new StopGuard();
    guard.stopped('s1');
    guard.newTurn('s1');
    expect(guard.drops('s1', 'chunk')).toBe(false);
  });

  test('other conversations are untouched', () => {
    const guard = new StopGuard();
    guard.stopped('s1');
    expect(guard.drops('s2', 'chunk')).toBe(false);
  });

  test('frames with no conversation are never dropped', () => {
    const guard = new StopGuard();
    guard.stopped('s1');
    expect(guard.drops(undefined, 'chunk')).toBe(false);
  });
});
