import { describe, test, expect } from 'bun:test';
import { ReloadGate } from './reloadGate';

// 30-11: the server sends `session_updated` when the title arrives, and the
// web reloaded the open conversation from scratch — a full repaint, the
// flicker. A tab that just streamed the whole turn already shows it; only a
// change it did not see (another device, another tab) needs the reload.

describe('ReloadGate', () => {
  test('the update right after a turn streamed here does not reload', () => {
    const gate = new ReloadGate();
    gate.loaded('s1', 2);
    gate.turnStreamedHere('s1');
    expect(gate.shouldReload('s1', 8)).toBe(false);
  });

  test('a later update with the same count (the title) does not reload', () => {
    const gate = new ReloadGate();
    gate.turnStreamedHere('s1');
    gate.shouldReload('s1', 8);
    expect(gate.shouldReload('s1', 8)).toBe(false);
  });

  test('messages this tab did not see reload the conversation', () => {
    const gate = new ReloadGate();
    gate.loaded('s1', 8);
    expect(gate.shouldReload('s1', 10)).toBe(true);
  });

  test('after that reload the same count does not reload again', () => {
    const gate = new ReloadGate();
    gate.loaded('s1', 8);
    gate.shouldReload('s1', 10);
    expect(gate.shouldReload('s1', 10)).toBe(false);
  });

  test('an update for a conversation never loaded here reloads it', () => {
    const gate = new ReloadGate();
    expect(gate.shouldReload('s1', 3)).toBe(true);
  });

  test('a turn streamed in one conversation says nothing about another', () => {
    const gate = new ReloadGate();
    gate.loaded('s2', 2);
    gate.turnStreamedHere('s1');
    expect(gate.shouldReload('s2', 4)).toBe(true);
  });
});
