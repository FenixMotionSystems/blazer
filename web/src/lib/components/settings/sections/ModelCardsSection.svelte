<script lang="ts">
  import { copyFor } from '$lib/i18n';
  import { app, confirmModal } from '$lib/stores/app.svelte';
  import {
    conn,
    fetchLoraAdapters,
    removeModelCard,
    saveModelCard,
  } from '$lib/stores/connection.svelte';
  import { selectableProviders } from '$lib/providerEnabled';
  import {
    baseModelOptions,
    cardRequest,
    cardRows,
    emptyCardForm,
    formFromCard,
    loraRows,
    type CardForm,
    type CardRow,
    type LoraRow,
  } from '$lib/settings/modelCards';
  import Dropdown from '$lib/components/ui/Dropdown.svelte';

  const copy = $derived(copyFor(app.locale));
  const providers = $derived(
    selectableProviders(conn.backend?.providers).filter((entry) => entry.configured !== false),
  );
  const rows = $derived(cardRows(providers));
  const bases = $derived(baseModelOptions(providers));

  let form = $state<CardForm | null>(null);
  /** `null` when nobody could say which ones are loaded. */
  let loras = $state<LoraRow[] | null>(null);
  let busy = $state(false);
  let message = $state('');
  let tone = $state<'ok' | 'error'>('ok');

  // The answer for the model picked before must not land on the one picked after.
  let ticket = 0;

  async function askLoras(target: CardForm) {
    const mine = ++ticket;
    loras = null;
    const provider = providers.find((entry) => entry.id === target.providerId);
    // Only a server of this house loads LoRAs; a cloud one is not asked.
    if (!provider || provider.source === 'cloud') return;
    const adapters = await fetchLoraAdapters(target.providerId).catch(() => null);
    if (mine !== ticket || adapters === null) return;
    loras = loraRows(adapters, target.loras);
  }

  function open(next: CardForm) {
    form = next;
    message = '';
    void askLoras(next);
  }

  function edit(row: CardRow) {
    const provider = providers.find((entry) => entry.id === row.providerId);
    if (provider) open(formFromCard(row.providerId, row.id, provider));
  }

  function pickModel(value: string) {
    const base = bases.find((option) => option.value === value);
    if (!form || !base) return;
    form.providerId = base.providerId;
    form.model = base.model;
    form.loras = [];
    void askLoras(form);
  }

  function close() {
    ticket += 1;
    form = null;
  }

  /** Runs one order to the server and says how it went. */
  async function run(order: () => Promise<void>, done: string) {
    busy = true;
    message = '';
    try {
      await order();
      message = done;
      tone = 'ok';
      close();
    } catch (error) {
      message = (error as Error).message;
      tone = 'error';
    } finally {
      busy = false;
    }
  }

  function save() {
    if (!form) return;
    const request = cardRequest(form, loras);
    if (!request.ok) {
      message = {
        name: copy.cardsNeedName,
        model: copy.cardsNeedModel,
        scale: copy.cardsBadScale,
      }[request.problem];
      tone = 'error';
      return;
    }
    void run(() => saveModelCard(request.body), copy.cardsSaved);
  }

  function remove(row: CardRow) {
    confirmModal(
      copy.cardsRemoveConfirm.replace('{name}', row.name),
      () => void run(() => removeModelCard(row.providerId, row.id), copy.cardsRemoved),
      copy.cardsRemove,
    );
  }

  // A cloud model has no LoRAs to show, and a server that has none is worth a
  // sentence only where one could have them.
  const atHome = $derived(
    providers.find((entry) => entry.id === form?.providerId)?.source !== 'cloud',
  );
  const showLoras = $derived(
    form !== null && form.providerId !== '' && (form.loras.length > 0 || (atHome && loras !== null)),
  );
</script>

