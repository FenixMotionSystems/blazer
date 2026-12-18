<script lang="ts">
  import { copyFor } from '$lib/i18n';
  import SecretInput from '../SecretInput.svelte';
  import { app } from '$lib/stores/app.svelte';
  import { conn, isServerMode as isServerConnectionMode, serverFetch, effectiveServerUrl } from '$lib/stores/connection.svelte';
  import type { ServerCapabilities } from '$lib/types';
  import { uniqueBy } from '$lib/unique';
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
      workloads = uniqueBy(buildWorkloadRows(await res.json()), (row) => row.key);
      workloadsError = null;
    } catch (e) {
      workloads = [];
      workloadsError = String(e);
    }
  }

  $effect(() => {
    if (isServerMode) loadDiagnostics();
  });

  /** The chain, in the order the server will spend it. The order is part of
   *  the answer, not decoration: it is what says which free allowance goes
   *  first and which is held in reserve. */
  let searchProviders = $state<
    { id: string; configured: boolean; tiers: string[]; tier: string | null }[]
  >([]);
  let keyDrafts = $state<Record<string, string>>({});
  let savingProvider = $state<string | null>(null);

  const KEY_HINTS: Record<string, string> = {
    exa: 'exa-…',
    parallel: 'parallel-…',
    tavily: 'tvly-…',
  };

  /** Entries the server sent that this screen cannot show. They are counted
   *  and said in words below, instead of taking the whole section down. */
  let skippedProviders = $state(0);

  async function loadSearchProviders() {
    const base = effectiveServerUrl();
    if (!base) return;
    try {
      const res = await serverFetch(`${base}/api/tools/search-keys`);
      if (res.ok) {
        const listed = (await res.json()).providers;
        const rows = Array.isArray(listed) ? listed : [];
        // A row without a usable id cannot be keyed, labelled or saved: it is
        // counted rather than breaking the keyed each below.
        const usable = rows.filter(
          (row) => row && typeof row === 'object' && typeof row.id === 'string' && row.id.trim(),
        );
        skippedProviders = rows.length - usable.length;
        // One row per provider: the screen keys each one by its id, and the
        // chain is configuration — a repeated id is one provider. Flags and
        // tiers are read defensively: a weird datum costs that row its detail,
        // not the section its life.
        searchProviders = uniqueBy(usable, (row) => row.id).map((row) => ({
          id: row.id,
          configured: row.configured === true,
          tiers: Array.isArray(row.tiers)
            ? row.tiers.filter((tier: unknown) => typeof tier === 'string')
            : [],
          tier: typeof row.tier === 'string' ? row.tier : null,
        }));
      }
    } catch { /* ignore */ }
  }

  async function saveSearchKey(id: string) {
    const draft = (keyDrafts[id] ?? '').trim();
    const base = effectiveServerUrl();
    if (!draft || !base) return;
    savingProvider = id;
    try {
      const res = await serverFetch(`${base}/api/tools/search-key/${id}`, {
        method: 'PUT',
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify({ apiKey: draft }),
      });
      const body = await res.json();
      if (!body.error) {
        keyDrafts[id] = '';
        await loadSearchProviders();
      }
    } finally {
      savingProvider = null;
    }
  }

  /** The tier is money, not taste — Parallel's turbo is a fifth the price of
   *  advanced — so it is a visible choice rather than a constant in the code. */
  async function setSearchTier(id: string, tier: string) {
    const base = effectiveServerUrl();
    if (!base) return;
    try {
      const res = await serverFetch(`${base}/api/tools/search-tier/${id}`, {
        method: 'PUT',
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify({ tier }),
      });
      if (res.ok) await loadSearchProviders();
    } catch { /* ignore */ }
  }

  async function clearSearchKey(id: string) {
    const base = effectiveServerUrl();
    if (!base) return;
    try {
      const res = await serverFetch(`${base}/api/tools/search-key/${id}`, { method: 'DELETE' });
      if (res.ok) await loadSearchProviders();
    } catch { /* ignore */ }
  }

  $effect(() => {
    if (isServerMode) loadSearchProviders();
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
      {copy.searchChainHint}
    </p>
    {#each searchProviders as provider, index (provider.id)}
      <div class="field">
        <label class="flabel" for="search-key-{provider.id}">
          <span class="chain-pos">{index + 1}</span>
          {provider.id}
        </label>
        <div class="input-row">
          <!-- A search API key, not a login: the provider id in the label above
               is enough for a password manager to offer to save it. -->
          <!-- A function binding, not bind:value={keyDrafts[provider.id]}: a
               plain binding throws props_invalid_value while the draft is still
               undefined (SecretInput's value has a fallback), and that error
               took the whole section down (lot 249). -->
          <SecretInput
            id="search-key-{provider.id}"
            bind:value={() => keyDrafts[provider.id] ?? '', (v) => (keyDrafts[provider.id] = v)}
            placeholder={KEY_HINTS[provider.id] ?? '…'}
          />
          <button
            class="test-btn"
            onclick={() => saveSearchKey(provider.id)}
            disabled={savingProvider === provider.id || !(keyDrafts[provider.id] ?? '').trim()}
          >
            {savingProvider === provider.id ? '…' : copy.save}
          </button>
          <button
            class="btn-danger"
            type="button"
            onclick={() => clearSearchKey(provider.id)}
            disabled={!provider.configured}
          >
            {copy.clear}
          </button>
        </div>
        <div class="tier-row">
          <div class="conn-status" class:s-ok={provider.configured} class:s-err={!provider.configured}>
            {provider.configured ? copy.configured : copy.notConfigured}
          </div>
          {#if provider.tiers?.length}
            <label class="tier-label" for="search-tier-{provider.id}">{copy.searchTier}</label>
            <select
              id="search-tier-{provider.id}"
              class="finput tier-select"
              value={provider.tier ?? ''}
              onchange={(e) => setSearchTier(provider.id, e.currentTarget.value)}
            >
              <option value="">{copy.searchTierDefault}</option>
              {#each provider.tiers as tier}
                <option value={tier}>{tier}</option>
              {/each}
            </select>
          {/if}
        </div>
      </div>
    {/each}
    {#if skippedProviders > 0}
      <p class="hint-box" style="margin:8px 0 0">
        {copy.capabilitiesSearchSkipped.replace('{n}', String(skippedProviders))}
      </p>
    {/if}
  </section>
{/if}

{#if isServerMode}
  <section class="card">
    <div class="card-label">{copy.capabilitiesRoutes}</div>
    {#if workloadsError}
      <p class="hint-box" style="margin:0">{copy.capabilitiesDiagnosticsError.replace('{error}', String(workloadsError))}</p>
    {:else if workloads.length === 0}
      <p class="hint-box" style="margin:0">{copy.capabilitiesNoDiagnostics}</p>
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
  .chain-pos {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    min-width: 18px;
    height: 18px;
    margin-right: 6px;
    border-radius: 50%;
    background: var(--surface-2);
    color: var(--text-3);
    font-size: 10px;
    font-weight: 700;
  }
  .field .input-row > * { min-width: 0; }
  .tier-row {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
  }
  .tier-row > * { min-width: 0; }
  .tier-label { font-size: 11px; color: var(--text-3); }
  .tier-select { width: auto; padding: 4px 8px; font-size: 11.5px; }
</style>
