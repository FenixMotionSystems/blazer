// Whether the Agent+Project panel should show the collapsed "no agent
// configured yet" state (project/memory management gets full visual
// priority) instead of the create-agent form or the full 3-pane builder.
export function agentPanelEmptyStateVisible(
  project: { hasAgent: boolean } | null,
  showCreateForm: boolean,
): boolean {
  if (showCreateForm) return false;
  return !project?.hasAgent;
}
