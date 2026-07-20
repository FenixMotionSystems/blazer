// Read-only data for the Settings modal's Memoria / Skills / MCP sections (R3
// follow-up to block-a-config: those sections used to show fixed placeholder
// text instead of what the server actually has).
import { serverFetch } from '$lib/stores/connection.svelte';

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
});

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
