<script lang="ts">
  import { untrack } from 'svelte';
  import { copyFor } from '$lib/i18n';
  import { app } from '$lib/stores/app.svelte';
  import { effectiveServerUrl, serverFetch } from '$lib/stores/connection.svelte';
  import {
    MODEL_KINDS,
    autoHint,
    emptyForm,
    formFromMetadata,
    manualCount,
    overrideFromForm,
    sameAsStored,
    type FormField,
    type MetaValue,
    type ModelMetadata,
    type ModelMetadataForm,
    type Tri,
  } from '$lib/settings/modelMetadata';

  let {
    providerId,
    model,
    onsaved,
  }: {
    providerId: string;
    model: string;
    /** Called after a successful save, so the caller can refresh what it shows. */
    onsaved?: () => void;
  } = $props();

  const copy = $derived(copyFor(app.locale));

  let meta = $state<ModelMetadata | null>(null);
  let form = $state<ModelMetadataForm>(emptyForm());
  let loading = $state(false);
  let saving = $state(false);
  let message = $state('');
  let messageKind = $state<'idle' | 'ok' | 'error'>('idle');

  // Which request the panel is waiting on. A slow answer for the model picked
  // before must not overwrite the form of the one picked after it.
  let loadTicket = 0;

  const parsed = $derived(overrideFromForm(form));
  const dirty = $derived(meta !== null && !sameAsStored(form, meta));
  const byHand = $derived(meta ? manualCount(meta) : 0);

  $effect(() => {
    const provider = providerId;
    const name = model.trim();
    if (!provider || !name) {
      meta = null;
      form = emptyForm();
      message = '';
      return;
    }
    // Untracked: `load` reads the connection store to build its URL, and that
    // store changes on every server probe. Tracking it reloaded the panel in
    // the background and wiped whatever the user was typing.
    untrack(() => void load(provider, name));
  });

  async function load(provider: string, name: string) {
    const ticket = ++loadTicket;
    loading = true;
    message = '';
    messageKind = 'idle';
    try {
      const query = new URLSearchParams({ providerId: provider, model: name });
      const res = await serverFetch(`${effectiveServerUrl()}/api/backend/model-metadata?${query}`);
      if (!res.ok) throw new Error(`HTTP ${res.status}`);
      const data = (await res.json()) as ModelMetadata & { error?: string };
      if (data.error) throw new Error(data.error);
      if (ticket !== loadTicket) return;
      meta = data;
      form = formFromMetadata(data);
    } catch (error) {
      if (ticket !== loadTicket) return;
      meta = null;
      form = emptyForm();
      message = (error as Error).message;
      messageKind = 'error';
    } finally {
      if (ticket === loadTicket) loading = false;
    }
  }

  async function send(override: object, done: string) {
    if (!meta) return;
    saving = true;
    message = '';
    messageKind = 'idle';
    const provider = meta.providerId;
    const name = meta.model;
    try {
      const res = await serverFetch(`${effectiveServerUrl()}/api/backend/model-metadata`, {
        method: 'POST',
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify({ providerId: provider, model: name, override }),
      });
      if (!res.ok) throw new Error(`HTTP ${res.status}`);
      const data = (await res.json()) as ModelMetadata & { error?: string };
      if (data.error) throw new Error(data.error);
      // The user may have moved to another model while this was in flight.
      if (provider === providerId && name === model.trim()) {
        meta = data;
        form = formFromMetadata(data);
        message = done;
        messageKind = 'ok';
      }
      onsaved?.();
    } catch (error) {
      message = (error as Error).message;
      messageKind = 'error';
    } finally {
      saving = false;
    }
  }

  function save() {
    if (parsed.invalid.length) return;
    void send(parsed.override, copy.modelDataSaved);
  }

  function resetAll() {
    void send({}, copy.modelDataReset);
  }

  function discard() {
    if (meta) form = formFromMetadata(meta);
    message = '';
  }

  function bad(field: FormField): boolean {
    return parsed.invalid.includes(field);
  }

  function hint(field: MetaValue<unknown> | undefined): string {
    const auto = autoHint(field, app.locale);
    if (auto.origin === 'none' || auto.value === null) return copy.modelDataNoData;
    const value =
      auto.value === 'yes' ? copy.modelDataYes : auto.value === 'no' ? copy.modelDataNo : auto.value;
    // Which catalogue entry it is goes once in the header, not on every row.
    if (auto.origin === 'catalogue') return `${value} · ${copy.modelDataFromCatalogue}`;
    return `${value} · ${copy.modelDataByDefault}`;
  }

  /** The catalogue entry this model inherits from, if any field does. */
  const catalogueEntry = $derived.by(() => {
    if (!meta) return '';
    const fields: Array<MetaValue<unknown> | undefined> = [
      meta.contextSize, meta.outputTokens, meta.inputs?.image, meta.inputs?.audio,
      meta.inputs?.video, meta.toolCall, meta.reasoning, meta.effortValues, meta.kind,
      meta.cost?.input, meta.cost?.output, meta.cost?.cacheRead, meta.cost?.cacheWrite,
    ];
    return fields.find((field) => field?.source?.kind === 'inherited')?.source.from ?? '';
  });

  const triOptions: Tri[] = ['auto', 'yes', 'no'];
  function triLabel(option: Tri): string {
    return option === 'auto' ? copy.modelDataAuto : option === 'yes' ? copy.modelDataYes : copy.modelDataNo;
  }
