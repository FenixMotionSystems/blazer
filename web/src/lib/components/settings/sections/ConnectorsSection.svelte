<script lang="ts">
  import { onMount } from 'svelte';
  import { copyFor } from '$lib/i18n';
  import {
    askLines,
    connectorHeading,
    increaseLines,
    isMcp,
    jailWarning,
    originLabel,
    stateLabel,
    type ConnectorRow,
    type McpRow,
  } from '$lib/connectorCard';
  import { app } from '$lib/stores/app.svelte';
  import { effectiveServerUrl, serverFetch } from '$lib/stores/connection.svelte';

  const copy = $derived(copyFor(app.locale));

  /// One list: Blazer's own connectors and the MCP ones, each saying where it
  /// comes from and whether it is on (lote 4 of the 01-12 design, task 2).
  let connectors = $state<ConnectorRow[]>([]);
  let loading = $state(true);
  let loadError = $state<string | null>(null);
  let busyId = $state<string | null>(null);
  let rowErrors = $state<Record<string, string>>({});

  /** The key a row is known by: its id when it is Blazer's own, its name when
   *  it is an MCP server. */
  function rowKey(connector: ConnectorRow): string {
    return isMcp(connector) ? connector.name : connector.id;
  }

  /** Reads `{ error }` from a failed answer, falling back to the status code. */
  async function errorFrom(res: Response): Promise<string> {
    const data = await res.json().catch(() => ({}));
    return data?.error ?? `HTTP ${res.status}`;
  }

  async function loadConnectors() {
    loading = true;
    loadError = null;
    try {
      const res = await serverFetch(`${effectiveServerUrl()}/api/connectors`);
      if (!res.ok) throw new Error(await errorFrom(res));
      const data = await res.json();
      connectors = Array.isArray(data?.connectors) ? data.connectors : [];
    } catch (e) {
      connectors = [];
      loadError = e instanceof Error ? e.message : String(e);
    } finally {
      loading = false;
    }
  }

  /** The box flips in the DOM as soon as it is clicked. If the server refuses,
   *  the list keeps its old value, so the box is put back by hand to match it.
   *
   *  One request for both kinds: a native connector's switch and an MCP
   *  connector's are the same `{ enabled }`, and both answer with the whole
   *  list. Turning an MCP one on is also the yes to what it asks now, which is
   *  what clears a version that asked for more. */
  async function toggle(connector: ConnectorRow, el: HTMLInputElement) {
    const next = el.checked;
    const key = rowKey(connector);
    busyId = key;
    rowErrors = { ...rowErrors, [key]: '' };
    const path = isMcp(connector)
      ? `/api/connectors/mcp/${encodeURIComponent(connector.name)}`
      : `/api/connectors/${encodeURIComponent(connector.id)}`;
    try {
      const res = await serverFetch(`${effectiveServerUrl()}${path}`, {
        method: 'PUT',
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify({ enabled: next }),
      });
      if (!res.ok) throw new Error(await errorFrom(res));
      const data = await res.json();
      connectors = Array.isArray(data?.connectors) ? data.connectors : connectors;
    } catch (e) {
      const detail = e instanceof Error ? e.message : String(e);
      const words = isMcp(connector) ? copy.connectorsMcpSaveError : copy.connectorsSaveError;
      rowErrors = { ...rowErrors, [key]: `${words}: ${detail}` };
    } finally {
      busyId = null;
      const current = connectors.find((row) => rowKey(row) === key);
      el.checked = current ? current.enabled : connector.enabled;
    }
  }

  function mcpRows(): McpRow[] {
    return connectors.filter((row): row is McpRow => isMcp(row));
  }

  onMount(loadConnectors);
</script>

