/**
 * Conversation starters: the sample sentences an agent offers so you know what
 * it is good at («Resume este PDF», «Busca las noticias de hoy»).
 *
 * They were saved in the agent file and shown nowhere (design P14). In ChatGPT
 * they are buttons under the greeting of an empty chat; here they are too now.
 * Which ones belong to the chat is decided here, away from the component, so it
 * can be tested without a browser.
 */

/** An agent as `GET /api/projects` lists it. */
export interface ListingAgent {
  slug: string;
  conversationStarters?: string[] | null;
}

/** More than this do not fit under an empty chat; the designer warns past six
 *  too (`agent_draft.rs`, «más de seis no caben»). A hand-edited file can carry
 *  more, so the extra ones are dropped rather than piled up. */
export const MAX_STARTERS = 6;

/**
 * The starters to offer in the chat of `project`, for the conversation with
 * `sessionAgentSlug`.
 *
 * - No project, no agents or no starters → none, and the empty chat keeps its
 *   greeting alone, exactly as before.
 * - A named agent that the project no longer has → none: the turn would run on
 *   the generic prompt, so that agent's sentences would promise something the
 *   conversation cannot do.
 * - No named agent → the project's first agent, which is the one the header
 *   already shows (`ChatView.svelte`, `agentName`).
 *
 * Blank entries are dropped, each one is trimmed, duplicates keep the first
 * position, and the order is the one in the file.
 */
export function startersFor(
  project: { agents?: ListingAgent[] | null } | null | undefined,
  sessionAgentSlug?: string | null,
): string[] {
  const agents = project?.agents ?? [];
  if (agents.length === 0) return [];
  const wanted = sessionAgentSlug?.trim();
  const agent = wanted ? agents.find((a) => a.slug === wanted) : agents[0];
  if (!agent) return [];

  const out: string[] = [];
  for (const raw of agent.conversationStarters ?? []) {
    const text = typeof raw === 'string' ? raw.trim() : '';
    if (!text || out.includes(text)) continue;
    out.push(text);
    if (out.length === MAX_STARTERS) break;
  }
  return out;
}
