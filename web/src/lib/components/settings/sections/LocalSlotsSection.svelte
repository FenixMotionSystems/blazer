<script lang="ts">
  import { uniqueBy } from '$lib/unique';
  import { copyFor } from '$lib/i18n';
  import { app } from '$lib/stores/app.svelte';
  import {
    conn,
    fetchLocalSlotsProps,
    saveLocalSlots,
    type LocalSlotsProps,
  } from '$lib/stores/connection.svelte';
  import type { BackendProvider } from '$lib/types';
  import { declaredWindowFit } from '$lib/settings/slotProviders';

  const copy = $derived(copyFor(app.locale));

  interface Props {
    provider: BackendProvider;
  }
  const { provider }: Props = $props();

  // The provider's own fields, as the server resolved them. Absent on a server
  // older than this feature, which shows the form empty — the same thing it
  // does for a provider that reserved nothing.
  const saved = $derived({
    agentSlots: provider.agentSlots ?? [],
    auxSlot: provider.auxSlot ?? undefined,
    slotCacheToDisk: provider.slotCacheToDisk ?? false,
    slotCacheMaxGb: provider.slotCacheMaxGb ?? undefined,
  });

  let agentSlotsText = $state(saved.agentSlots.join(', '));
  let auxSlotText = $state(saved.auxSlot !== undefined ? String(saved.auxSlot) : '');
  let cacheToDisk = $state(saved.slotCacheToDisk);
  let maxGbText = $state(saved.slotCacheMaxGb !== undefined ? String(saved.slotCacheMaxGb) : '');
  let busy = $state(false);
  let message = $state('');
  let tone = $state<'idle' | 'ok' | 'error'>('idle');
  let serverProps = $state<LocalSlotsProps | null>(null);

  // The configured positions, as llama.cpp numbers them, plus who holds each
  // one right now (the server reports that in the same snapshot). The list is
  // drawn with the slot number as the key and the server stores `agentSlots`
  // verbatim, so a number written twice in `providers.json` would be two equal
  // keys: one row per slot, the first one wins.
  const live = $derived.by(() => {
    const entry = (conn.backend?.localSlots ?? []).find((row) => row.providerId === provider.id);
    if (!entry) return null;
    return { ...entry, slots: uniqueBy(entry.slots, (slot) => String(slot.slot)) };
  });

  /** Whether the window declared for the model fits in the slots the server
   *  reports. Asked here, next to the numbers it compares, so a person does not
   *  have to work it out by eye (decision 2026-12-11, 18.2). */
  const fit = $derived(
    declaredWindowFit(provider.contextSize, serverProps?.slotsNctx ?? undefined),
  );

  /** The sentence for a declared window the biggest slot cannot hold, or
   *  nothing when the two numbers have nothing to say to each other. */
  const tooBigForTheSlots = $derived(
    fit.fits
      ? ''
      : copy.localSlotsDeclaredTooBig
          .replace('{declared}', String(provider.contextSize))
          .replace('{slot}', String(fit.biggest)),
  );

  /** "0, 1" → [0, 1]; `null` when anything is not a plain non-negative number. */
  function parseSlots(text: string): number[] | null {
    const parts = text
      .split(',')
      .map((part) => part.trim())
      .filter((part) => part.length > 0);
    const slots: number[] = [];
    for (const part of parts) {
      if (!/^\d+$/.test(part)) return null;
      slots.push(Number(part));
    }
    return [...new Set(slots)];
  }

  async function save() {
    message = '';
    tone = 'idle';
    const agentSlots = parseSlots(agentSlotsText);
    if (agentSlots === null) {
      message = copy.localSlotsBadNumbers;
      tone = 'error';
      return;
    }
    const trimmedAux = auxSlotText.trim();
    let auxSlot: number | undefined;
    if (trimmedAux.length > 0) {
      if (!/^\d+$/.test(trimmedAux)) {
        message = copy.localSlotsBadNumbers;
        tone = 'error';
        return;
      }
      auxSlot = Number(trimmedAux);
    }
    if (auxSlot !== undefined && agentSlots.includes(auxSlot)) {
      message = copy.localSlotsOverlap;
      tone = 'error';
      return;
    }
    const trimmedMax = maxGbText.trim();
    const slotCacheMaxGb =
      trimmedMax.length > 0 && /^\d+$/.test(trimmedMax) ? Number(trimmedMax) : undefined;

    busy = true;
    try {
      await saveLocalSlots(provider.id, {
        agentSlots,
        auxSlot,
        slotCacheToDisk: cacheToDisk,
        slotCacheMaxGb,
      });
      message = copy.localSlotsSaved;
      tone = 'ok';
      serverProps = await fetchLocalSlotsProps(provider.id).catch(() => null);
    } catch (error) {
      message = `${copy.localSlotsSaveError}: ${error instanceof Error ? error.message : String(error)}`;
      tone = 'error';
    } finally {
      busy = false;
    }
  }

  async function askServer() {
    serverProps = await fetchLocalSlotsProps(provider.id).catch(() => ({
      providerId: provider.id,
      reachable: false,
    }));
  }

  /** Bytes a person can read: 2.8 GB, 812 MB. */
  function size(bytes: number): string {
    if (bytes >= 1_000_000_000) return `${(bytes / 1_000_000_000).toFixed(1)} GB`;
    return `${Math.round(bytes / 1_000_000)} MB`;
  }
