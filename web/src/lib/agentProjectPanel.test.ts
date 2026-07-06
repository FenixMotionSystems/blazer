import { describe, test, expect } from 'bun:test';
import { agentPanelViewMode } from './agentProjectPanel';

describe('agentPanelViewMode', () => {
  test('empty when there are no agents and the create form is not open', () => {
    expect(agentPanelViewMode([], false)).toBe('empty');
  });

  test('builder once "Crear agente" was clicked, even with zero agents', () => {
    expect(agentPanelViewMode([], true)).toBe('builder');
  });

  test('builder (not list) when there is exactly one agent — zero extra friction', () => {
    expect(agentPanelViewMode([{ slug: 'default' }], false)).toBe('builder');
  });

  test('list when there are 2 or more agents and no specific one is being edited', () => {
    expect(agentPanelViewMode([{ slug: 'default' }, { slug: 'redactor' }], false)).toBe('list');
  });

  test('showCreateForm still forces the builder even with 2+ agents (creating a new one)', () => {
    expect(agentPanelViewMode([{ slug: 'default' }, { slug: 'redactor' }], true)).toBe('builder');
  });
});
