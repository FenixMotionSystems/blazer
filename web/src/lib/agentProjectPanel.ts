export type AgentPanelViewMode = 'empty' | 'list' | 'builder';

export function agentPanelViewMode(
  agents: { slug: string }[],
  showCreateForm: boolean,
): AgentPanelViewMode {
  if (showCreateForm) return 'builder';
  if (agents.length === 0) return 'empty';
  if (agents.length === 1) return 'builder';
  return 'list';
}
