// Data for the Settings modal's Memoria / Skills / MCP sections (R3 follow-up
// to block-a-config: those sections used to show fixed placeholder text instead
// of what the server actually has).
//
// Memory is read *and* written from here. MCP stays read-only, and so does the
// skills *listing* — the one thing Skills writes is its master switch.
// The split follows where the files live: a server surface has no filesystem
// for the user to reach, so the panel is the only way in; the TUI and FenixPad
// keep these files on the user's own machine, where an editor already exists
// and a second one built here would be worse than the first.
import { serverFetch } from '$lib/stores/connection.svelte';
import { authorizeUrlFrom, oauthStartPath } from '$lib/mcpOAuth';
import { parseSkillsSettings } from '$lib/skillsSettings';
import { parseCoauthorSetting } from '$lib/coauthorSettings';
import {
  emptyPersonalization,
  parsePersonalization,
  personalizationBody,
  type Personalization,
} from '$lib/personalization';
import {
  errorFromBody,
  parseGenerationModels,
  type GenerationModels,
} from '$lib/generationModels';
import type { AssetFile, ChatAssetGroup, ProjectAssetSummary } from '$lib/assetManager';

export interface MemoryIndexEntry {
  scope: string;
  name: string;
  title: string | null;
  /** What the note is for and when to open it, when it carries one. */
  description?: string | null;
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
  /** `required` while the server waits for a login, `authenticated` once it has one. */
  oauth?: string;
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

  // The master switch. `true` until the server says otherwise: the UI must
  // never render "off" (which means the agent is blind to its skills) merely
  // because the state has not loaded yet.
  skillsEnabled: true,
  skillsSettingsFetched: false,
  skillsSettingsBusy: false,
  skillsSettingsError: null as string | null,

  // The commit signature, same deal: `true` until the server says otherwise.
  // Rendering "off" (the commits stop crediting the person) just because the
  // state has not loaded yet would be a lie about what will be committed.
  coauthor: true,
  coauthorFetched: false,
  coauthorBusy: false,
  coauthorError: null as string | null,

  // Ajustes → Personalización (lote 156): the person's own instructions, who
  // they are and the tone they chose. Empty until the server answers, and empty
  // is also what a server that never had any says.
  personalization: emptyPersonalization() as Personalization,
  personalizationFile: null as string | null,
  personalizationFetched: false,
  personalizationBusy: false,
  personalizationError: null as string | null,
  /** The save went through, with the server's own value echoed back. */
  personalizationSaved: false,

  mcpOverview: null as McpOverview | null,
  mcpLoading: false,
  mcpFetched: false,
  mcpError: null as string | null,

  // Ajustes → Generación: the models this server can generate with, and the id
  // being added. Empty until the server answers, never a made-up list.
  generationModels: {
    file: null,
    cacheDir: null,
    families: [],
    warnings: [],
  } as GenerationModels,
  generationLoading: false,
  generationFetched: false,
  generationBusy: false,
  generationError: null as string | null,
  /** A refused add, kept apart from the list error: they are two answers. */
  generationAddError: null as string | null,
  /** The last model added, so the section can say which one it was. */
  generationAdded: null as string | null,

