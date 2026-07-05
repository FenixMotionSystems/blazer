import { describe, test, expect } from 'bun:test';
import { isProjectGenerating } from './projectGenerating';

describe('isProjectGenerating', () => {
  test('false when no session in the project is generating', () => {
    const project = { sessions: [{ id: 'a' }, { id: 'b' }] };
    expect(isProjectGenerating(project, new Set())).toBe(false);
  });

  test('true when at least one session in the project is generating', () => {
    const project = { sessions: [{ id: 'a' }, { id: 'b' }] };
    expect(isProjectGenerating(project, new Set(['b']))).toBe(true);
  });

  test('false when the generating session belongs to a different project', () => {
    const project = { sessions: [{ id: 'a' }] };
    expect(isProjectGenerating(project, new Set(['unrelated-session-id']))).toBe(false);
  });

  test('false for a project with no sessions yet', () => {
    const project = { sessions: [] };
    expect(isProjectGenerating(project, new Set(['a']))).toBe(false);
  });
});
