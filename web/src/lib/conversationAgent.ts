/**
 * Whose conversation is this?
 *
 * The header used to say the project's FIRST agent, always, whatever the chat
 * was talking to (P15). Since DA3 the session records the agent it was opened
 * with, so the header can say that one — and say nothing when it does not know,
 * instead of naming the wrong agent.
 */
export interface ConversationAgentProject {
  /** Every agent of the project, as `/api/projects` lists them. */
  agents?: { slug: string; name: string }[];
  /** Older payloads: whether there is an agent at all, and the first one's name. */
  hasAgent?: boolean;
  agentName?: string | null;
}

/**
 * The name of the agent this conversation talks to, or `null` for a plain chat.
 *
 * Rules, in order:
 * 1. the session's own agent, by name, when the listing has it;
 * 2. the session's agent slug when the listing is a refresh behind — a slug is
 *    true and a wrong agent's name is not, so it is the honest fallback;
 * 3. one agent and no record: that one, because the server binds a session with
 *    no slug to the only specialist;
 * 4. two or more and no record: nothing. There is no right guess, and showing
 *    the first one is how the header lied.
 */
export function conversationAgentName(
  project: ConversationAgentProject | null | undefined,
  sessionAgentSlug: string | null | undefined,
): string | null {
  if (!project) return null;
  const agents = project.agents ?? [];
  const slug = sessionAgentSlug?.trim();
  if (slug) {
    const found = agents.find((agent) => agent.slug === slug);
    return found ? found.name : slug;
  }
  if (agents.length === 1) return agents[0].name;
  if (agents.length === 0 && project.hasAgent) return project.agentName?.trim() || null;
  return null;
}
