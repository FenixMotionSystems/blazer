import { describe, test, expect } from 'bun:test';
import { defaultAgentTab, draftHasContent } from './agentProjectPanel';

describe('draftHasContent', () => {
  test('an empty draft with only the designer greeting is discardable silently', () => {
    expect(draftHasContent({ name: '', description: '', system_prompt: '' }, 1)).toBe(false);
    expect(draftHasContent(null, 0)).toBe(false);
    expect(draftHasContent({}, 1)).toBe(false);
  });

  test('a filled field counts as content', () => {
    expect(draftHasContent({ name: 'Agente X' }, 1)).toBe(true);
    expect(draftHasContent({ description: 'hace algo' }, 0)).toBe(true);
    expect(draftHasContent({ system_prompt: 'Eres...' }, 1)).toBe(true);
  });

  test('a real back-and-forth with the designer counts as content', () => {
    // More than the single opening hello means the user engaged.
    expect(draftHasContent({}, 3)).toBe(true);
  });

  test('whitespace-only fields do not count', () => {
    expect(draftHasContent({ name: '   ', description: '  ' }, 1)).toBe(false);
  });
});

describe('defaultAgentTab', () => {
  test('selects project tab when there are no agents', () => {
    expect(defaultAgentTab([])).toEqual({ kind: 'project' });
  });

  test('selects the single agent when there is exactly one', () => {
    expect(defaultAgentTab([{ slug: 'a' }]))
      .toEqual({ kind: 'agent', slug: 'a' });
  });

  test('selects project tab (not the first agent) when there are 2+', () => {
    expect(defaultAgentTab([{ slug: 'a' }, { slug: 'b' }]))
      .toEqual({ kind: 'project' });
  });
});
