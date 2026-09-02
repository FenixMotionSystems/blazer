// The skills master switch, as it comes back from
// `GET|POST /api/skills/settings` (crates/blazer-server/src/skills_api.rs).
//
// This lives apart from the store so the one decision worth getting right is
// testable: what a malformed or partial response means. It must mean ON.
// Turning skills off does not filter anything — the index never enters the
// system prompt, so the agent stops knowing skills exist at all. Reading a
// missing field as `false` would inflict that silently, on a user who never
// asked for it, because a response shape drifted.

export interface SkillsSettings {
  /** Whether the agent is shown its skills index at all. */
  enabled: boolean;
  /** Server-side write failure, if the server reported one. */
  error: string | null;
}

export function parseSkillsSettings(body: unknown): SkillsSettings {
  const data = (body ?? {}) as Record<string, unknown>;
  const raw = data.skillsEnabled;
  return {
    enabled: typeof raw === 'boolean' ? raw : true,
    error: typeof data.error === 'string' && data.error.trim() !== '' ? data.error : null,
  };
}
