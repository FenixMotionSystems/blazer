import { describe, test, expect } from 'bun:test';
import { defaultAgentTab } from './agentProjectPanel';

describe('defaultAgentTab', () => {
  test('selects project tab when there are no agents', () => {
    expect(defaultAgentTab([])).toEqual({ kind: 'project' });
  });

  test('selects the single agent when there is exactly one', () => {
    expect(defaultAgentTab([{ slug: 'a', name: 'A', description: '' }]))
      .toEqual({ kind: 'agent', slug: 'a' });
  });

  test('selects project tab (not the first agent) when there are 2+', () => {
    expect(defaultAgentTab([
      { slug: 'a', name: 'A', description: '' },
      { slug: 'b', name: 'B', description: '' },
    ])).toEqual({ kind: 'project' });
  });
});