<section class="card">
  <div class="card-label">{copy.connectorsTab}</div>
  <p class="hint-box" style="margin:0">{copy.connectorsIntro}</p>

  {#if loading}
    <div class="hint-box">{copy.connectorsLoading}</div>
  {:else if loadError}
    <div class="hint-box" style="color:var(--red)">{copy.connectorsLoadError}: {loadError}</div>
  {:else if connectors.length === 0}
    <div class="hint-box" style="font-style:italic;color:var(--text-3)">{copy.connectorsEmpty}</div>
  {:else}
    <ul class="cx-list">
      {#each connectors as connector (rowKey(connector))}
        <li class="cx-row">
          <div class="cx-main">
            <div class="cx-name">
              {isMcp(connector) ? connectorHeading(connector, app.locale) : connector.name}
            </div>
            <div class="cx-desc">
              {#if isMcp(connector)}
                {originLabel(connector, copy as Record<string, string>)}
                · {stateLabel(connector, copy as Record<string, string>)}
              {:else}
                {(copy as Record<string, string>)[`connectorDesc_${connector.id}`] ?? connector.description}
              {/if}
            </div>
            <div class="cx-tools">
              {#if isMcp(connector)}
                {(connector.tools ?? []).join(' · ')}
              {:else}
                {connector.tools.join(' · ')}
              {/if}
            </div>
            {#if isMcp(connector)}
              {#each askLines(connector, copy as Record<string, string>) as line}
                <div class="cx-tools">{line}</div>
              {/each}
              {#each increaseLines(connector, copy as Record<string, string>) as line}
                <div class="cx-error">{line}</div>
              {/each}
            {:else if connector.available === false}
              <div class="cx-error">{copy.connectorsUnavailable}</div>
            {/if}
            {#if rowErrors[rowKey(connector)]}
              <div class="cx-error">{rowErrors[rowKey(connector)]}</div>
            {/if}
          </div>
          <label class="cx-switch" class:busy={busyId === rowKey(connector)}>
            <!-- A switch per connector, never a form: the label above reads
                 like a username to a password manager, so the box is named
                 after its connector and every manager is told to stay out
                 (see passwordManagers.test.ts). -->
            <input
              type="checkbox"
              name={`connector-${rowKey(connector)}`}
              role="switch"
              aria-label={isMcp(connector) ? connectorHeading(connector, app.locale) : connector.name}
              autocomplete="off"
              data-1p-ignore="true"
              data-lpignore="true"
              data-bwignore="true"
              data-protonpass-ignore="true"
              checked={connector.enabled}
              disabled={busyId !== null || (!isMcp(connector) && connector.available === false)}
              onchange={(e) => toggle(connector, e.currentTarget)}
            />
            <span class="cx-track" aria-hidden="true"><span class="cx-knob"></span></span>
          </label>
        </li>
      {/each}
    </ul>
    {#if jailWarning(mcpRows(), copy as Record<string, string>)}
      <div class="hint-box" style="color:var(--text-3)">
        {jailWarning(mcpRows(), copy as Record<string, string>)}
      </div>
    {/if}
  {/if}
</section>

<style>
  .cx-list { list-style: none; margin: 4px 0 0; padding: 0; display: flex; flex-direction: column; }
  /* Rows with a hairline between them, like every other setting. */
  .cx-row {
    display: flex; align-items: center; gap: 14px;
    padding: 12px 0;
    border-bottom: 1px solid var(--border);
  }
  .cx-row:last-child { border-bottom: none; }
  .cx-main { flex: 1; min-width: 0; display: flex; flex-direction: column; gap: 3px; }
  .cx-name { font-size: 13.5px; font-weight: 600; color: var(--text); }
  .cx-desc { font-size: 12.5px; color: var(--text-2); line-height: 1.4; }
  .cx-tools { font-size: 11px; color: var(--text-3); }
  .cx-error { font-size: 12px; color: var(--red); margin-top: 2px; }

  .cx-switch { position: relative; display: inline-flex; flex-shrink: 0; cursor: pointer; }
  .cx-switch input {
    position: absolute; opacity: 0; width: 0; height: 0; margin: 0;
  }
  .cx-track {
    position: relative; width: 36px; height: 20px; border-radius: 999px;
    background: var(--border-2); transition: background 0.15s ease;
  }
  .cx-knob {
    position: absolute; top: 2px; left: 2px; width: 16px; height: 16px;
    border-radius: 50%; background: var(--text); transition: transform 0.15s ease;
  }
  .cx-switch input:checked + .cx-track { background: var(--accent); }
  .cx-switch input:checked + .cx-track .cx-knob { transform: translateX(16px); }
  .cx-switch input:focus-visible + .cx-track { outline: 2px solid var(--accent); outline-offset: 2px; }
  .cx-switch input:disabled + .cx-track { opacity: 0.5; }
  .cx-switch.busy { cursor: progress; }
</style>
