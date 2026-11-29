import { describe, test, expect } from 'bun:test';
import { parseCoauthorSetting } from './coauthorSettings';

describe('parseCoauthorSetting', () => {
  test('reads the switch both ways', () => {
    expect(parseCoauthorSetting({ coauthor: true }).enabled).toBe(true);
    expect(parseCoauthorSetting({ coauthor: false }).enabled).toBe(false);
  });

  test('a response without the field reads as ON, never OFF', () => {
    // OFF means the commits made in the person's name stop crediting them.
    // A drifted response shape must not do that on its own.
    expect(parseCoauthorSetting({}).enabled).toBe(true);
    expect(parseCoauthorSetting(null).enabled).toBe(true);
    expect(parseCoauthorSetting(undefined).enabled).toBe(true);
    expect(parseCoauthorSetting({ coauthor: 'false' }).enabled).toBe(true);
    expect(parseCoauthorSetting({ coauthor: 0 }).enabled).toBe(true);
  });

  test('a server-side write failure is surfaced, not swallowed', () => {
    const parsed = parseCoauthorSetting({ coauthor: true, error: 'permission denied' });
    expect(parsed.error).toBe('permission denied');
    expect(parsed.enabled).toBe(true);
  });

  test('no error field, and an empty one, both mean no error', () => {
    expect(parseCoauthorSetting({ coauthor: false }).error).toBeNull();
    expect(parseCoauthorSetting({ coauthor: false, error: '   ' }).error).toBeNull();
  });
});
