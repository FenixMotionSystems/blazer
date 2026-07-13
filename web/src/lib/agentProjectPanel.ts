export type AgentTab =
  | { kind: 'project' }
  | { kind: 'agent'; slug: string }
  | { kind: 'draft'; id: string };

/**
 * Which tab the horizontal strip should land on when a project is opened.
 * Exactly 1 agent: jump straight to it (today's zero-friction single-agent
 * behavior). 0 or 2+ agents: land on "Proyecto" — for 0 agents that's the
 * only real content today; for 2+ there's no single "right" agent to guess.
 */
export function defaultAgentTab(agents: { slug: string }[]): AgentTab {
  if (agents.length === 1) return { kind: 'agent', slug: agents[0].slug };
  return { kind: 'project' };
}

/**
 * Whether an agent draft has anything worth keeping — used to decide if
 * discarding it (the tab's X) needs a confirmation. A brand-new empty draft
 * can be dropped silently; one the user (or the designer) has started filling
 * in should not vanish on a stray click.
 */
export function draftHasContent(
  form: { name?: string; description?: string; system_prompt?: string } | null | undefined,
  messageCount: number,
): boolean {
  if (messageCount > 1) return true; // more than the designer's opening hello
  if (!form) return false;
  return Boolean(
    form.name?.trim() || form.description?.trim() || form.system_prompt?.trim(),
  );
}
