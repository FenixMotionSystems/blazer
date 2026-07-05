import { describe, test, expect } from 'bun:test';
import { agentPanelEmptyStateVisible } from './agentProjectPanel';

describe('agentPanelEmptyStateVisible', () => {
  test('shows the empty state when the project has no agent and the create form is not open', () => {
    expect(agentPanelEmptyStateVisible({ hasAgent: false }, false)).toBe(true);
  });

  test('hides the empty state once "Crear agente" was clicked (create form open)', () => {
    expect(agentPanelEmptyStateVisible({ hasAgent: false }, true)).toBe(false);
  });

  test('hides the empty state once the project already has an agent', () => {
    expect(agentPanelEmptyStateVisible({ hasAgent: true }, false)).toBe(false);
  });

  test('a null project (still loading) shows the empty state, not a form', () => {
    expect(agentPanelEmptyStateVisible(null, false)).toBe(true);
  });
});
