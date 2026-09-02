import { describe, test, expect } from 'bun:test';
import { parseSkillsSettings } from './skillsSettings';

describe('parseSkillsSettings', () => {
  test('reads the switch both ways', () => {
    expect(parseSkillsSettings({ skillsEnabled: true }).enabled).toBe(true);
    expect(parseSkillsSettings({ skillsEnabled: false }).enabled).toBe(false);
  });

  test('a response without the field reads as ON, never OFF', () => {
    // OFF blinds the agent to its own skills. A drifted response shape must
    // not inflict that on a user who never asked for it.
    expect(parseSkillsSettings({}).enabled).toBe(true);
    expect(parseSkillsSettings(null).enabled).toBe(true);
    expect(parseSkillsSettings(undefined).enabled).toBe(true);
    expect(parseSkillsSettings({ skillsEnabled: 'false' }).enabled).toBe(true);
    expect(parseSkillsSettings({ skillsEnabled: 0 }).enabled).toBe(true);
  });

  test('a server-side write failure is surfaced, not swallowed', () => {
    // The server answers with the value it still holds plus an error when the
    // store write fails; the UI must be able to say the setting did not stick.
    const parsed = parseSkillsSettings({ skillsEnabled: true, error: 'permission denied' });
    expect(parsed.error).toBe('permission denied');
    expect(parsed.enabled).toBe(true);
  });

  test('no error field, and an empty one, both mean no error', () => {
    expect(parseSkillsSettings({ skillsEnabled: false }).error).toBeNull();
    expect(parseSkillsSettings({ skillsEnabled: false, error: '   ' }).error).toBeNull();
  });
});
