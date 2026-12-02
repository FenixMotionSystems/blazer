<script lang="ts">
  import { onMount } from 'svelte';
  import { copyFor } from '$lib/i18n';
  import {
    askLines,
    connectorHeading,
    increaseLines,
    jailWarning,
    stateLabel,
    type McpConnector,
  } from '$lib/connectorCard';
  import { app } from '$lib/stores/app.svelte';
  import { effectiveServerUrl, serverFetch } from '$lib/stores/connection.svelte';

  type Connector = {
    id: string;
    name: string;
    description: string;
    tools: string[];
    enabled: boolean;
    available?: boolean;
  };

  const copy = $derived(copyFor(app.locale));

  let connectors = $state<Connector[]>([]);
  /// The MCP servers that carry a card, with what they ask (§3.4 of the
  /// design). Nothing is connected here: the server reads what each one said
  /// in its handshake.
  let mcpConnectors = $state<McpConnector[]>([]);
  let loading = $state(true);
  let loadError = $state<string | null>(null);
  let busyId = $state<string | null>(null);
  let rowErrors = $state<Record<string, string>>({});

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
      mcpConnectors = Array.isArray(data?.mcp) ? data.mcp : [];
    } catch (e) {
      connectors = [];
      mcpConnectors = [];
      loadError = e instanceof Error ? e.message : String(e);
    } finally {
      loading = false;
    }
  }

  /** The box flips in the DOM as soon as it is clicked. If the server refuses,
   *  the list keeps its old value, so the box is put back by hand to match it. */
  async function toggle(connector: Connector, el: HTMLInputElement) {
    const next = el.checked;
    busyId = connector.id;
    rowErrors = { ...rowErrors, [connector.id]: '' };
    try {
      const res = await serverFetch(
        `${effectiveServerUrl()}/api/connectors/${encodeURIComponent(connector.id)}`,
        {
          method: 'PUT',
          headers: { 'content-type': 'application/json' },
          body: JSON.stringify({ enabled: next }),
        },
      );
      if (!res.ok) throw new Error(await errorFrom(res));
      const data = await res.json();
      connectors = Array.isArray(data?.connectors) ? data.connectors : connectors;
    } catch (e) {
      const detail = e instanceof Error ? e.message : String(e);
      rowErrors = { ...rowErrors, [connector.id]: `${copy.connectorsSaveError}: ${detail}` };
    } finally {
      busyId = null;
      const current = connectors.find((c) => c.id === connector.id);
      el.checked = current ? current.enabled : connector.enabled;
    }
  }

  /** The yes to what an MCP connector asks, or taking it back. The answer is
   *  the new list, so the mark and the lines move together. */
  async function toggleMcp(connector: McpConnector, el: HTMLInputElement) {
    const next = el.checked;
    busyId = connector.name;
    rowErrors = { ...rowErrors, [connector.name]: '' };
    try {
      const res = await serverFetch(
        `${effectiveServerUrl()}/api/connectors/mcp/${encodeURIComponent(connector.name)}`,
        {
          method: 'PUT',
          headers: { 'content-type': 'application/json' },
          body: JSON.stringify({ accepted: next }),
        },
      );
      if (!res.ok) throw new Error(await errorFrom(res));
      const data = await res.json();
      if (Array.isArray(data?.mcp)) mcpConnectors = data.mcp;
    } catch (e) {
      const detail = e instanceof Error ? e.message : String(e);
      rowErrors = {
        ...rowErrors,
        [connector.name]: `${copy.connectorsMcpSaveError}: ${detail}`,
      };
    } finally {
      busyId = null;
      const current = mcpConnectors.find((c) => c.name === connector.name);
      el.checked = current ? !current.parked : !connector.parked;
    }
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
      {#each connectors as connector (connector.id)}
        <li class="cx-row">
          <div class="cx-main">
            <div class="cx-name">{connector.name}</div>
            <div class="cx-desc">{(copy as Record<string, string>)[`connectorDesc_${connector.id}`] ?? connector.description}</div>
            <div class="cx-tools">{connector.tools.join(' · ')}</div>
            {#if connector.available === false}
              <div class="cx-error">{copy.connectorsUnavailable}</div>
            {/if}
            {#if rowErrors[connector.id]}
              <div class="cx-error">{rowErrors[connector.id]}</div>
            {/if}
          </div>
          <label class="cx-switch" class:busy={busyId === connector.id}>
            <!-- A switch per connector, never a form: the label above reads
                 like a username to a password manager, so the box is named
                 after its connector and every manager is told to stay out
                 (see passwordManagers.test.ts). -->
            <input
              type="checkbox"
              name={`connector-${connector.id}`}
              role="switch"
              aria-label={connector.name}
              autocomplete="off"
              data-1p-ignore="true"
              data-lpignore="true"
              data-bwignore="true"
              data-protonpass-ignore="true"
              checked={connector.enabled}
              disabled={busyId !== null || connector.available === false}
              onchange={(e) => toggle(connector, e.currentTarget)}
            />
            <span class="cx-track" aria-hidden="true"><span class="cx-knob"></span></span>
          </label>
        </li>
      {/each}
    </ul>
  {/if}

  <div class="card-label" style="margin-top:14px">{copy.connectorsMcpTitle}</div>
  <p class="hint-box" style="margin:0">{copy.connectorsMcpIntro}</p>
  {#if mcpConnectors.length === 0}
    <div class="hint-box" style="font-style:italic;color:var(--text-3)">{copy.connectorsMcpEmpty}</div>
  {:else}
    <ul class="cx-list">
      {#each mcpConnectors as connector (connector.name)}
        <li class="cx-row">
          <div class="cx-main">
            <div class="cx-name">{connectorHeading(connector, app.locale)}</div>
            <div class="cx-desc">{connector.id ?? connector.name} · {stateLabel(connector, copy as Record<string, string>)}</div>
            {#each askLines(connector, copy as Record<string, string>) as line}
              <div class="cx-tools">{line}</div>
            {/each}
            {#each increaseLines(connector, copy as Record<string, string>) as line}
              <div class="cx-error">{line}</div>
            {/each}
            {#if rowErrors[connector.name]}
              <div class="cx-error">{rowErrors[connector.name]}</div>
            {/if}
          </div>
          <label class="cx-switch" class:busy={busyId === connector.name}>
            <!-- Same rule as the connectors above: named after what it
                 switches, and kept out of every password manager. -->
            <input
              type="checkbox"
              name={`connector-mcp-${connector.name}`}
              role="switch"
              aria-label={connectorHeading(connector, app.locale)}
              autocomplete="off"
              data-1p-ignore="true"
              data-lpignore="true"
              data-bwignore="true"
              data-protonpass-ignore="true"
              checked={!connector.parked}
              disabled={busyId !== null}
              onchange={(e) => toggleMcp(connector, e.currentTarget)}
            />
          </label>
        </li>
      {/each}
    </ul>
    {#if jailWarning(mcpConnectors, copy as Record<string, string>)}
      <div class="hint-box" style="color:var(--text-3)">
        {jailWarning(mcpConnectors, copy as Record<string, string>)}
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
