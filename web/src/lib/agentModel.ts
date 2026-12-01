/**
 * The model an agent brings to the conversation.
 *
 * Answer 1 of the design's §5: opening a chat with an agent puts the pill on the
 * agent's model; if the person changes the pill, their choice rules for that
 * conversation. Before this the agent's `recommended_model` was free text that
 * only applied when the browser sent no model — and the browser always sent the
 * active one, so in practice it never applied (P11).
 */
export interface AgentModelSource {
  recommendedModel?: string | null;
}

export interface ModelOption {
  model: string;
  providerId?: string;
}

/**
 * Read what an agent's file holds — `provider/model`, or a bare model name — and
 * decide which pair the pill should show.
 *
 * Ambiguity is real: a great many model ids carry a slash of their own
 * (`qwen/qwen3-8b` on OpenRouter). So the exact model wins when a provider
 * lists it, and only then is the string read as `provider/model`. A name nobody
 * lists stays a bare model, which is what the server does too: it asks the
 * providers, then the model.
 */
export function parseAgentModel(
  recommended: string | null | undefined,
  providers: { id: string; models: string[] }[],
): ModelOption | null {
  const text = recommended?.trim();
  if (!text) return null;
  for (const provider of providers) {
    if (provider.models?.includes(text)) return { model: text, providerId: provider.id };
  }
  const slash = text.indexOf('/');
  if (slash > 0 && slash < text.length - 1) {
    const providerId = text.slice(0, slash);
    const model = text.slice(slash + 1);
    if (providers.some((provider) => provider.id === providerId)) {
      return { model, providerId };
    }
  }
  return { model: text };
}

/**
 * The model to apply for this conversation, or `null` to leave the pill alone.
 *
 * The person's own choice always wins: once a conversation has a remembered
 * model (they changed the pill), the agent does not move it back. A session
 * with no agent, and an agent that recommends nothing, leave the pill where it
 * is — an empty recommendation is not a vote for the default.
 */
export function agentModelToApply(options: {
  agentSlug: string | null | undefined;
  project: { agents?: { slug: string; recommendedModel?: string | null }[] } | null | undefined;
  providers: { id: string; models: string[] }[];
  /** True when this conversation already remembers a model of its own. */
  hasOwnModel: boolean;
  /** The pill as it is now, to avoid a pointless switch. */
  current: { providerId?: string | null; model?: string | null };
}): ModelOption | null {
  if (options.hasOwnModel) return null;
  const slug = options.agentSlug?.trim();
  if (!slug || !options.project) return null;
  const agent = options.project.agents?.find((entry) => entry.slug === slug);
  const target = parseAgentModel(agent?.recommendedModel, options.providers);
  if (!target) return null;
  const sameModel = target.model === options.current.model?.trim();
  const sameProvider = !target.providerId || target.providerId === options.current.providerId;
  return sameModel && sameProvider ? null : target;
}
