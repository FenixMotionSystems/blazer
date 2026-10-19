<script lang="ts">
  import { copyFor } from '$lib/i18n';
  import { app } from '$lib/stores/app.svelte';
  import { conn, serverFetch, effectiveServerUrl } from '$lib/stores/connection.svelte';
  import Dropdown from '$lib/components/ui/Dropdown.svelte';

  let {
    provider = $bindable(''),
    workload = '',
    value = $bindable(''),
    candidateModels = [],
  }: {
    provider: string;
    workload: string;
    value: string;
    candidateModels: Array<{ id: string; vision?: boolean; context?: number }>;
  } = $props();

  const CUSTOM = '__custom__';
  const copy = $derived(copyFor(app.locale));
  const visionOnly = $derived(workload === 'vision');

  let liveModels = $state<string[]>([]);
  let liveLoading = $state(false);
  let liveError = $state('');
  let source = $state<'catalog' | 'live' | 'manual'>('catalog');
  let showCustom = $state(false);

  const catalogModels = $derived(
    visionOnly
      ? candidateModels.filter((m) => m.vision === true)
      : candidateModels
  );

  const displayModels = $derived(
    catalogModels.length > 0 ? catalogModels.map((m) => m.id) : liveModels
  );

  const effectiveSource = $derived(
    catalogModels.length > 0 ? 'catalog' : liveModels.length > 0 ? 'live' : 'manual'
  );

  const selectValue = $derived(
    showCustom ? CUSTOM : displayModels.includes(value) ? value : CUSTOM
  );

  $effect(() => {
    if (provider && catalogModels.length === 0) {
      fetchLiveModels();
    }
  });

  $effect(() => {
    source = effectiveSource;
    if (effectiveSource !== 'manual') {
      showCustom = false;
    }
  });

  async function fetchLiveModels() {
    if (!provider) return;
    liveLoading = true;
    liveError = '';
    try {
      // Same-origin aware: empty serverUrl means "the server that served the
      // web", not localhost — go through effectiveServerUrl, not the raw field.
      const base = effectiveServerUrl();
      const res = await serverFetch(`${base}/api/providers/${encodeURIComponent(provider)}/models`);
      const data = await res.json();
      liveModels = data.models ?? [];
      if (data.error) liveError = data.error;
    } catch (e) {
      liveModels = [];
      liveError = (e as Error).message;
    } finally {
      liveLoading = false;
    }
  }

  function onSelectChange(v: string) {
    if (v === CUSTOM) {
      showCustom = true;
      value = '';
    } else {
      showCustom = false;
      value = v;
    }
  }

  function modelContext(modelId: string): number | undefined {
    return candidateModels.find((m) => m.id === modelId)?.context;
  }
</script>

<div class="mp-wrap">
  {#if displayModels.length > 0 && !showCustom}
    <div class="select-wrap">
      <Dropdown
        options={[
          ...displayModels.map(model => ({
            value: model,
            label: modelContext(model) ? `${model} (${(modelContext(model)! / 1000).toFixed(0)}k)` : model
          })),
          { value: CUSTOM, label: copy.custom }
        ]}
        value={selectValue}
        onchange={onSelectChange}
      />
    </div>
  {:else}
    <input
      class="finput"
      bind:value
      placeholder={copy.modelIdPlaceholder}
    />
  {/if}

  {#if liveLoading}
    <span class="mp-badge mp-badge-loading">live</span>
  {:else}
    <span class="mp-badge" class:mp-catalog={source === 'catalog'} class:mp-live={source === 'live'} class:mp-manual={source === 'manual'}>
      {source}
    </span>
  {/if}

  {#if showCustom}
    <button
      class="mp-cancel"
      type="button"
      onclick={() => { showCustom = false; if (displayModels.length > 0) value = displayModels[0]; }}
    >
      ✕
    </button>
  {/if}
</div>

{#if liveError}
  <div class="mp-error">{liveError}</div>
{/if}

<style>
  .mp-wrap {
    display: flex;
    align-items: center;
    gap: 6px;
    flex: 1;
    min-width: 0;
  }
  .mp-wrap :global(.select-wrap),
  .mp-wrap :global(.finput) {
    flex: 1;
    min-width: 0;
  }
  .mp-badge {
    flex-shrink: 0;
    font-size: 9.5px;
    padding: 2px 5px;
    border-radius: 4px;
    background: var(--surface-2);
    color: var(--text-3);
    text-transform: uppercase;
    letter-spacing: 0.3px;
    font-weight: 600;
  }
  .mp-catalog { color: var(--accent); background: color-mix(in srgb, var(--accent) 10%, transparent); }
  .mp-live { color: #4ade80; background: rgba(74, 222, 128, 0.1); }
  .mp-manual { color: var(--text-3); }
  .mp-loading { opacity: 0.5; }
  .mp-cancel {
    flex-shrink: 0;
    background: none;
    border: none;
    color: var(--text-3);
    cursor: pointer;
    font-size: 12px;
    padding: 2px 4px;
  }
  .mp-cancel:hover { color: var(--text); }
  .mp-error {
    font-size: 10.5px;
    color: var(--text-3);
    opacity: 0.7;
    margin-top: 2px;
  }
</style>
