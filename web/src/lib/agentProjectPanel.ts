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

/** The copy `designerOpeners` reads. Passed in, so the list is pure and testable. */
export interface DesignerOpenersCopy {
  agentOpenerSummarize: string;
  agentOpenerWriteBlog: string;
  agentOpenerResearch: string;
}

/**
 * The examples offered under the designer's fixed greeting.
 *
 * Opening a draft used to send "Hello, I want to create a new agent" by itself,
 * spending a whole turn (~5,500 prompt tokens) before anybody typed. Now the
 * model is called only when the person writes or picks one of these; picking
 * one sends that text as their first message, same path as typing it.
 */
export function designerOpeners(copy: DesignerOpenersCopy): string[] {
  return [copy.agentOpenerSummarize, copy.agentOpenerWriteBlog, copy.agentOpenerResearch];
}

/**
 * Whether an agent draft has anything worth keeping — used to decide if
 * discarding it (the tab's X) needs a confirmation. A brand-new empty draft can
 * be dropped silently; one the user (or the designer) has started filling in
 * should not vanish on a stray click.
 *
 * Any message at all counts: the draft opens with a fixed greeting and no turn
 * ("the greeting without a turn", 30-11), so message #1 in the designer chat is
 * always something the person typed or picked from the examples.
 */
export function draftHasContent(
  form: { name?: string; description?: string; system_prompt?: string } | null | undefined,
  messageCount: number,
): boolean {
  if (messageCount > 0) return true; // any real message in the designer chat
  if (!form) return false;
  return Boolean(
    form.name?.trim() || form.description?.trim() || form.system_prompt?.trim(),
  );
}
