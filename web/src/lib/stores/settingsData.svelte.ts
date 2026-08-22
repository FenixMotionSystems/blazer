// Data for the Settings modal's Memoria / Skills / MCP sections (R3 follow-up
// to block-a-config: those sections used to show fixed placeholder text instead
// of what the server actually has).
//
// Memory is read *and* written from here. Skills and MCP stay read-only.
// The split follows where the files live: a server surface has no filesystem
// for the user to reach, so the panel is the only way in; the TUI and FenixPad
// keep these files on the user's own machine, where an editor already exists
// and a second one built here would be worse than the first.
import { serverFetch } from '$lib/stores/connection.svelte';
import type { AssetFile, ProjectAssetSummary } from '$lib/assetManager';

export interface MemoryIndexEntry {
  scope: string;
  name: string;
  title: string | null;
}

export interface McpServerView {
  name: string;
  status: string;
  display: string;
  connected: boolean;
  toolCount: number;
  resourceCount: number;
  promptCount: number;
  lastError: string | null;
}

/** One entry of the built-in catalogue (`GET /api/mcp/registry`). */
export interface McpRegistryEntry {
  name: string;
  description: string;
  homepage: string;
  installCommand: string | null;
  categories: string[];
}

export interface McpOverview {
  enabled: boolean;
  configPath: string | null;
  servers: McpServerView[];
}

export interface SkillEntry {
  name: string;
  description: string;
  category: string;
  scope: string;
}

export const settingsData = $state({
  memoryEntries: [] as MemoryIndexEntry[],
  memoryLoading: false,
  memoryFetched: false, // set once an attempt has completed, success or not — guards re-fetch loops on error
  memoryError: null as string | null,

  skillsEntries: [] as SkillEntry[],
  skillsLoading: false,
  skillsFetched: false,
  skillsError: null as string | null,

  mcpOverview: null as McpOverview | null,
  mcpLoading: false,
  mcpFetched: false,
  mcpError: null as string | null,

  // Asset manager. `assetsScope` is null for the global view and a slug once the
  // user drills into a project — the modal never changes the app's active
  // project, so this is the only place that knows where they are.
  assetsShared: [] as AssetFile[],
  assetsProjects: [] as ProjectAssetSummary[],
  assetsScope: null as string | null,
  assetsScopeFiles: [] as AssetFile[],
  assetsScopeArtifacts: [] as AssetFile[],
  assetsLoading: false,
  assetsFetched: false,
  assetsError: null as string | null,
});

/** GET /api/assets — loose files plus one collapsed row per project. */
export async function fetchAssets(): Promise<void> {
  settingsData.assetsLoading = true;
  settingsData.assetsError = null;
  try {
    const res = await serverFetch('/api/assets');
    if (!res.ok) throw new Error(`HTTP ${res.status}`);
    const data = await res.json();
    settingsData.assetsShared = Array.isArray(data?.shared?.files) ? data.shared.files : [];
    settingsData.assetsProjects = Array.isArray(data?.projects) ? data.projects : [];
    settingsData.assetsScope = null;
  } catch (e) {
    settingsData.assetsShared = [];
    settingsData.assetsProjects = [];
    settingsData.assetsError = String(e);
  } finally {
    settingsData.assetsLoading = false;
    settingsData.assetsFetched = true;
  }
}

/** GET /api/assets/project/{slug} — drill in, without moving the app. */
export async function fetchProjectAssets(slug: string): Promise<void> {
  settingsData.assetsLoading = true;
  settingsData.assetsError = null;
  try {
    const res = await serverFetch(`/api/assets/project/${encodeURIComponent(slug)}`);
    if (!res.ok) throw new Error(`HTTP ${res.status}`);
    const data = await res.json();
    settingsData.assetsScopeFiles = Array.isArray(data?.files) ? data.files : [];
    settingsData.assetsScopeArtifacts = Array.isArray(data?.artifacts) ? data.artifacts : [];
    settingsData.assetsScope = slug;
  } catch (e) {
    settingsData.assetsScopeFiles = [];
    settingsData.assetsScopeArtifacts = [];
    settingsData.assetsError = String(e);
  } finally {
    settingsData.assetsLoading = false;
  }
}

/** GET /api/assets/file/{id}/references — who else holds these bytes. */
export async function fetchAssetReferences(
  fileId: string,
  project: string | null,
): Promise<AssetFile[]> {
  const scope = project ? `?project=${encodeURIComponent(project)}` : '';
  const res = await serverFetch(`/api/assets/file/${encodeURIComponent(fileId)}/references${scope}`);
  if (!res.ok) throw new Error(`HTTP ${res.status}`);
  const data = await res.json();
  return Array.isArray(data?.references) ? data.references : [];
}

/**
 * DELETE /api/assets/file/{id} — drop one reference.
 *
 * The server removes the bytes only with the last one, so this can never break
 * another session that still points at the same blob.
 */
export async function deleteAsset(fileId: string, project: string | null): Promise<void> {
  const scope = project ? `?project=${encodeURIComponent(project)}` : '';
  const res = await serverFetch(`/api/assets/file/${encodeURIComponent(fileId)}${scope}`, {
    method: 'DELETE',
  });
  if (!res.ok) throw new Error(`HTTP ${res.status}`);
  if (settingsData.assetsScope) {
    await fetchProjectAssets(settingsData.assetsScope);
  } else {
    await fetchAssets();
  }
}

/** One memory file's path. The scope may be `project:<slug>`, whose colon is
 *  legal in a path segment but encoded anyway rather than trusted to survive
 *  every proxy between here and the server. */
