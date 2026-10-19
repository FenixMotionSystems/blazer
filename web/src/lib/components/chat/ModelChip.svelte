<script lang="ts">
  import { tick } from 'svelte';
  import { copyFor } from '$lib/i18n';
  import { app } from '$lib/stores/app.svelte';
  import { conn, isServerMode as isServerConnectionMode, fetchValidEfforts } from '$lib/stores/connection.svelte';
  import { applyModelSelection, applyEffortSelection, openModelModal } from '$lib/stores/modelSelection.svelte';
  import { modelPrefs } from '$lib/stores/modelFavorites.svelte';
  import { menuModels, sameModel } from '$lib/modelFavorites';
  import { formatModelLabel } from '$lib/modelLabel';
  import { effortOptions, effortLabelOf, modelRefFor, refsForMode, storedEffort } from '$lib/modelSelection';
  import ModelSelector from '$lib/components/ModelSelector.svelte';

  const copy = $derived(copyFor(app.locale));
  const isServerMode = $derived(isServerConnectionMode(conn.config));

  let open = $state(false);
  let busy = $state(false);
  let errorNote = $state('');
  let validEfforts = $state<string[] | null>(null);
  let root: HTMLDivElement | undefined = $state();
  let chipBtn: HTMLButtonElement | undefined = $state();

  const activeProvider = $derived(
    isServerMode ? (conn.backend?.providers.find((p) => p.id === conn.backend?.activeProviderId) ?? null) : null,
  );
  const activeModel = $derived(
    isServerMode
      ? (conn.backend?.activeModel ?? conn.caps.agentModel ?? '')
      : (conn.config.model?.trim() ?? ''),
  );
  // Igual que ModelSelector: el esfuerzo solo existe en modo server y es por modelo.
  const effortModel = $derived(isServerMode ? (activeProvider?.activeModel || activeModel) : '');
  const effortValue = $derived(storedEffort(activeProvider?.modelReasoningEfforts, effortModel));
  const activeRef = $derived(modelRefFor(isServerMode, activeProvider?.id, activeModel));

  const menu = $derived(
    menuModels(refsForMode(isServerMode, modelPrefs.favorites), refsForMode(isServerMode, modelPrefs.recents)),
  );
  const levels = $derived(effortOptions(copy, validEfforts));

  const statusClass = $derived(
    busy || conn.status === 'connecting' ? 'dot-busy' : conn.status === 'error' ? 'dot-error' : 'dot-ok',
  );

  $effect(() => {
    const providerId = activeProvider?.id;
    const model = effortModel;
    if (!providerId || !model) {
      validEfforts = null;
      return;
    }
    let cancelled = false;
    fetchValidEfforts(providerId, model).then((list) => {
      if (!cancelled) validEfforts = list;
    });
    return () => {
      cancelled = true;
    };
  });

  function close(returnFocus = false) {
    open = false;
    errorNote = '';
    if (returnFocus) void tick().then(() => chipBtn?.focus());
  }

  async function toggle() {
    if (open) return close();
    open = true;
    errorNote = '';
    await tick();
    root?.querySelector<HTMLElement>('[role="menuitemradio"]')?.focus();
  }

  async function pick(provider: string, model: string) {
    if (busy) return;
    busy = true;
    errorNote = '';
    try {
      await applyModelSelection(model, provider);
      close(true);
    } catch (error) {
      errorNote = (error as Error).message;
    } finally {
      busy = false;
    }
  }

  async function pickEffort(value: string) {
    const providerId = activeProvider?.id;
    if (!providerId || !effortModel || busy) return;
    busy = true;
    errorNote = '';
    try {
      await applyEffortSelection(providerId, effortModel, value);
    } catch (error) {
      errorNote = (error as Error).message;
    } finally {
      busy = false;
    }
  }

  function openAll() {
    close();
    openModelModal();
  }

  function onDocumentKeydown(event: KeyboardEvent) {
    if (open && event.key === 'Escape') {
      event.stopPropagation();
      close(true);
    }
  }

  function onDocumentPointerDown(event: PointerEvent) {
    if (open && root && !root.contains(event.target as Node)) close();
  }
</script>

<svelte:document onkeydown={onDocumentKeydown} onpointerdown={onDocumentPointerDown} />