</script>

{#snippet number(field: 'contextSize' | 'outputTokens', label: string, source: MetaValue<unknown> | undefined)}
  <div class="md-row">
    <label class="flabel" for={`md-${field}`}>{label}</label>
    <div class="md-control">
      <input
        id={`md-${field}`}
        class="finput"
        class:md-bad={bad(field)}
        type="text"
        inputmode="numeric"
        autocomplete="off"
        bind:value={form[field]}
        placeholder={copy.modelDataAuto}
        aria-invalid={bad(field)}
      />
      <span class="md-hint" class:md-hint-bad={bad(field)}>
        {bad(field) ? copy.modelDataBadNumber : form[field].trim() ? copy.modelDataByHand : hint(source)}
      </span>
    </div>
  </div>
{/snippet}

{#snippet tri(field: 'image' | 'audio' | 'video' | 'toolCall' | 'reasoning' | 'plan', label: string, source: MetaValue<unknown> | undefined)}
  <div class="md-row">
    <span class="flabel" id={`md-${field}-label`}>{label}</span>
    <div class="md-control">
      <div class="md-seg" role="radiogroup" aria-labelledby={`md-${field}-label`}>
        {#each triOptions as option (option)}
          <button
            type="button"
            role="radio"
            aria-checked={form[field] === option}
            class="md-seg-btn"
            class:md-seg-on={form[field] === option}
            onclick={() => (form[field] = option)}
          >
            {triLabel(option)}
          </button>
        {/each}
      </div>
      <span class="md-hint">{form[field] === 'auto' ? hint(source) : copy.modelDataByHand}</span>
    </div>
  </div>
{/snippet}

{#snippet price(field: 'costInput' | 'costOutput' | 'costCacheRead' | 'costCacheWrite', label: string, source: MetaValue<unknown> | undefined)}
  <div class="md-row">
    <label class="flabel" for={`md-${field}`}>{label}</label>
    <div class="md-control">
      <input
        id={`md-${field}`}
        class="finput"
        class:md-bad={bad(field)}
        type="text"
        inputmode="decimal"
        autocomplete="off"
        bind:value={form[field]}
        placeholder={copy.modelDataAuto}
        aria-invalid={bad(field)}
      />
      <span class="md-hint" class:md-hint-bad={bad(field)}>
        {bad(field) ? copy.modelDataBadPrice : form[field].trim() ? copy.modelDataByHand : hint(source)}
      </span>
    </div>
  </div>
{/snippet}

<section class="md-panel" aria-busy={loading}>
  <header class="md-head">
    <div>
      <h4 class="md-title">{copy.modelDataTitle}</h4>
      <p class="md-sub">
        {#if !model.trim()}
          {copy.modelDataPickModel}
        {:else if loading && !meta}
          {copy.modelDataLoading}
        {:else if meta}
          <code>{meta.model}</code>
          · {byHand === 0 ? copy.modelDataAllAuto : copy.modelDataManualCount.replace('{n}', String(byHand))}
        {/if}
      </p>
    </div>
  </header>

  {#if meta}
    <p class="md-explain">
      {copy.modelDataExplain}
      {#if catalogueEntry}
        <span class="md-entry">{copy.modelDataCatalogueEntry} <code>{catalogueEntry}</code></span>
      {:else}
        <span class="md-entry">{copy.modelDataNotInCatalogue}</span>
      {/if}
    </p>

    <div class="md-group">
      <h5 class="md-group-title">{copy.modelDataGroupLimits}</h5>
      {@render number('contextSize', copy.modelDataContext, meta.contextSize)}
      {@render number('outputTokens', copy.modelDataOutput, meta.outputTokens)}
    </div>

    <div class="md-group">
      <h5 class="md-group-title">{copy.modelDataGroupInputs}</h5>
      {@render tri('image', copy.modelDataImage, meta.inputs?.image)}
      {@render tri('audio', copy.modelDataAudio, meta.inputs?.audio)}
      {@render tri('video', copy.modelDataVideo, meta.inputs?.video)}
    </div>

    <div class="md-group">
      <h5 class="md-group-title">{copy.modelDataGroupBehaviour}</h5>
      <div class="md-row">
        <label class="flabel" for="md-kind">{copy.modelDataKind}</label>
        <div class="md-control">
          <select id="md-kind" class="finput" bind:value={form.kind}>
            <option value="">{copy.modelDataAuto}</option>
            {#each MODEL_KINDS as kind (kind)}
              <option value={kind}>{kind}</option>
            {/each}
          </select>
          <span class="md-hint">{form.kind ? copy.modelDataByHand : hint(meta.kind)}</span>
        </div>
      </div>
      {@render tri('toolCall', copy.modelDataToolCall, meta.toolCall)}
      {@render tri('reasoning', copy.modelDataReasoning, meta.reasoning)}
      <div class="md-row">
        <label class="flabel" for="md-efforts">{copy.modelDataEfforts}</label>
        <div class="md-control">
          <input
            id="md-efforts"
            class="finput"
            type="text"
            autocomplete="off"
            bind:value={form.effortValues}
            placeholder={copy.modelDataAuto}
          />
          <span class="md-hint">
            {form.effortValues.trim() ? copy.modelDataEffortsHelp : hint(meta.effortValues)}
          </span>
        </div>
      </div>
    </div>

    <div class="md-group">
      <h5 class="md-group-title">{copy.modelDataGroupCost}</h5>
      {@render tri('plan', copy.modelDataPlan, meta.cost?.plan)}
      {@render price('costInput', copy.modelDataCostInput, meta.cost?.input)}
      {@render price('costOutput', copy.modelDataCostOutput, meta.cost?.output)}
      {@render price('costCacheRead', copy.modelDataCostCacheRead, meta.cost?.cacheRead)}
      {@render price('costCacheWrite', copy.modelDataCostCacheWrite, meta.cost?.cacheWrite)}
    </div>

    <div class="md-actions">
      <button
        class="test-btn"
        type="button"
        onclick={save}
        disabled={saving || !dirty || parsed.invalid.length > 0}
      >
        {saving ? copy.modelDataSaving : copy.modelDataSave}
      </button>
      <button class="preset-btn" type="button" onclick={discard} disabled={saving || !dirty}>
        {copy.modelDataDiscard}
      </button>
      <button
        class="preset-btn md-reset"
        type="button"
        onclick={resetAll}
        disabled={saving || byHand === 0}
      >
        {copy.modelDataResetAll}
      </button>
    </div>
  {/if}

  {#if message}
    <div class="conn-status" class:s-ok={messageKind === 'ok'} class:s-err={messageKind === 'error'} role="status">
      {message}
    </div>
  {/if}
</section>

<style>
  .md-panel {
    border: 1px solid var(--border);
    border-radius: var(--r);
    padding: 14px 16px;
    margin: 4px 0 14px;
    background: var(--surface);
  }
  .md-head { display: flex; justify-content: space-between; gap: 12px; }
  .md-title { margin: 0; font-size: 13.5px; font-weight: 600; color: var(--text); }
  .md-sub { margin: 3px 0 0; font-size: 12px; color: var(--text-3); }
  .md-sub code { font-family: var(--font-mono); font-size: 11.5px; color: var(--text-2); }
  .md-explain { margin: 10px 0 2px; font-size: 12px; line-height: 1.5; color: var(--text-3); max-width: 62ch; }

  .md-group { margin-top: 14px; padding-top: 12px; border-top: 1px solid var(--border); }
  .md-group-title {
    margin: 0 0 8px;
    font-size: 11px;
    font-weight: 600;
    letter-spacing: 0.04em;
    text-transform: uppercase;
    color: var(--text-3);
  }

  .md-row {
    display: grid;
    grid-template-columns: minmax(120px, 190px) minmax(0, 1fr);
    align-items: start;
    gap: 6px 14px;
    padding: 5px 0;
  }
  .md-row > :global(.flabel) { padding-top: 9px; }
  /* Control and its note share a line; the note wraps under it when narrow. */
  .md-control { display: flex; flex-wrap: wrap; align-items: center; gap: 4px 12px; min-width: 0; }
  /* Never shrinks: a number cut to four digits is worse than a note that wraps. */
  .md-control :global(.finput) { flex: 0 0 auto; width: min(200px, 100%); }
  .md-hint {
    flex: 1 1 160px;
    font-size: 11.5px;
    line-height: 1.4;
    color: var(--text-3);
    overflow-wrap: anywhere;
  }
  .md-entry { display: block; margin-top: 4px; }
  .md-entry code { font-family: var(--font-mono); font-size: 11.5px; color: var(--text-2); }
  .md-hint-bad { color: var(--red); }
  .md-control :global(.finput.md-bad) { border-color: var(--red); }

  .md-seg {
    display: inline-flex;
    align-self: flex-start;
    border: 1px solid var(--border);
    border-radius: var(--r-sm);
    overflow: hidden;
  }
  .md-seg-btn {
    min-height: var(--ctl-h-sm);
    padding: 0 12px;
    border: 0;
    border-right: 1px solid var(--border);
    background: transparent;
    color: var(--text-2);
    font: inherit;
    font-size: 12.5px;
    cursor: pointer;
  }
  .md-seg-btn:last-child { border-right: 0; }
  .md-seg-btn:hover { background: var(--surface-2); color: var(--text); }
  .md-seg-btn:focus-visible { outline: 2px solid var(--accent); outline-offset: -2px; }
  .md-seg-on, .md-seg-on:hover { background: var(--accent-soft); color: var(--text); font-weight: 600; }

  .md-actions { display: flex; flex-wrap: wrap; align-items: center; gap: 8px; margin-top: 16px; }
  .md-reset { margin-left: auto; }
  .md-panel :global(.conn-status) { margin-top: 10px; }

  @media (max-width: 560px) {
    .md-row { grid-template-columns: 1fr; gap: 4px; }
    .md-row > :global(.flabel) { padding-top: 0; }
    .md-control :global(.finput) { width: 100%; }
    .md-hint { flex-basis: 100%; }
    .md-reset { margin-left: 0; }
  }
</style>