<section class="card" data-model-cards>
  <div class="card-label">{copy.cardsTitle}</div>
  <div class="hint-box">{copy.cardsIntro}</div>

  {#if rows.length > 0}
    <div class="cards-list">
      {#each rows as row (row.providerId + '/' + row.id)}
        <div class="cards-row" data-model-card={row.id}>
          <div class="cards-what">
            <div class="cards-name">{row.name}</div>
            <div class="cards-model">{row.model} · {row.providerLabel}</div>
          </div>
          <button class="test-btn" type="button" disabled={busy} onclick={() => edit(row)}>
            {copy.cardsEdit}
          </button>
          <button class="btn-danger" type="button" disabled={busy} onclick={() => remove(row)}>
            {copy.cardsRemove}
          </button>
        </div>
      {/each}
    </div>
  {:else if !form}
    <div class="conn-status">{copy.cardsNone}</div>
  {/if}

  {#if form}
    <div class="cards-form">
      <div class="field">
        <span class="flabel">{copy.cardsModel}</span>
        {#if form.id}
          <div class="cards-fixed">{form.model}</div>
        {:else}
          <Dropdown
            options={bases.map(({ value, label }) => ({ value, label }))}
            value={form.model ? `${form.providerId}/${form.model}` : ''}
            placeholder={copy.cardsModelPick}
            onchange={pickModel}
          />
        {/if}
      </div>

      <div class="field">
        <label class="flabel" for="card-name">{copy.cardsName}</label>
        <input
          id="card-name"
          class="finput"
          autocomplete="off"
          bind:value={form.label}
          placeholder={copy.cardsNamePlaceholder}
        />
      </div>

      <div class="field">
        <label class="flabel" for="card-prompt">{copy.cardsPrompt}</label>
        <textarea
          id="card-prompt"
          class="finput cards-prompt"
          rows="5"
          bind:value={form.prompt}
          placeholder={copy.cardsPromptPlaceholder}
        ></textarea>
        <div class="hint-box">{copy.cardsPromptHelp}</div>
      </div>

      {#if showLoras}
        <div class="field">
          <span class="flabel">{copy.cardsLoras}</span>
          {#if loras}
            {#each loras as lora (lora.id)}
              <div class="cards-lora" data-lora={lora.id}>
                <label class="check-row">
                  <input type="checkbox" bind:checked={lora.on} />
                  <span class="cards-lora-name">{lora.name}</span>
                  {#if !lora.loaded}<span class="cards-lora-off">{copy.cardsLoraNotLoaded}</span>{/if}
                </label>
                <input
                  class="finput cards-scale"
                  type="text"
                  inputmode="decimal"
                  autocomplete="off"
                  aria-label={copy.cardsLoraScale.replace('{name}', lora.name)}
                  disabled={!lora.on}
                  bind:value={lora.scale}
                />
              </div>
            {/each}
            <div class="hint-box">{loras.length > 0 ? copy.cardsLorasHelp : copy.cardsLorasNone}</div>
          {:else}
            <div class="hint-box">{copy.cardsLorasUnknown}</div>
          {/if}
        </div>
      {/if}

      <div class="input-row">
        <button class="test-btn primary" type="button" disabled={busy} onclick={save}>
          {busy ? copy.saving : copy.cardsSave}
        </button>
        <button class="test-btn" type="button" disabled={busy} onclick={close}>{copy.cancel}</button>
      </div>
    </div>
  {:else}
    <div class="input-row">
      <button class="test-btn" type="button" disabled={busy} onclick={() => open(emptyCardForm())}>
        {copy.cardsNew}
      </button>
    </div>
  {/if}

  {#if message}
    <div class="conn-status" class:s-ok={tone === 'ok'} class:s-err={tone === 'error'} role="status">
      {message}
    </div>
  {/if}
</section>

<style>
  .cards-list { display: flex; flex-direction: column; gap: 6px; }
  .cards-row {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 8px 10px;
    border: 1px solid var(--border);
    border-radius: 8px;
    background: var(--surface-2);
  }
  .cards-what { flex: 1; min-width: 0; }
  .cards-name { font-size: 12.5px; font-weight: 600; color: var(--text); overflow-wrap: anywhere; }
  .cards-model { font-family: var(--font-mono); font-size: 10.5px; color: var(--text-3); overflow-wrap: anywhere; }
  .cards-form { display: flex; flex-direction: column; gap: 10px; margin-top: 10px; }
  .cards-fixed { font-family: var(--font-mono); font-size: 12px; color: var(--text-2); }
  .cards-prompt { resize: vertical; min-height: 90px; line-height: 1.45; }
  .cards-lora { display: flex; align-items: center; gap: 8px; margin-bottom: 6px; }
  .cards-lora .check-row {
    flex: 1;
    min-width: 0;
    display: flex;
    align-items: center;
    gap: 8px;
    font-size: 11.5px;
    color: var(--text-2);
    cursor: pointer;
  }
  .cards-lora input[type='checkbox'] { accent-color: var(--accent); }
  .cards-lora-name { font-family: var(--font-mono); overflow-wrap: anywhere; }
  .cards-lora-off { color: var(--yellow); white-space: nowrap; }
  .cards-lora input.cards-scale { width: 72px; min-width: 0; flex: none; }
</style>