<div class="model-chip" bind:this={root}>
  <button
    bind:this={chipBtn}
    class="chip"
    type="button"
    aria-haspopup="menu"
    aria-expanded={open}
    title={activeModel}
    onclick={() => void toggle()}
  >
    <span class="dot {statusClass}"></span>
    <span class="nm">{formatModelLabel(activeModel) || copy.selectModel}</span>
    {#if effortModel}<span class="eff">· {effortLabelOf(copy, effortValue)}</span>{/if}
    <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true"><path d="M6 9l6 6 6-6"/></svg>
  </button>

  {#if open}
    <div class="pop" role="menu" aria-label={copy.models}>
      <div class="sec">{menu.kind === 'favorites' ? 'Favoritos' : 'Recientes'}</div>
      {#if menu.items.length === 0}
        <div class="empty">Aún no hay favoritos. Márcalos con la estrella en «Todos los modelos…».</div>
      {/if}
      {#each menu.items as ref (ref.provider + '\u0000' + ref.model)}
        {@const active = activeRef ? sameModel(activeRef, ref) : false}
        <button
          class="opt"
          type="button"
          role="menuitemradio"
          aria-checked={active}
          disabled={busy}
          title={ref.model}
          onclick={() => void pick(ref.provider, ref.model)}
        >
          <span class="check">{active ? '✓' : ''}</span>
          <span class="name">{formatModelLabel(ref.model)}</span>
          {#if isServerMode}<span class="side">{ref.provider}</span>{/if}
        </button>
      {/each}

      {#if effortModel}
        <div class="effort">
          <span class="lbl">{copy.reasoningEffort} · {formatModelLabel(effortModel)}</span>
          <div class="seg" role="group" aria-label={copy.reasoningEffort}>
            {#each levels as level (level.value)}
              <button
                type="button"
                aria-pressed={level.value === effortValue}
                disabled={busy}
                onclick={() => void pickEffort(level.value)}
              >{level.label}</button>
            {/each}
          </div>
        </div>
      {/if}

      {#if errorNote}<div class="err" role="alert">{errorNote}</div>{/if}

      <button class="all" type="button" role="menuitem" onclick={openAll}>Todos los modelos…</button>
    </div>
  {/if}
</div>

<!-- El modal es el de siempre; solo lo abre el chip (modelUi.modalOpen). -->
<ModelSelector tone="chat" showPill={false} />

<style>
.model-chip { position: relative; }
.chip {
  display: flex; align-items: center; gap: 6px;
  min-height: 34px; max-width: 240px; min-width: 0;
  padding: 7px 12px; border: 0; border-radius: 999px;
  background: transparent; color: var(--text);
  font: inherit; font-size: 13px; white-space: nowrap; cursor: pointer;
}
.chip:hover, .chip[aria-expanded="true"] { background: var(--surface-2); }
.chip:focus-visible, .opt:focus-visible, .seg button:focus-visible, .all:focus-visible { outline: 2px solid var(--accent); outline-offset: -2px; }
.chip .nm { overflow: hidden; text-overflow: ellipsis; }
.chip .eff { color: var(--text-3); }
.chip svg { width: 12px; height: 12px; flex: none; }
.dot { width: 6px; height: 6px; border-radius: 999px; flex: none; }
.dot-ok { background: var(--green); }
.dot-busy { background: var(--yellow); }
.dot-error { background: var(--red); }

.pop {
  position: absolute; right: 0; bottom: calc(100% + 8px);
  width: 340px; max-width: calc(100vw - 32px);
  padding: 8px; z-index: 30;
  background: var(--surface); border: 1px solid var(--border);
  border-radius: 16px; box-shadow: 0 12px 40px rgba(0,0,0,0.35);
  animation: chip-pop .16s ease-out;
}
@keyframes chip-pop { from { opacity: 0; translate: 0 4px; } }
.sec { font-size: 11px; letter-spacing: .07em; text-transform: uppercase; color: var(--text-3); padding: 8px 10px 4px; }
.empty { font-size: 12px; color: var(--text-3); padding: 6px 10px 10px; }
.opt {
  width: 100%; display: flex; align-items: center; gap: 10px;
  padding: 8px 10px; border: 0; border-radius: 10px;
  background: transparent; color: var(--text); text-align: left; font: inherit; font-size: 14px; cursor: pointer;
}
.opt:hover { background: var(--surface-2); }
.opt .check { width: 14px; color: var(--accent); font-size: 13px; flex: none; }
.opt .name { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.opt .side { font-size: 12px; color: var(--text-3); white-space: nowrap; }
.effort { border-top: 1px solid var(--border); margin-top: 4px; padding: 10px 10px 6px; display: flex; flex-direction: column; gap: 8px; }
.lbl { font-size: 12px; color: var(--text-2); }
.seg { display: flex; flex-wrap: wrap; gap: 4px; background: var(--bg); border-radius: 10px; padding: 3px; }
.seg button {
  flex: 1; min-height: 32px; padding: 7px 8px; border: 0; border-radius: 8px;
  background: transparent; color: var(--text-2); font: inherit; font-size: 13px; white-space: nowrap; cursor: pointer;
}
.seg button[aria-pressed="true"] { background: color-mix(in srgb, var(--accent) 18%, transparent); color: var(--text); }
.err { font-size: 12px; color: var(--red); padding: 6px 10px; }
.all {
  width: 100%; text-align: left; border: 0; border-top: 1px solid var(--border);
  background: transparent; color: var(--accent); padding: 11px 10px;
  font: inherit; font-size: 14px; border-radius: 0 0 10px 10px; cursor: pointer;
}
.all:hover { background: var(--surface-2); }

@media (max-width: 640px) {
  .pop {
    position: fixed; left: 0; right: 0; bottom: 0; width: auto; max-width: none;
    border-radius: 18px 18px 0 0; padding-bottom: calc(10px + env(safe-area-inset-bottom, 0px));
  }
}
</style>
