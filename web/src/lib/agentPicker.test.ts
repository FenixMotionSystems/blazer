import { describe, test, expect } from 'bun:test';
import { shouldPromptForAgent } from './agentPicker';

describe('shouldPromptForAgent', () => {
  test('no prompt for a project with no agents', () => {
    expect(shouldPromptForAgent(0)).toBe(false);
  });
  test('no prompt for a project with exactly one agent — zero friction', () => {
    expect(shouldPromptForAgent(1)).toBe(false);
  });
  test('prompts once there are 2 or more agents', () => {
    expect(shouldPromptForAgent(2)).toBe(true);
    expect(shouldPromptForAgent(5)).toBe(true);
  });
});