function memoryFileUrl(scope: string, name: string): string {
  return `/api/memory/${encodeURIComponent(scope)}/${encodeURIComponent(name)}`;
}

/** GET one file's content. Returns null when it could not be read, which the
 *  caller must show — an empty editor and a failed read look identical, and
 *  saving over the second destroys the file. */
export async function fetchMemoryFile(scope: string, name: string): Promise<string | null> {
  try {
    const res = await serverFetch(memoryFileUrl(scope, name));
    if (!res.ok) return null;
    const data = await res.json();
    return typeof data?.content === 'string' ? data.content : null;
  } catch {
    return null;
  }
}

/** PUT one file. Returns an error string, or null on success. */
export async function saveMemoryFile(
  scope: string,
  name: string,
  content: string,
): Promise<string | null> {
  try {
    const res = await serverFetch(memoryFileUrl(scope, name), {
      method: 'PUT',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ content }),
    });
    if (!res.ok) return `HTTP ${res.status}`;
    await fetchMemoryIndex();
    return null;
  } catch (e) {
    return String(e);
  }
}

/** DELETE one file. Returns an error string, or null on success. */
export async function deleteMemoryFile(scope: string, name: string): Promise<string | null> {
  try {
    const res = await serverFetch(memoryFileUrl(scope, name), { method: 'DELETE' });
    if (!res.ok) return `HTTP ${res.status}`;
    await fetchMemoryIndex();
    return null;
  } catch (e) {
    return String(e);
  }
}

/** POST /api/mcp/config/upsert — add or replace one server.
 *  Returns an error string, or null on success. */
export async function upsertMcpServer(body: {
  name: string;
  serverType: string;
  command?: string;
  args?: string[];
  env?: Record<string, string>;
  url?: string;
}): Promise<string | null> {
  try {
    const res = await serverFetch('/api/mcp/config/upsert', {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify(body),
    });
    const data = await res.json().catch(() => ({}));
    if (!res.ok || data?.error) return data?.error ?? `HTTP ${res.status}`;
    await fetchMcpOverview();
    return null;
  } catch (e) {
    return String(e);
  }
}

/** POST /api/mcp/config/remove. */
export async function removeMcpServer(name: string): Promise<string | null> {
  try {
    const res = await serverFetch('/api/mcp/config/remove', {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ name }),
    });
    const data = await res.json().catch(() => ({}));
    if (!res.ok || data?.error) return data?.error ?? `HTTP ${res.status}`;
    await fetchMcpOverview();
    return null;
  } catch (e) {
    return String(e);
  }
}

/** POST /api/mcp/{connect,disconnect,restart}/{name}. */
export async function mcpServerAction(
  action: 'connect' | 'disconnect' | 'restart',
  name: string,
): Promise<string | null> {
  try {
    const res = await serverFetch(`/api/mcp/${action}/${encodeURIComponent(name)}`, {
      method: 'POST',
    });
    const data = await res.json().catch(() => ({}));
    if (!res.ok || data?.error) return data?.error ?? `HTTP ${res.status}`;
    await fetchMcpOverview();
    return null;
  } catch (e) {
    return String(e);
  }
}

/** GET /api/mcp/registry — the built-in catalogue, optionally filtered. */
export async function fetchMcpRegistry(query: string): Promise<McpRegistryEntry[]> {
  try {
    const suffix = query.trim() ? `?query=${encodeURIComponent(query.trim())}` : '';
    const res = await serverFetch(`/api/mcp/registry${suffix}`);
    if (!res.ok) return [];
    const data = await res.json();
    return Array.isArray(data?.entries) ? data.entries : [];
  } catch {
    return [];
  }
}

/** GET /api/memory — see crates/blazer-server/src/memory_api.rs:72. */
export async function fetchMemoryIndex(): Promise<void> {
  settingsData.memoryLoading = true;
  settingsData.memoryError = null;
  try {
    const res = await serverFetch('/api/memory');
    if (!res.ok) throw new Error(`HTTP ${res.status}`);
    const data = await res.json();
    settingsData.memoryEntries = Array.isArray(data?.entries) ? data.entries : [];
  } catch (e) {
    settingsData.memoryEntries = [];
    settingsData.memoryError = String(e);
  } finally {
    settingsData.memoryLoading = false;
    settingsData.memoryFetched = true;
  }
}

/** GET /api/skills — installed skills across scopes (crates/blazer-server/src/skills_api.rs). */
export async function fetchSkills(): Promise<void> {
  settingsData.skillsLoading = true;
  settingsData.skillsError = null;
  try {
    const res = await serverFetch('/api/skills');
    if (!res.ok) throw new Error(`HTTP ${res.status}`);
    const data = await res.json();
    settingsData.skillsEntries = Array.isArray(data?.skills) ? data.skills : [];
  } catch (e) {
    settingsData.skillsEntries = [];
    settingsData.skillsError = String(e);
  } finally {
    settingsData.skillsLoading = false;
    settingsData.skillsFetched = true;
  }
}

/** GET /api/mcp — overview of configured MCP servers (crates/blazer-server/src/mcp_handlers.rs). */
export async function fetchMcpOverview(): Promise<void> {
  settingsData.mcpLoading = true;
  settingsData.mcpError = null;
  try {
    const res = await serverFetch('/api/mcp');
    if (!res.ok) throw new Error(`HTTP ${res.status}`);
    settingsData.mcpOverview = await res.json();
  } catch (e) {
    settingsData.mcpOverview = null;
    settingsData.mcpError = String(e);
  } finally {
    settingsData.mcpLoading = false;
    settingsData.mcpFetched = true;
  }
}
