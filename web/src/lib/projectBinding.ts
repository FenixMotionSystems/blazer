// Pure helpers for reconciling a session's project binding.
//
// The server is the source of truth for whether a session belongs to a project:
// the session-list response carries the project slug in the `workspace` field
// (overridden from the on-disk session index — see
// load_protocol_sessions_for_surface_with_index_workspace in blazer-server).
// A session that is NOT bound to a project carries the sentinel "server" (or the
// server's working directory / "." for legacy transcripts) instead of a slug.
//
// Historically the client only trusted `workspace` when it already matched a
// loaded `app.projects[].slug`. On a fresh page load (F5) the project list is
// fetched asynchronously and is usually still empty when the session_list
// arrives, so the mapping was dropped and project-bound sessions fell back into
// the flat "Recientes" list. These helpers make the binding survive by trusting
// the server field directly, independent of whether projects are loaded yet.

/** Sentinel `workspace` values that mean "this session is not inside a project". */
const NON_PROJECT_WORKSPACES = new Set(['server', '.', '']);

/**
 * Given the raw `workspace` field from a server session summary, return the
 * project slug the session is bound to, or `undefined` when it isn't bound to a
 * project. Absolute/relative filesystem paths (legacy `project_dir` roots) and
 * the "server" sentinel are treated as "no project".
 */
export function projectSlugFromWorkspace(workspace: string | null | undefined): string | undefined {
  const trimmed = workspace?.trim();
  if (!trimmed) return undefined;
  if (NON_PROJECT_WORKSPACES.has(trimmed)) return undefined;
  // A real slug is a single path segment; a filesystem path (e.g. a legacy
  // project_dir root captured in the JSONL SessionStart) is not a project slug.
  if (trimmed.includes('/') || trimmed.includes('\\')) return undefined;
  return trimmed;
}
