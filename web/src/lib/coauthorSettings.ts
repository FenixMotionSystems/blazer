// The commit-signature switch, as it comes back from
// `GET|POST /api/settings/coauthor` (crates/blazer-server/src/coauthor_settings.rs).
//
// Kept apart from the store so the one decision worth getting right stays
// testable: what a malformed or partial response means. It must mean ON, the
// same way the TUI's `/tools coauthor` starts on. Reading a missing field as
// `false` would silently stop crediting the person as co-author of the commits
// made in their name, because a response shape drifted.

export interface CoauthorSetting {
  /** Whether the commits Blazer makes on the server name the person as
   *  co-author. On by default, in the TUI and here alike. */
  enabled: boolean;
  /** Server-side write failure, if the server reported one. */
  error: string | null;
}

export function parseCoauthorSetting(body: unknown): CoauthorSetting {
  const data = (body ?? {}) as Record<string, unknown>;
  const raw = data.coauthor;
  return {
    enabled: typeof raw === 'boolean' ? raw : true,
    error: typeof data.error === 'string' && data.error.trim() !== '' ? data.error : null,
  };
}
