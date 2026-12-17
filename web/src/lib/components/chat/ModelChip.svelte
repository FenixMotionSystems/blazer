<script lang="ts">
  import { tick } from 'svelte';
  import { copyFor } from '$lib/i18n';
  import { app } from '$lib/stores/app.svelte';
  import { conn, isServerMode as isServerConnectionMode, fetchValidEfforts } from '$lib/stores/connection.svelte';
  import { applyModelSelection, applyEffortSelection, openModelModal } from '$lib/stores/modelSelection.svelte';
  import { selectedPair } from '$lib/stores/sessionModel.svelte';
  import { modelPrefs } from '$lib/stores/modelFavorites.svelte';
  import { menuModels, sameModel } from '$lib/modelFavorites';
  import { modelName } from '$lib/settings/modelCards';
  import { activeModelMissing } from '$lib/modelCatalog';
  import { effortOptions, effortLabelOf, modelRefFor, refsForMode, serverEffortLadder, storedEffort } from '$lib/modelSelection';
  import ModelSelector from '$lib/components/ModelSelector.svelte';
  import { selectableProviders } from '$lib/providerEnabled';

  const copy = $derived(copyFor(app.locale));
  const isServerMode = $derived(isServerConnectionMode(conn.config));

  /** Which menu is open: the model list or the reasoning levels. Two buttons,
   *  two plain dropdowns — not one card mixing both. */
  let open = $state<'model' | 'effort' | null>(null);
  let busy = $state(false);
  let errorNote = $state('');
  let validEfforts = $state<string[] | null>(null);
  let root: HTMLDivElement | undefined = $state();
  let chipBtn: HTMLButtonElement | undefined = $state();
  let effortBtn: HTMLButtonElement | undefined = $state();

  const chipPair = $derived(selectedPair(app.activeChatId));
  const activeProvider = $derived(
    isServerMode
      ? (conn.backend?.providers.find(
          (p) => p.id === (chipPair?.providerId ?? conn.backend?.activeProviderId),
        ) ?? null)
      : null,
  );
  const activeModel = $derived(
    isServerMode
      ? (chipPair?.model ?? conn.caps.agentModel ?? '')
      : (conn.config.model?.trim() ?? ''),
  );
  // Igual que ModelSelector: el esfuerzo solo existe en modo server y es por modelo.
  const effortModel = $derived(
    isServerMode ? (activeModel || activeProvider?.activeModel || '') : '',
  );
  const effortValue = $derived(storedEffort(activeProvider?.modelReasoningEfforts, effortModel));
  const activeRef = $derived(modelRefFor(isServerMode, activeProvider?.id, activeModel));
  /** The saved pair the endpoint says it does not serve (06-12). The chip is
   *  the one thing always on screen: it is where the warning has to be, not
   *  only inside the picker. */
  const ghost = $derived(activeProvider ? activeModelMissing(activeProvider) : null);
  const ghostNote = $derived(
    ghost
      ? copy.servedModelMissing
          .replace('{model}', ghost.active)
          .replace('{served}', ghost.served.slice(0, 3).join(', ') || '—')
      : '',
  );

  /** The providers that are on (lote 163): the chip's short menu is a picker
   *  too, and a starred model whose provider was switched off cannot be
   *  applied — the server no longer routes there. */
  const enabledProviderIds = $derived(
    new Set(selectableProviders(conn.backend?.providers).map((provider) => provider.id)),
  );
  const menu = $derived.by(() => {
    const m = menuModels(refsForMode(isServerMode, modelPrefs.favorites), refsForMode(isServerMode, modelPrefs.recents));
    const usable = (provider: string) => !isServerMode || enabledProviderIds.has(provider);
    const items = m.items.filter((ref) => usable(ref.provider));
    // Nothing starred and nothing used yet: at least list the model in use,
    // so the menu is never just an empty box.
    if (items.length === 0 && activeRef && usable(activeRef.provider)) {
      return { kind: 'recents' as const, items: [activeRef] };
    }
    return { kind: m.kind, items };
  });
  const levels = $derived(effortOptions(copy, validEfforts));

  const statusClass = $derived(
    busy || conn.status === 'connecting' ? 'dot-busy' : conn.status === 'error' ? 'dot-error' : 'dot-ok',
  );

  $effect(() => {
    const provider = activeProvider;
    const providerId = provider?.id;
    const model = effortModel;
    if (!providerId || !model) {
      validEfforts = null;
      return;
    }
    // The ladder the server already announced, the same one the TUI paints;
    // the endpoint only for a server that says nothing about this pair.
    const announced = serverEffortLadder(provider, model);
    if (announced) {
      validEfforts = announced;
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
    const was = open;
    open = null;
    errorNote = '';
    if (returnFocus) void tick().then(() => (was === 'effort' ? effortBtn : chipBtn)?.focus());
  }

  async function toggle(which: 'model' | 'effort') {
    if (open === which) return close();
    open = which;
    errorNote = '';
    await tick();
    root?.querySelector<HTMLElement>('.pop [aria-checked="true"], .pop [role="menuitemradio"]')?.focus();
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
      close(true);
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
    class="chip chip-model"
    type="button"
    aria-haspopup="menu"
    aria-expanded={open === 'model'}
    title={activeModel}
    onclick={() => void toggle('model')}
  >
    <span class="dot {statusClass}"></span>
    {#if ghost}
      <span class="ghost-mark" title={ghostNote} aria-label={ghostNote}>!</span>
    {/if}
    <span class="nm">{modelName(conn.backend?.providers, activeProvider?.id, activeModel) || copy.selectModel}</span>
    <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true"><path d="M6 9l6 6 6-6"/></svg>
  </button>
  {#if effortModel}
    <button
      bind:this={effortBtn}
      class="chip chip-effort"
      type="button"
      aria-haspopup="menu"
      aria-expanded={open === 'effort'}
      title={copy.reasoningEffort}
      onclick={() => void toggle('effort')}
    >
      <span class="nm">{effortLabelOf(copy, effortValue)}</span>
      <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true"><path d="M6 9l6 6 6-6"/></svg>
    </button>
  {/if}

  {#if open === 'model'}
    <div class="pop" role="menu" aria-label={copy.models}>
      <div class="sec">{menu.kind === 'favorites' ? 'Favoritos' : 'Recientes'}</div>
      {#if menu.items.length === 0}
        <div class="empty">Marca modelos con la estrella en «Todos los modelos…» para tenerlos aquí.</div>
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
          <span class="name">{modelName(conn.backend?.providers, ref.provider, ref.model)}</span>
          {#if isServerMode}<span class="side">{ref.provider}</span>{/if}
        </button>
      {/each}
      {#if errorNote}<div class="err" role="alert">{errorNote}</div>{/if}
      <button class="all" type="button" role="menuitem" onclick={openAll}>Todos los modelos…</button>
    </div>
  {:else if open === 'effort'}
    <div class="pop pop-effort" role="menu" aria-label={copy.reasoningEffort}>
      <div class="sec">{copy.reasoningEffort}</div>
      {#each levels as level (level.value)}
        <button
          class="opt"
          type="button"
          role="menuitemradio"
          aria-checked={level.value === effortValue}
          disabled={busy}
          onclick={() => void pickEffort(level.value)}
        >
          <span class="check">{level.value === effortValue ? '✓' : ''}</span>
          <span class="name">{level.label}</span>
        </button>
      {/each}
      {#if errorNote}<div class="err" role="alert">{errorNote}</div>{/if}
    </div>
  {/if}
</div>

<!-- El modal es el de siempre; solo lo abre el chip (modelUi.modalOpen). -->
<ModelSelector tone="chat" showPill={false} />

<style>
.model-chip { position: relative; display: flex; align-items: center; gap: 2px; min-width: 0; }
.chip {
  display: flex; align-items: center; gap: 6px;
  min-height: 34px; max-width: 220px; min-width: 0;
  padding: 7px 12px; border: 0; border-radius: 999px;
  background: transparent; color: var(--text);
  font: inherit; font-size: 13px; white-space: nowrap; cursor: pointer;
}
.chip:hover, .chip[aria-expanded="true"] { background: var(--surface-2); }
.chip:focus-visible, .opt:focus-visible, .all:focus-visible { outline: 2px solid var(--accent); outline-offset: -2px; }
.chip .nm { overflow: hidden; text-overflow: ellipsis; }
.chip-effort { color: var(--text-2); padding-left: 10px; padding-right: 10px; }
.chip svg { width: 12px; height: 12px; flex: none; }
.dot { width: 6px; height: 6px; border-radius: 999px; flex: none; }
.dot-ok { background: var(--green); }
.dot-busy { background: var(--yellow); }
.dot-error { background: var(--red); }
/* El modelo guardado que el servidor ya no sirve: una marca pequeña y su
   explicación en el `title`, sin abrir nada. */
.ghost-mark {
  display: grid; place-items: center;
  width: 14px; height: 14px; flex: none;
  border-radius: 50%;
  font-size: 10px; font-weight: 700; line-height: 1;
  color: var(--warn, #d08b2c);
  border: 1px solid currentColor;
}

.pop {
  position: absolute; right: 0; bottom: calc(100% + 8px);
  width: 340px; max-width: calc(100vw - 32px);
  padding: 8px; z-index: 30;
  background: var(--surface); border: 1px solid var(--border);
  border-radius: var(--r); box-shadow: 0 12px 40px rgba(0,0,0,0.35);
  animation: chip-pop .16s ease-out;
}
@keyframes chip-pop { from { opacity: 0; translate: 0 4px; } }
.sec { font-size: 11px; letter-spacing: .07em; text-transform: uppercase; color: var(--text-3); padding: 8px 10px 4px; }
.empty { font-size: 12px; color: var(--text-3); padding: 6px 10px 10px; }
.opt {
  width: 100%; display: flex; align-items: center; gap: 10px;
  padding: 8px 10px; border: 0; border-radius: var(--r-sm);
  background: transparent; color: var(--text); text-align: left; font: inherit; font-size: 14px; cursor: pointer;
}
.opt:hover { background: var(--surface-2); }
.opt .check { width: 14px; color: var(--accent); font-size: 13px; flex: none; }
.opt .name { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.opt .side { font-size: 12px; color: var(--text-3); white-space: nowrap; }
.pop-effort { width: 220px; }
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
