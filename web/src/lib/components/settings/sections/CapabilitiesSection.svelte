<script lang="ts">
  import { copyFor } from '$lib/i18n';
  import { app } from '$lib/stores/app.svelte';
  import { conn, isServerMode as isServerConnectionMode, serverFetch, effectiveServerUrl } from '$lib/stores/connection.svelte';
  import type { ServerCapabilities } from '$lib/types';
  import {
    buildWorkloadRows,
    summariseWorkloads,
    type WorkloadRow,
  } from '$lib/workloadHealth';

  const copy = $derived(copyFor(app.locale));
  const isServerMode = $derived(isServerConnectionMode(conn.config));

  const CAPS: { key: keyof ServerCapabilities; label: string }[] = [
    { key: 'chat',       label: 'Chat'          },
    { key: 'fim',        label: 'Autocomplete'  },
    { key: 'vision',     label: 'Vision'        },
    { key: 'webSearch',  label: 'Web search'    },
    { key: 'oracleCall', label: 'OracleCall'    },
  ];

  // Per-workload health. The data has existed since /api/diagnostics landed;
  // nothing read it, which meant a route could be down and still look fine —
  // the exact silence that endpoint was built to break.
  let workloads = $state<WorkloadRow[]>([]);
  let workloadsError = $state<string | null>(null);

  async function loadDiagnostics() {
    try {
      const res = await serverFetch('/api/diagnostics');
      if (!res.ok) throw new Error(`HTTP ${res.status}`);
      workloads = buildWorkloadRows(await res.json());
      workloadsError = null;
    } catch (e) {
      workloads = [];
      workloadsError = String(e);
    }
  }

  $effect(() => {
    if (isServerMode) loadDiagnostics();
  });

  let exaKey = $state('');
  let exaConfigured = $state(false);
  let exaSaving = $state(false);

  async function loadExaStatus() {
    const base = effectiveServerUrl();
    if (!base) return;
    try {
      const res = await serverFetch(`${base}/api/tools/exa-key`);
      if (res.ok) exaConfigured = (await res.json()).configured ?? false;
    } catch { /* ignore */ }
  }

  async function saveExaKey() {
    if (!exaKey.trim()) return;
    const base = effectiveServerUrl();
    if (!base) return;
    exaSaving = true;
    try {
      const res = await serverFetch(`${base}/api/tools/exa-key`, {
        method: 'PUT',
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify({ apiKey: exaKey.trim() }),
      });
      const body = await res.json();
      exaConfigured = body.configured ?? false;
      exaKey = '';
    } finally {
      exaSaving = false;
    }
  }

  async function clearExaKey() {
    const base = effectiveServerUrl();
    if (!base) return;
    try {
      const res = await serverFetch(`${base}/api/tools/exa-key`, { method: 'DELETE' });
      if (res.ok) exaConfigured = (await res.json()).configured ?? false;
    } catch { /* ignore */ }
  }

  $effect(() => {
    if (isServerMode) loadExaStatus();
  });
</script>

<section class="card">
  <div class="card-label">{copy.serverCaps}</div>
  <div class="caps-grid">
    {#each CAPS as c}
      {@const available = conn.caps[c.key] as boolean}
      <div class="cap-item" class:cap-on={available} class:cap-off={!available}>
        <span class="cap-dot"></span>
        {c.label}
      </div>
    {/each}
  </div>
  {#if conn.caps.agentModel !== '—'}
    <div class="model-row">
      <span class="model-k">Agent</span>
      <span class="model-v">{conn.caps.agentModel}</span>
    </div>
  {/if}
  {#if conn.caps.fimModel}
    <div class="model-row">
      <span class="model-k">FIM</span>
      <span class="model-v">{conn.caps.fimModel}</span>
    </div>
  {/if}
  {#if conn.caps.visionModel}
    <div class="model-row">
      <span class="model-k">Vision</span>
      <span class="model-v">{conn.caps.visionModel}</span>
    </div>
  {/if}
  {#if conn.caps.oracleCall && conn.caps.oracleModel}
    <div class="model-row">
      <span class="model-k">Oracle</span>
      <span class="model-v">{conn.caps.oracleModel}</span>
    </div>
  {/if}
  {#if conn.caps.titleModel}
    <div class="model-row">
      <span class="model-k">Title</span>
      <span class="model-v">{conn.caps.titleModel}</span>
    </div>
  {/if}
  {#if conn.caps.ocrModel}
    <div class="model-row">
      <span class="model-k">OCR</span>
      <span class="model-v">{conn.caps.ocrModel}</span>
    </div>
  {/if}
</section>

{#if isServerMode && conn.backend}
  <section class="card">
    <div class="card-label">{copy.webSearchCap}</div>
    <p class="hint-box" style="margin:0">
      {copy.exaHint}
    </p>
    <div class="field">
      <label class="flabel" for="exa-api-key">{copy.apiKeyLabel}</label>
      <div class="input-row">
        <input
          id="exa-api-key"
          class="finput"
          type="password"
          bind:value={exaKey}
          placeholder="exa-…"
        />
        <button
          class="test-btn"
          onclick={saveExaKey}
          disabled={exaSaving || !exaKey.trim()}
        >
          {exaSaving ? '…' : copy.save}
        </button>
        <button
          class="btn-danger"
          type="button"
          onclick={clearExaKey}
          disabled={!exaConfigured}
        >
          {copy.clear}
        </button>
      </div>
    </div>
    <div class="conn-status" class:s-ok={exaConfigured} class:s-err={!exaConfigured}>
      {exaConfigured
        ? copy.configured
        : copy.notConfigured}
    </div>
  </section>
{/if}

{#if isServerMode}
  <section class="card">
    <div class="card-label">Rutas especializadas</div>
    {#if workloadsError}
      <p class="hint-box" style="margin:0">No se pudo leer el diagnóstico: {workloadsError}</p>
    {:else if workloads.length === 0}
      <p class="hint-box" style="margin:0">Sin datos de diagnóstico.</p>
    {:else}
      <p class="hint-box" style="margin:0">{summariseWorkloads(workloads)}</p>
      <ul class="wl-list">
        {#each workloads as row (row.key)}
          <li class="wl" class:bad={row.needsAttention} class:off={row.status === 'notConfigured'}>
            <span class="wl-dot" aria-hidden="true"></span>
            <span class="wl-name">{row.label}</span>
            <span class="wl-detail">{row.detail}</span>
          </li>
        {/each}
      </ul>
    {/if}
  </section>
{/if}

<style>
  .wl-list { list-style: none; margin: 8px 0 0; padding: 0; display: flex; flex-direction: column; gap: 2px; }
  .wl {
    display: flex; align-items: center; gap: 8px;
    padding: 6px 8px; border-radius: var(--r-sm); font-size: 12px;
  }
  .wl-dot {
    width: 7px; height: 7px; border-radius: 50%; flex-shrink: 0;
    background: var(--green);
  }
  /* A route nobody configured is a choice, so it reads as neutral; a configured
     one that cannot serve is a fault, and has to look like one. */
  .wl.off .wl-dot { background: var(--text-3); }
  .wl.bad .wl-dot { background: var(--red); }
  .wl.bad { background: rgba(248, 113, 113, 0.06); }
  .wl-name { color: var(--text); min-width: 92px; }
  .wl-detail { color: var(--text-3); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .wl.bad .wl-detail { color: var(--red); }

  .wl > * { min-width: 0; }
</style>