  // Asset manager. `assetsScope` is null for the global view and a slug once the
  // user drills into a project — the modal never changes the app's active
  // project, so this is the only place that knows where they are.
  assetsShared: [] as AssetFile[],
  assetsProjects: [] as ProjectAssetSummary[],
  /** Loose chats, each with the files it published or received. */
  assetsChats: [] as ChatAssetGroup[],
  assetsScope: null as string | null,
  assetsScopeFiles: [] as AssetFile[],
  assetsScopeArtifacts: [] as AssetFile[],
  /** The same project, grouped by conversation: the drill-in reads like the
   *  loose chats, one group per chat (02-12). */
  assetsScopeChats: [] as ChatAssetGroup[],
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
    settingsData.assetsChats = Array.isArray(data?.chats) ? data.chats : [];
    settingsData.assetsScope = null;
  } catch (e) {
    settingsData.assetsShared = [];
    settingsData.assetsProjects = [];
    settingsData.assetsChats = [];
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
    settingsData.assetsScopeChats = Array.isArray(data?.chats) ? data.chats : [];
    settingsData.assetsScope = slug;
  } catch (e) {
    settingsData.assetsScopeFiles = [];
    settingsData.assetsScopeArtifacts = [];
    settingsData.assetsScopeChats = [];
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

/** Whether the destination already has a file by that name.
 *
 *  Asked before a move: a move that landed on top of another note would destroy
 *  a note nobody asked to replace. `unknown` is everything that is not a clean
 *  "no" — a server that does not answer is not permission to write.
 */
async function memoryFileState(scope: string, name: string): Promise<'free' | 'taken' | 'unknown'> {
  try {
    const res = await serverFetch(memoryFileUrl(scope, name));
    if (res.status === 404) return 'free';
    if (res.ok) return 'taken';
    return 'unknown';
  } catch {
    return 'unknown';
  }
}

export type MemoryMoveOutcome =
  | { ok: true }
  | { ok: false; reason: 'read' | 'exists' | 'write' | 'delete'; detail?: string };

/** Move one note from one scope to another (lote 206, decision Memoria 7).
 *
 *  Saved in the destination first, deleted from the origin second, and in that
 *  order on purpose: a note is never gone from both places. If the write fails
 *  the note stays where it was; if the delete fails it stays in the two, and the
 *  answer says so — losing it silently is the one outcome that is not allowed.
 */
export async function moveMemoryFile(
  scope: string,
  name: string,
  toScope: string,
): Promise<MemoryMoveOutcome> {
  if (!toScope || toScope === scope) return { ok: false, reason: 'read' };
  const content = await fetchMemoryFile(scope, name);
  if (content === null) return { ok: false, reason: 'read' };
  const destination = await memoryFileState(toScope, name);
  if (destination === 'taken') return { ok: false, reason: 'exists' };
  if (destination === 'unknown') return { ok: false, reason: 'write' };
  const writeError = await saveMemoryFile(toScope, name, content);
  if (writeError) return { ok: false, reason: 'write', detail: writeError };
  const deleteError = await deleteMemoryFile(scope, name);
  if (deleteError) return { ok: false, reason: 'delete', detail: deleteError };
  return { ok: true };
}

export type MemoryCreateOutcome =
  | { ok: true }
  | { ok: false; reason: 'exists' | 'write'; detail?: string };

/** Create a note, and only create it: a name that is already taken is answered,
 *  never written over. The panel's «Nueva nota» goes through here for that
 *  reason — `saveMemoryFile` would happily replace somebody's note with an
 *  empty one. */
export async function createMemoryFile(
  scope: string,
  name: string,
  content = '',
): Promise<MemoryCreateOutcome> {
  const state = await memoryFileState(scope, name);
  if (state === 'taken') return { ok: false, reason: 'exists' };
  if (state === 'unknown') return { ok: false, reason: 'write' };
  const error = await saveMemoryFile(scope, name, content);
  if (error) return { ok: false, reason: 'write', detail: error };
  return { ok: true };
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
  headers?: Record<string, string>;
  /** The variable the key of a remote server comes from, never the key. */
  bearerTokenEnv?: string;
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

/** POST /api/mcp/oauth/start/{name} — the address a person has to open, or the
 *  reason there is none. The callback finishes the login on the server, so this
 *  page only sends the browser there. */
export async function startMcpLogin(
  name: string,
): Promise<{ url: string } | { error: string }> {
  try {
    const res = await serverFetch(oauthStartPath(name), { method: 'POST' });
    const data = await res.json().catch(() => ({}));
    if (!res.ok || data?.error) {
      return { error: data?.error ?? `HTTP ${res.status}` };
    }
    const url = authorizeUrlFrom(data);
    return url ? { url } : { error: 'the server answered without an address to open' };
  } catch (e) {
    return { error: String(e) };
  }
}

/** GET /api/mcp/registry — the built-in catalogue, optionally filtered. */export async function fetchMcpRegistry(query: string): Promise<McpRegistryEntry[]> {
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

/** GET /api/skills/settings — the skills master switch, as the agent build reads it. */
export async function fetchSkillsSettings(): Promise<void> {
  settingsData.skillsSettingsError = null;
  try {
    const res = await serverFetch('/api/skills/settings');
    if (!res.ok) throw new Error(`HTTP ${res.status}`);
    settingsData.skillsEnabled = parseSkillsSettings(await res.json()).enabled;
  } catch (e) {
    settingsData.skillsSettingsError = String(e);
  } finally {
    settingsData.skillsSettingsFetched = true;
  }
}

/** POST /api/skills/settings — persist the switch (survives a server restart)
 *  and flip the live value the next turn's agent build reads. */
export async function setSkillsEnabled(enabled: boolean): Promise<void> {
  settingsData.skillsSettingsBusy = true;
  settingsData.skillsSettingsError = null;
  try {
    const res = await serverFetch('/api/skills/settings', {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ skillsEnabled: enabled }),
    });
    if (!res.ok) throw new Error(`HTTP ${res.status}`);
    const parsed = parseSkillsSettings(await res.json());
    // Echo the server's value, not the requested one: if the store write
    // failed the server keeps the old setting, and the checkbox must snap back
    // rather than lie about what the agent will see next turn.
    settingsData.skillsEnabled = parsed.enabled;
    settingsData.skillsSettingsError = parsed.error;
  } catch (e) {
    settingsData.skillsSettingsError = String(e);
  } finally {
    settingsData.skillsSettingsBusy = false;
  }
}

/** GET /api/settings/personalization — the block in force, and the file the
 *  server keeps it in. */
export async function fetchPersonalization(): Promise<void> {
  settingsData.personalizationError = null;
  try {
    const res = await serverFetch('/api/settings/personalization');
    if (!res.ok) throw new Error(`HTTP ${res.status}`);
    const parsed = parsePersonalization(await res.json());
    settingsData.personalization = parsed.personalization;
    settingsData.personalizationFile = parsed.file;
    settingsData.personalizationError = parsed.error;
  } catch (e) {
    settingsData.personalizationError = String(e);
  } finally {
    settingsData.personalizationFetched = true;
  }
}

/** POST /api/settings/personalization — save the whole block. The answer is
 *  echoed back: if the store write failed, the server says so and the page
 *  shows what it still holds instead of claiming a setting that never took. */
export async function savePersonalization(person: Personalization): Promise<boolean> {
  settingsData.personalizationBusy = true;
  settingsData.personalizationError = null;
  settingsData.personalizationSaved = false;
  let ok = false;
  try {
    const res = await serverFetch('/api/settings/personalization', {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify(personalizationBody(person)),
    });
    if (!res.ok) throw new Error(`HTTP ${res.status}`);
    const parsed = parsePersonalization(await res.json());
    settingsData.personalization = parsed.personalization;
    settingsData.personalizationError = parsed.error;
    ok = parsed.error === null;
    settingsData.personalizationSaved = ok;
  } catch (e) {
    settingsData.personalizationError = String(e);
  } finally {
    settingsData.personalizationBusy = false;
  }
  return ok;
}

export async function fetchCoauthorSetting(): Promise<void> {
  settingsData.coauthorError = null;
  try {
    const res = await serverFetch('/api/settings/coauthor');
    if (!res.ok) throw new Error(`HTTP ${res.status}`);
    settingsData.coauthor = parseCoauthorSetting(await res.json()).enabled;
  } catch (e) {
    settingsData.coauthorError = String(e);
  } finally {
    settingsData.coauthorFetched = true;
  }
}

/** POST /api/settings/coauthor — persist the switch (survives a restart) and
 *  flip the live value the next coder job reads. */
export async function setCoauthor(enabled: boolean): Promise<void> {
  settingsData.coauthorBusy = true;
  settingsData.coauthorError = null;
  try {
    const res = await serverFetch('/api/settings/coauthor', {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ coauthor: enabled }),
    });
    if (!res.ok) throw new Error(`HTTP ${res.status}`);
    const parsed = parseCoauthorSetting(await res.json());
    // The server's value, not the requested one: a failed store write keeps
    // the old setting and the box must snap back rather than lie.
    settingsData.coauthor = parsed.enabled;
    settingsData.coauthorError = parsed.error;
  } catch (e) {
    settingsData.coauthorError = String(e);
  } finally {
    settingsData.coauthorBusy = false;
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

/** GET /api/generation/models — what this server can generate with
 *  (crates/blazer-server/src/generation_settings.rs). */
export async function fetchGenerationModels(): Promise<void> {
  settingsData.generationLoading = true;
  settingsData.generationError = null;
  try {
    const res = await serverFetch('/api/generation/models');
    if (!res.ok) throw new Error(`HTTP ${res.status}`);
    settingsData.generationModels = parseGenerationModels(await res.json());
  } catch (e) {
    settingsData.generationError = String(e);
  } finally {
    settingsData.generationLoading = false;
    settingsData.generationFetched = true;
  }
}

/** POST /api/generation/models — the server downloads the model's fal schemas,
 *  reads its operations and writes them into generation-models.json. Answered
 *  with the server's own reason, so a refused id explains itself. */
export async function addGenerationModel(falId: string, locale: string): Promise<boolean> {
  settingsData.generationBusy = true;
  settingsData.generationAddError = null;
  settingsData.generationAdded = null;
  try {
    const res = await serverFetch('/api/generation/models', {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      // The refusal comes back worded by the server; it needs to know which
      // language this page is being read in (lote 219).
      body: JSON.stringify({ falId, locale }),
    });
    const body: unknown = await res.json().catch(() => null);
    if (!res.ok) {
      settingsData.generationAddError = errorFromBody(body) ?? `HTTP ${res.status}`;
      return false;
    }
    settingsData.generationAdded = falId.trim();
    await fetchGenerationModels();
    return true;
  } catch (e) {
    settingsData.generationAddError = String(e);
    return false;
  } finally {
    settingsData.generationBusy = false;
  }
}
