// Read-only data for the Settings modal's Memoria / MCP sections (R3 follow-up
// to block-a-config: those sections used to show fixed placeholder text
// instead of what the server actually has). Skills has no server endpoint yet
// (see SKILLS TODO below) so there is nothing to fetch for it here.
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

export const settingsData = $state({
  memoryEntries: [] as MemoryIndexEntry[],
  memoryLoading: false,
  memoryFetched: false, // set once an attempt has completed, success or not — guards re-fetch loops on error
  memoryError: null as string | null,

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
