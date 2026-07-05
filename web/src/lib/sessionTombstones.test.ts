import { describe, test, expect, beforeEach } from 'bun:test';
import { markSessionDeleted, isSessionDeleted, _resetSessionTombstonesForTest } from './sessionTombstones';

describe('sessionTombstones', () => {
  beforeEach(() => {
    _resetSessionTombstonesForTest();
  });

  test('a session is not deleted until marked', () => {
    expect(isSessionDeleted('sess-a')).toBe(false);
  });

  test('marking a session deleted makes isSessionDeleted true', () => {
    markSessionDeleted('sess-a');
    expect(isSessionDeleted('sess-a')).toBe(true);
  });

  test('marking one session does not affect another', () => {
    markSessionDeleted('sess-a');
    expect(isSessionDeleted('sess-b')).toBe(false);
  });
});