</script>

<section class="card">
  <div class="card-label">{copy.localSlotsTitle}</div>
  <div class="hint-box">{copy.localSlotsIntro}</div>

  <div class="field">
    <label class="flabel" for={`slots-agent-${provider.id}`}>{copy.localSlotsAgent}</label>
    <input
      id={`slots-agent-${provider.id}`}
      class="finput"
      bind:value={agentSlotsText}
      placeholder="0, 1"
    />
    <div class="hint-box">{copy.localSlotsAgentHelp}</div>
  </div>

  <div class="field">
    <label class="flabel" for={`slots-aux-${provider.id}`}>{copy.localSlotsAux}</label>
    <input
      id={`slots-aux-${provider.id}`}
      class="finput"
      bind:value={auxSlotText}
      placeholder="2"
    />
    <div class="hint-box">{copy.localSlotsAuxHelp}</div>
  </div>

  <div class="field">
    <label class="check-row">
      <input type="checkbox" bind:checked={cacheToDisk} />
      {copy.localSlotsCache}
    </label>
    <div class="hint-box">{copy.localSlotsCacheHelp}</div>
  </div>

  <div class="field">
    <label class="flabel" for={`slots-max-${provider.id}`}>{copy.localSlotsMaxGb}</label>
    <input
      id={`slots-max-${provider.id}`}
      class="finput"
      bind:value={maxGbText}
      placeholder="10"
    />
    <div class="hint-box">{copy.localSlotsMaxGbHelp}</div>
  </div>

  <div class="input-row">
    <button class="test-btn primary" type="button" onclick={save} disabled={busy}>
      {copy.localSlotsSave}
    </button>
    <button class="test-btn" type="button" onclick={askServer}>
      /props
    </button>
  </div>

  {#if message}
    <div class="conn-status" class:s-ok={tone === 'ok'} class:s-err={tone === 'error'}>
      {message}
    </div>
  {/if}

  {#if serverProps}
    {#if serverProps.reachable && serverProps.totalSlots}
      <div class="hint-box">
        {copy.localSlotsServerSays.replace('{count}', String(serverProps.totalSlots))}
        {#if serverProps.slotsNctx && serverProps.slotsNctx.length > 0}
          <div class="slot-sizes">
            {#each serverProps.slotsNctx as nctx, index (index)}
              <span class="slot-size"
                >{copy.localSlotsSlotLabel.replace('{slot}', String(index))}: {nctx}</span
              >
            {/each}
          </div>
        {/if}
        {#if tooBigForTheSlots}
          <div class="conn-status s-err">{tooBigForTheSlots}</div>
        {/if}
      </div>
    {:else}
      <div class="conn-status s-err">{copy.localSlotsServerUnreachable}</div>
    {/if}
  {/if}

  {#if live}
    <div class="slot-live">
      {#each live.slots as slot (slot.slot)}
        <div class="slot-row">
          <span class="slot-name">{copy.localSlotsSlotLabel.replace('{slot}', String(slot.slot))}</span>
          <span class="slot-holder">
            {#if slot.busy}
              {copy.localSlotsWorking}
            {:else if slot.session}
              {copy.localSlotsHeldBy.replace('{session}', slot.session)}
            {:else}
              {copy.localSlotsFree}
            {/if}
          </span>
        </div>
      {/each}
      {#if live.waiting > 0}
        <div class="slot-waiting">{copy.localSlotsWaiting.replace('{count}', String(live.waiting))}</div>
      {/if}
      {#if live.cacheToDisk && live.cacheBytes > 0}
        <div class="slot-waiting">
          {copy.localSlotsCacheOnDisk.replace('{size}', size(live.cacheBytes))}
        </div>
      {/if}
    </div>
  {/if}
</section>

<style>
  .check-row {
    display: flex;
    align-items: center;
    gap: 8px;
    font-size: 11.5px;
    color: var(--text-2);
    font-weight: 500;
    cursor: pointer;
  }
  .check-row input[type="checkbox"] { accent-color: var(--accent); }
  .slot-sizes { display: flex; flex-wrap: wrap; gap: 6px; margin-top: 4px; }
  .slot-size {
    font-family: var(--font-mono);
    font-size: 10.5px;
    color: var(--text-3);
  }
  .slot-live { display: flex; flex-direction: column; gap: 4px; margin-top: 8px; }
  .slot-row { display: flex; justify-content: space-between; gap: 8px; font-size: 11.5px; }
  .slot-name { color: var(--text-2); font-weight: 600; }
  .slot-holder { color: var(--text-3); font-family: var(--font-mono); font-size: 10.5px; }
  .slot-waiting { font-size: 11px; color: var(--yellow); }
</style>
