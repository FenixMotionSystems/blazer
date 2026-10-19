<script lang="ts">
  import { formatModelLabel } from '$lib/modelLabel';
  import { copyFor } from '$lib/i18n';
  import { app } from '$lib/stores/app.svelte';
  import { conn, directBaseUrl, isServerMode as isServerConnectionMode, persistConfig, probeServer, refreshBackendModels, refreshDirectModels, selectBackend, effectiveServerUrl, updateModelReasoningEffort, fetchValidEfforts } from '$lib/stores/connection.svelte';

  let { tone = 'chat' }: { tone?: 'chat' | 'coder' } = $props();

  let open = $state(false);
  let busy = $state(false);
  let filter = $state('');
  let manualModel = $state('');
  let note = $state('');
  let noteKind = $state<'idle' | 'ok' | 'error'>('idle');
  let localProviderId = $state<string | null>(null);
  let providerMenuOpen = $state(false);
  let effortMenuOpen = $state(false);
  let effortBusy = $state(false);

  const isServerMode = $derived(isServerConnectionMode(conn.config));
  const copy = $derived(copyFor(app.locale));

  const activeProvider = $derived(
    isServerMode
      ? (conn.backend?.providers.find((provider) => provider.id === (localProviderId || conn.backend?.activeProviderId)) ?? null)
      : null
  );
  const selectableProviders = $derived(
    conn.backend?.providers.filter((provider) => {
      if (provider.chatSelectable === false) return false;
      return provider.configured !== false || provider.id === conn.backend?.activeProviderId;
    }) ?? []
  );

  function providerKindLabel(value?: string): string {
    const normalized = value?.trim().toLowerCase() ?? '';
    switch (normalized) {
      case 'llamacpp': return 'llama.cpp';
      case 'lmstudio': return 'LM Studio';
      case 'ollama': return 'Ollama';
      case 'openrouter': return 'OpenRouter';
      case 'openai': return 'OpenAI';
      case 'minimax': return 'MiniMax';
      case 'openai_compat': return 'OpenAI-compatible';
      case 'anthropic_compat': return 'Anthropic-compatible';
      default: return value?.trim() || copy.serverMode;
    }
  }

  /** True when a label is just the engine/kind (openai_compat, etc.) and not a
   *  real configured name. We hide the engine kind at use-time. */
  function isGenericKindLabel(label?: string): boolean {
    const l = label?.trim().toLowerCase() ?? '';
    return l === ''
      || l === 'openai-compatible' || l === 'openai_compat' || l === 'openai compatible'
      || l === 'anthropic-compatible' || l === 'anthropic_compat' || l === 'anthropic compatible'
      || l === 'server' || l === 'server mode';
  }

  /** The provider's configured display name. Falls back to its id when the
   *  label is just the engine kind, so the user sees a real name — never
   *  "OpenAI-compatible" — during normal use. */
  function providerDisplayName(provider?: { label?: string; id?: string } | null): string {
    if (!provider) return copy.serverMode;
    if (provider.label && !isGenericKindLabel(provider.label)) return provider.label;
    return provider.id || provider.label || copy.serverMode;
  }


  const currentModel = $derived.by(() => {
    if (isServerMode) {
      return conn.backend?.activeModel
        ?? conn.caps.agentModel
        ?? copy.selectModel;
    }
    return conn.config.model?.trim() || copy.selectModel;
  });

  const providerLabel = $derived.by(() => {
    if (isServerMode) {
      if (activeProvider) return providerDisplayName(activeProvider);
      return conn.backend?.activeProviderLabel
        ?? conn.caps.providerLabel
        ?? copy.serverMode;
    }
    return conn.config.providerKind?.trim() || copy.directApi;
  });

  const endpointLabel = $derived.by(() => {
    if (isServerMode) {
      return activeProvider?.baseUrl ?? effectiveServerUrl();
    }
    return directBaseUrl() || copy.noEndpoint;
  });

  // Reasoning effort is scoped to the model actually loaded on the provider
  // (activeProvider.activeModel), not the localized "Select a model" fallback
  // `currentModel` can show — a provider like OpenRouter hosts many models
  // with wildly different effort support, so this is looked up per model.
  // Follow the model the user is picking in this modal, not the one currently
  // loaded: clicking a model and reaching for its effort otherwise showed (and
  // saved) the ACTIVE model's effort, so you had to apply, reopen the modal and
  // only then choose. Falls back to the active model before anything is picked.
  const reasoningEffortModel = $derived(
    isServerMode ? (manualModel.trim() || activeProvider?.activeModel || '') : '',
  );
  const reasoningEffortValue = $derived(
    reasoningEffortModel ? (activeProvider?.modelReasoningEfforts?.[reasoningEffortModel] ?? '') : ''
  );

  // Which effort levels the current provider/model combination actually
  // supports (e.g. MiniMax only documents "none"). `null` = unknown/loading,
  // in which case effortOptions() shows the full vocabulary so the dropdown
  // is never empty while the fetch is in flight.
  let validEfforts = $state<string[] | null>(null);
  $effect(() => {
    const providerId = activeProvider?.id;
    const model = reasoningEffortModel;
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

  const availableModels = $derived.by(() => {
    const raw = isServerMode ? (activeProvider?.models ?? []) : conn.directModels;
    return raw.filter((model, index, all) => model && all.indexOf(model) === index);
  });

  const filteredModels = $derived.by(() => {
    const query = filter.trim().toLowerCase();
    if (!query) return availableModels;
    return availableModels.filter((model) => model.toLowerCase().includes(query));
  });

  const statusTone = $derived.by(() => {
    if (busy || conn.status === 'connecting') return 'dot-busy';
    if (conn.status === 'error') return 'dot-error';
    return 'dot-ok';
  });

  function closePanel() {
    open = false;
    providerMenuOpen = false;
    effortMenuOpen = false;
    filter = '';
    note = '';
    noteKind = 'idle';
  }

  function onOverlayClick(event: MouseEvent) {
    if (event.target === event.currentTarget) closePanel();
  }

  function onDocumentKeydown(event: KeyboardEvent) {
    if (!open) return;
    if (event.key === 'Escape') closePanel();
  }

  function seedDrafts() {
    manualModel = currentModel === 'Select a model' ? '' : currentModel;
    filter = '';
    note = '';
    noteKind = 'idle';
    effortMenuOpen = false;
  }

  function effortOptions() {
    // Every level any provider can expose, weakest to strongest. The list is
    // filtered down per model below — but a level missing from here can never
    // be picked at all, which is how `xhigh` stayed invisible on GPT-5.2+.
    const all = [
      { value: '', label: copy.reasoningEffortAuto },
      { value: 'none', label: copy.reasoningEffortOff },
      { value: 'on', label: copy.reasoningEffortOn },
      { value: 'minimal', label: copy.reasoningEffortMinimal },
      { value: 'low', label: copy.reasoningEffortLow },
      { value: 'medium', label: copy.reasoningEffortMedium },
      { value: 'high', label: copy.reasoningEffortHigh },
      { value: 'xhigh', label: copy.reasoningEffortXhigh },
      { value: 'max', label: copy.reasoningEffortMax },
    ];
    const allowed = validEfforts;
    if (allowed === null) return all;
    // '' (auto/default) isn't part of the wire vocabulary the backend
    // validates against — it's a sentinel meaning "use the provider's own
    // default" — so it's always kept regardless of capability filtering.
    return all.filter((option) => option.value === '' || allowed.includes(option.value));
  }

  function effortLabel(value: string): string {
    return effortOptions().find((option) => option.value === value)?.label ?? copy.reasoningEffortAuto;
  }

  function selectModelDraft(modelId: string) {
    manualModel = modelId;
    note = '';
    noteKind = 'idle';
  }

  async function refreshModels() {
    if (busy) return;
    busy = true;
    note = '';
    noteKind = 'idle';

    try {
      if (isServerMode) {
        if (!localProviderId && !conn.backend?.activeProviderId) {
          await probeServer();
        }
        const providerId = localProviderId || conn.backend?.activeProviderId;
        if (!providerId) throw new Error('No active backend provider');
        await refreshBackendModels(providerId);
        note = `${(conn.backend?.providers.find((provider) => provider.id === providerId)?.models?.length ?? availableModels.length)} ${copy.modelsLoadedFromServer}`;
      } else {
        const models = await refreshDirectModels();
        note = `${models.length} ${copy.modelsLoadedFromDirect}`;
      }
      noteKind = 'ok';
    } catch (error) {
      note = (error as Error).message;
      noteKind = 'error';
    } finally {
      busy = false;
    }
  }

  async function openPanel() {
    open = true;
    localProviderId = conn.backend?.activeProviderId ?? null;
    seedDrafts();
    await refreshModels();
  }

  async function applyModel(modelId: string) {
    const trimmed = modelId.trim();
    if (!trimmed || busy) return;

    busy = true;
    note = '';
    noteKind = 'idle';

    try {
      if (isServerMode) {
        if (!localProviderId && !conn.backend?.activeProviderId) {
          await probeServer();
        }
        const providerId = localProviderId || conn.backend?.activeProviderId;
        if (!providerId) throw new Error('No active backend provider');
        await selectBackend(providerId, trimmed);
      } else {
        conn.config.model = trimmed;
        persistConfig();
        await probeServer();
      }

      manualModel = trimmed;
      closePanel();
    } catch (error) {
      note = (error as Error).message;
      noteKind = 'error';
    } finally {
      busy = false;
    }
  }

  async function applyReasoningEffort(value: string) {
    const providerId = localProviderId || conn.backend?.activeProviderId;
    const model = reasoningEffortModel;
    if (!providerId || !model || effortBusy) return;

    effortBusy = true;
    note = '';
    noteKind = 'idle';

    try {
      await updateModelReasoningEffort(providerId, model, value || undefined);
      const levelLabels: Record<string, string> = {
        none: copy.reasoningEffortOff,
        on: copy.reasoningEffortOn,
        minimal: copy.reasoningEffortMinimal,
        low: copy.reasoningEffortLow,
        medium: copy.reasoningEffortMedium,
        high: copy.reasoningEffortHigh,
        xhigh: copy.reasoningEffortXhigh,
        max: copy.reasoningEffortMax,
      };
      note = `${copy.reasoningEffort}: ${levelLabels[value] ?? copy.reasoningEffortAuto}`;
      noteKind = 'ok';
      effortMenuOpen = false;
    } catch (error) {
      note = (error as Error).message;
      noteKind = 'error';
    } finally {
      effortBusy = false;
    }
  }

  function toggleEffortMenu() {
    if (effortBusy || !reasoningEffortModel) return;
    effortMenuOpen = !effortMenuOpen;
    providerMenuOpen = false;
  }

  function onManualKeydown(event: KeyboardEvent) {
    if (event.key === 'Enter') {
      event.preventDefault();
      void applyModel(manualModel);
    }
  }
</script>

<svelte:document onkeydown={onDocumentKeydown} />

<div class="selector-shell">
  <button
    class="model-pill"
    class:coder-tone={tone === 'coder'}
    type="button"
    aria-haspopup="dialog"
    aria-expanded={open}
    onclick={() => void openPanel()}
  >
    <span class="status-dot" class:dot-ok={statusTone === 'dot-ok'} class:dot-busy={statusTone === 'dot-busy'} class:dot-error={statusTone === 'dot-error'}></span>
    <!-- One line, not two: the provider kicker doubled the pill's height for a
         word that never changes between clicks. It rides the tooltip now, and
         the pill stops crowding the canvas when the chat column narrows. -->
    <span class="pill-model" title="{providerLabel} · {currentModel}">{formatModelLabel(currentModel)}</span>
    <svg viewBox="0 0 16 16" fill="currentColor" class="arr">
      <path d="M7.247 11.14 2.451 5.658C1.885 5.013 2.345 4 3.204 4h9.592a1 1 0 0 1 .753 1.659l-4.796 5.48a1 1 0 0 1-1.506 0z"/>
    </svg>
  </button>

  {#if open}
    <!-- svelte-ignore a11y_click_events_have_key_events a11y_no_static_element_interactions -->
    <div class="selector-overlay" role="presentation" onclick={onOverlayClick}>
      <div class="selector-modal">
        <div class="selector-head">
          <div class="selector-title-wrap">
            <div class="selector-kicker">{tone === 'coder' ? 'blazer-remote' : 'chat core'}</div>
            <h3 class="selector-title">{copy.chooseActiveModel}</h3>
            <p class="selector-subtitle">
              {providerLabel} · {isServerMode ? copy.serverManagedRouting : copy.directProviderMode}
            </p>
          </div>
          <button class="close-btn" type="button" onclick={closePanel}>×</button>
        </div>

        <div class="selector-meta">
          {#if isServerMode && selectableProviders.length > 1}
            <div
              class="meta-chip is-clickable"
              role="button"
              tabindex="0"
              onclick={() => { providerMenuOpen = !providerMenuOpen; effortMenuOpen = false; }}
              onkeydown={(event) => {
                if (event.key === 'Enter' || event.key === ' ') {
                  event.preventDefault();
                  providerMenuOpen = !providerMenuOpen;
                  effortMenuOpen = false;
                }
              }}
            >
              <span class="meta-k">Provider</span>
              <div class="meta-v-wrap">
                <span class="meta-v" title={activeProvider?.baseUrl}>
                  <span class="meta-name">{providerDisplayName(activeProvider)}</span>
                  <span class="meta-endpoint">{activeProvider?.baseUrl}</span>
                </span>
                <svg viewBox="0 0 16 16" fill="currentColor" class="meta-arr" class:is-open={providerMenuOpen}>
                  <path d="M7.247 11.14 2.451 5.658C1.885 5.013 2.345 4 3.204 4h9.592a1 1 0 0 1 .753 1.659l-4.796 5.48a1 1 0 0 1-1.506 0z"/>
                </svg>
              </div>

              {#if providerMenuOpen}
                <div class="provider-dropdown">
                  {#each selectableProviders as provider (provider.id)}
                    <button
                      class="provider-option"
                      class:is-active={provider.id === (localProviderId || conn.backend?.activeProviderId)}
                      type="button"
                      onclick={(e) => {
                        e.stopPropagation();
                        localProviderId = provider.id;
                        providerMenuOpen = false;
                        effortMenuOpen = false;
                        // Re-seed the draft to THIS provider's own active model —
                        // otherwise a model staged (single-click, not yet applied)
                        // while browsing a different provider survives the tab
                        // switch, and hitting Aplicar sends it to the WRONG
                        // provider's selectBackend call, which persists it into
                        // that provider's model list unconditionally.
                        manualModel = provider.activeModel?.trim() || '';
                        filter = '';
                        void refreshModels();
                      }}
                    >
                      <div class="provider-option-label">{providerDisplayName(provider)}</div>
                      <div class="provider-option-url">{provider.baseUrl}</div>
                    </button>
                  {/each}
                </div>
              {/if}
            </div>
          {:else}
            <div class="meta-chip">
              <span class="meta-k">Endpoint</span>
              <span class="meta-v" title={endpointLabel}>{endpointLabel}</span>
            </div>
          {/if}
          <div class="meta-chip">
            <span class="meta-k">{copy.current}</span>
            <span class="meta-v" title={currentModel}>{formatModelLabel(currentModel)}</span>
          </div>
          <div class="meta-chip">
            <span class="meta-k">{copy.models}</span>
            <span class="meta-v">{availableModels.length}</span>
          </div>
        </div>

        <div class="effort-row" class:is-visible={!!reasoningEffortModel}>
          <div class="effort-copy">
            <span class="effort-label">{copy.reasoningEffort}</span>
            <span class="effort-hint" title={copy.reasoningEffortHint}>{copy.reasoningEffortHint}</span>
          </div>
          <div class="effort-select-wrap">
            <button
              class="effort-select"
              class:is-open={effortMenuOpen}
              type="button"
              disabled={effortBusy || !reasoningEffortModel}
              aria-haspopup="listbox"
              aria-expanded={effortMenuOpen}
              onclick={toggleEffortMenu}
            >
              <span>{effortLabel(reasoningEffortValue)}</span>
            </button>
            <svg viewBox="0 0 16 16" fill="currentColor" class="effort-select-arr">
              <path d="M7.247 11.14 2.451 5.658C1.885 5.013 2.345 4 3.204 4h9.592a1 1 0 0 1 .753 1.659l-4.796 5.48a1 1 0 0 1-1.506 0z"/>
            </svg>
            {#if effortMenuOpen}
              <div class="effort-dropdown" role="listbox">
                {#each effortOptions() as option (option.value)}
                  <button
                    class="effort-option"
                    class:is-active={option.value === reasoningEffortValue}
                    type="button"
                    role="option"
                    aria-selected={option.value === reasoningEffortValue}
                    onclick={() => void applyReasoningEffort(option.value)}
                  >
                    {option.label}
                  </button>
                {/each}
              </div>
            {/if}
          </div>
        </div>

        <div class="selector-toolbar">
          <input
            class="selector-search"
            bind:value={filter}
            placeholder={copy.filterModels}
            spellcheck="false"
          />
          <button class="refresh-btn" type="button" onclick={() => void refreshModels()} disabled={busy}>
            {busy ? copy.refreshing : copy.refresh}
          </button>
        </div>

        <div class="selector-list">
          {#if filteredModels.length > 0}
            {#each filteredModels as model}
              <button
                class="model-option"
                class:is-active={model === currentModel}
                class:is-selected={model === manualModel && model !== currentModel}
                type="button"
                onclick={() => selectModelDraft(model)}
                ondblclick={() => void applyModel(model)}
                disabled={busy}
                title={model}
              >
                <span class="model-option-name">{formatModelLabel(model)}</span>
                {#if model === currentModel}
                  <span class="model-option-badge">Active</span>
                {:else if model === manualModel}
                  <span class="model-option-badge is-draft">Selected</span>
                {/if}
              </button>
            {/each}
          {:else if availableModels.length > 0}
            <div class="empty-state">{copy.noModelsMatch}</div>
          {:else}
            <div class="empty-state">{copy.noModelsLoaded}</div>
          {/if}
        </div>

        <div class="manual-row">
          <label class="manual-label" for="manual-model-input">{copy.exactModelId}</label>
          <div class="manual-controls">
            <input
              id="manual-model-input"
              class="manual-input"
              bind:value={manualModel}
              placeholder="google/gemma-4-26b-a4b-it:free"
              spellcheck="false"
              onkeydown={onManualKeydown}
            />
            <button class="apply-btn" type="button" onclick={() => void applyModel(manualModel)} disabled={busy || !manualModel.trim()}>
              {copy.apply}
            </button>
          </div>
        </div>

        <div
          class="selector-note"
          class:is-visible={!!note}
          class:note-ok={noteKind === 'ok'}
          class:note-error={noteKind === 'error'}
        >
          {note}
        </div>
      </div>
    </div>
  {/if}
</div>

<style>
.selector-shell { position: relative; }

.model-pill {
  display: inline-flex;
  align-items: center;
  gap: 7px;
  min-width: 0;
  max-width: 190px;
  padding: 4px 9px 4px 10px;
  border-radius: 999px;
  border: 1px solid var(--border);
  background: var(--bg);
  color: var(--text);
  cursor: pointer;
  transition: all 0.2s ease;
  font-family: inherit;
}

.model-pill:hover {
  border-color: color-mix(in srgb, var(--accent) 30%, transparent);
  background: var(--surface-2);
}

.model-pill.coder-tone {
  background: color-mix(in srgb, var(--accent) 5%, transparent);
  border-color: color-mix(in srgb, var(--accent) 20%, transparent);
}
.model-pill.coder-tone:hover {
  background: color-mix(in srgb, var(--accent) 10%, transparent);
  border-color: color-mix(in srgb, var(--accent) 35%, transparent);
}

.status-dot {
  width: 6px;
  height: 6px;
  border-radius: 999px;
  flex-shrink: 0;
}

.status-dot.dot-ok {
  background: var(--green);
  box-shadow: 0 0 14px rgba(74, 222, 128, 0.55);
}

.status-dot.dot-busy {
  background: var(--yellow);
  box-shadow: 0 0 14px rgba(251, 191, 36, 0.42);
}

.status-dot.dot-error {
  background: var(--red);
  box-shadow: 0 0 14px rgba(248, 113, 113, 0.42);
}

.pill-model {
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  color: var(--text);
  font-size: 12px;
  font-weight: 600;
  line-height: 1.4;
}

.arr {
  width: 9px;
  height: 9px;
  color: var(--text-3);
  flex-shrink: 0;
}

.selector-overlay {
  position: fixed;
  inset: 0;
  z-index: 9999;
  background: rgba(12, 12, 15, 0.7);
  backdrop-filter: blur(8px);
  display: flex;
  align-items: center;
  justify-content: center;
  padding: 24px;
}

.selector-modal {
  width: min(680px, calc(100vw - 32px));
  max-height: min(85vh, 720px);
  display: flex;
  flex-direction: column;
  gap: 16px;
  padding: 24px;
  border-radius: 20px;
  border: 1px solid var(--border);
  background: var(--surface);
  box-shadow: 0 24px 80px rgba(0,0,0,0.6), inset 0 1px 0 rgba(255,255,255,0.05);
  animation: scale-pop 0.25s cubic-bezier(0.16, 1, 0.3, 1);
}

.selector-head {
  display: flex;
  gap: 16px;
  align-items: flex-start;
  justify-content: space-between;
}

.selector-kicker {
  font-size: 11px;
  letter-spacing: 0.12em;
  text-transform: uppercase;
  color: color-mix(in srgb, var(--accent) 70%, var(--text-3) 30%);
  margin-bottom: 6px;
}

.selector-title {
  font-size: 22px;
  line-height: 1.05;
  color: var(--text);
  margin-bottom: 5px;
}

.selector-subtitle {
  color: var(--text-2);
  font-size: 13px;
  line-height: 1.5;
}

.close-btn {
  width: 34px;
  height: 34px;
  border-radius: 12px;
  border: 1px solid var(--border);
  background: rgba(255,255,255,0.02);
  color: var(--text-2);
  font-size: 22px;
  line-height: 1;
  cursor: pointer;
  flex-shrink: 0;
}

.close-btn:hover { background: var(--surface-2); color: var(--text); }

.selector-meta {
  display: grid;
  grid-template-columns: repeat(3, minmax(0, 1fr));
  gap: 12px;
}

.meta-chip {
  min-width: 0;
  padding: 12px 13px;
  border-radius: 16px;
  border: 1px solid var(--border);
  background: rgba(255,255,255,0.02);
}

.meta-k {
  display: block;
  font-size: 10px;
  text-transform: uppercase;
  letter-spacing: 0.1em;
  color: var(--text-3);
  margin-bottom: 6px;
}

.meta-v {
  display: block;
  color: var(--text);
  font-size: 12.5px;
  line-height: 1.4;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}

.meta-name {
  display: block;
  color: var(--text);
  font-size: 12.5px;
  font-weight: 600;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}

.meta-endpoint {
  display: block;
  color: var(--text-3);
  font-size: 10.5px;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}

.meta-chip.is-clickable {
  width: 100%;
  cursor: pointer;
  position: relative;
  color: inherit;
  font: inherit;
  text-align: left;
  transition: all 0.2s ease;
}

.meta-chip.is-clickable:hover {
  background: rgba(255, 255, 255, 0.05);
  border-color: color-mix(in srgb, var(--accent) 30%, transparent);
}

.meta-v-wrap {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  min-width: 0;
}

.meta-arr {
  width: 10px;
  height: 10px;
  color: var(--text-3);
  transition: transform 0.2s ease;
}

.meta-arr.is-open {
  transform: rotate(180deg);
}

.provider-dropdown {
  position: absolute;
  top: calc(100% + 8px);
  left: 0;
  right: 0;
  z-index: 100;
  background: var(--surface);
  border: 1px solid var(--border);
  border-radius: 14px;
  padding: 6px;
  box-shadow: 0 10px 30px rgba(0,0,0,0.5);
  animation: slide-up 0.2s ease;
}

.provider-option {
  width: 100%;
  display: flex;
  flex-direction: column;
  align-items: flex-start;
  padding: 8px 12px;
  border-radius: 10px;
  border: 1px solid transparent;
  background: transparent;
  color: var(--text);
  text-align: left;
  cursor: pointer;
  font: inherit;
  gap: 2px;
}

.provider-option:hover {
  background: rgba(255, 255, 255, 0.03);
}

.provider-option.is-active {
  background: color-mix(in srgb, var(--accent) 10%, transparent);
  border-color: color-mix(in srgb, var(--accent) 20%, transparent);
}

.provider-option-label {
  font-size: 13px;
  font-weight: 600;
}

.provider-option-url {
  font-size: 11px;
  color: var(--text-3);
  word-break: break-all;
}

@keyframes slide-up {
  from { opacity: 0; transform: translateY(4px); }
  to { opacity: 1; transform: translateY(0); }
}

.effort-row {
  /* Always mounted (never behind an {#if}) so it reserves a stable height —
     same reasoning as .selector-note below: this only becomes populated
     once activeProvider.activeModel resolves (sync mode/first paint can
     lag that by a beat), and toggling it in/out of the DOM previously
     grew the modal after open, recentering it via the overlay's flex
     centering and shifting rows out from under an in-flight click. */
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 14px;
  padding: 11px 13px;
  border-radius: 16px;
  border: 1px solid transparent;
  background: transparent;
  visibility: hidden;
}

.effort-row.is-visible {
  visibility: visible;
  border-color: var(--border);
  background: rgba(255,255,255,0.02);
}

.effort-copy {
  display: flex;
  flex-direction: column;
  gap: 2px;
  min-width: 0;
}

.effort-label {
  font-size: 10px;
  text-transform: uppercase;
  letter-spacing: 0.1em;
  color: var(--text-3);
}

.effort-hint {
  font-size: 11px;
  color: var(--text-2);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.effort-select-wrap {
  position: relative;
  flex-shrink: 0;
  min-width: 152px;
}

.effort-select {
  width: 100%;
  display: flex;
  align-items: center;
  justify-content: space-between;
  border-radius: 12px;
  border: 1px solid var(--border);
  background: color-mix(in srgb, var(--surface-2) 88%, black 12%);
  color: var(--text);
  padding: 8px 30px 8px 12px;
  font: inherit;
  font-weight: 600;
  font-size: 12.5px;
  cursor: pointer;
  text-align: left;
}

.effort-select:focus,
.effort-select.is-open {
  outline: none;
  border-color: color-mix(in srgb, var(--accent) 54%, var(--border) 46%);
  box-shadow: 0 0 0 3px color-mix(in srgb, var(--accent) 11%, transparent);
}

.effort-select:disabled {
  opacity: 0.55;
  cursor: not-allowed;
}

.effort-select-arr {
  position: absolute;
  right: 11px;
  top: 50%;
  transform: translateY(-50%);
  width: 9px;
  height: 9px;
  color: var(--text-3);
  pointer-events: none;
}

.effort-select.is-open + .effort-select-arr {
  transform: translateY(-50%) rotate(180deg);
}

.effort-dropdown {
  position: absolute;
  top: calc(100% + 8px);
  right: 0;
  z-index: 120;
  min-width: 100%;
  padding: 6px;
  border: 1px solid var(--border);
  border-radius: 14px;
  background: var(--surface);
  box-shadow: 0 10px 30px rgba(0,0,0,0.5);
  animation: slide-up 0.2s ease;
}

.effort-option {
  width: 100%;
  display: flex;
  align-items: center;
  min-height: 34px;
  padding: 8px 10px;
  border-radius: 10px;
  border: 1px solid transparent;
  background: transparent;
  color: var(--text);
  font: inherit;
  font-size: 12.5px;
  font-weight: 600;
  text-align: left;
  cursor: pointer;
  white-space: nowrap;
}

.effort-option:hover {
  background: rgba(255,255,255,0.03);
}

.effort-option.is-active {
  background: color-mix(in srgb, var(--accent) 10%, transparent);
  border-color: color-mix(in srgb, var(--accent) 22%, transparent);
  color: color-mix(in srgb, var(--accent) 74%, white 26%);
}

.selector-toolbar {
  display: flex;
  gap: 10px;
}

.selector-search,
.manual-input {
  width: 100%;
  min-width: 0;
  border-radius: 14px;
  border: 1px solid var(--border);
  background: color-mix(in srgb, var(--surface-2) 88%, black 12%);
  color: var(--text);
  padding: 11px 13px;
  font: inherit;
}

.selector-search::placeholder,
.manual-input::placeholder {
  color: var(--text-3);
}

.selector-search:focus,
.manual-input:focus {
  outline: none;
  border-color: color-mix(in srgb, var(--accent) 54%, var(--border) 46%);
  box-shadow: 0 0 0 3px color-mix(in srgb, var(--accent) 11%, transparent);
}

.refresh-btn,
.apply-btn {
  border: 1px solid color-mix(in srgb, var(--accent) 32%, var(--border) 68%);
  background: linear-gradient(180deg, color-mix(in srgb, var(--accent) 14%, transparent), color-mix(in srgb, var(--accent) 6%, transparent));
  color: var(--text);
  border-radius: 14px;
  padding: 0 14px;
  font: inherit;
  font-weight: 600;
  cursor: pointer;
  white-space: nowrap;
}

.refresh-btn:disabled,
.apply-btn:disabled {
  opacity: 0.55;
  cursor: not-allowed;
}

.selector-list {
  min-height: 220px;
  max-height: 42vh;
  overflow: auto;
  padding: 4px;
  border-radius: 18px;
  border: 1px solid var(--border);
  background:
    linear-gradient(180deg, rgba(255,255,255,0.02), transparent),
    color-mix(in srgb, var(--surface-2) 82%, black 18%);
}

.model-option {
  width: 100%;
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 14px;
  padding: 12px 14px;
  border-radius: 14px;
  border: 1px solid transparent;
  background: transparent;
  color: var(--text);
  text-align: left;
  cursor: pointer;
  font: inherit;
}

.model-option:hover {
  background: rgba(255,255,255,0.03);
  border-color: var(--border);
}

.model-option.is-active {
  background: linear-gradient(180deg, color-mix(in srgb, var(--accent) 18%, transparent), color-mix(in srgb, var(--accent) 8%, transparent));
  border-color: color-mix(in srgb, var(--accent) 32%, transparent);
}

.model-option.is-selected {
  background: rgba(255,255,255,0.035);
  border-color: color-mix(in srgb, var(--accent) 34%, var(--border) 66%);
}

.model-option-name {
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.model-option-badge {
  flex-shrink: 0;
  padding: 4px 8px;
  border-radius: 999px;
  background: color-mix(in srgb, var(--accent) 16%, transparent);
  color: color-mix(in srgb, var(--accent) 72%, white 28%);
  font-size: 11px;
  font-weight: 700;
}

.model-option-badge.is-draft {
  background: rgba(255,255,255,0.06);
  color: var(--text-2);
}

.empty-state {
  min-height: 220px;
  display: flex;
  align-items: center;
  justify-content: center;
  text-align: center;
  color: var(--text-2);
  padding: 18px;
}

.manual-row {
  display: flex;
  flex-direction: column;
  gap: 9px;
}

.manual-label {
  font-size: 11px;
  text-transform: uppercase;
  letter-spacing: 0.1em;
  color: var(--text-3);
}

.manual-controls {
  display: flex;
  gap: 10px;
}

.selector-note {
  /* Always in the layout (never conditionally mounted) so it reserves a
     stable min-height. Otherwise its appearance/disappearance changes the
     modal's total height, and since the overlay centers the modal via flex,
     that recenters the whole thing right as `busy` flips back to false and
     the model buttons re-enable — shifting rows out from under a click that
     was already in flight. */
  min-height: 20px;
  box-sizing: border-box;
  display: flex;
  align-items: center;
  justify-content: center;
  border-radius: 14px;
  border: 1px solid transparent;
  padding: 10px 12px;
  color: var(--text-2);
  background: transparent;
  visibility: hidden;
  text-align: center;
}

.selector-note.is-visible {
  visibility: visible;
  border-color: var(--border);
  background: rgba(255,255,255,0.02);
}

.selector-note.note-ok {
  border-color: rgba(74, 222, 128, 0.26);
  color: color-mix(in srgb, var(--green) 65%, white 35%);
  background: rgba(74, 222, 128, 0.08);
}

.selector-note.note-error {
  display: block;
  text-align: left;
  border-color: rgba(248, 113, 113, 0.26);
  color: color-mix(in srgb, var(--red) 72%, white 28%);
  background: rgba(248, 113, 113, 0.08);
  /* Surface raw upstream errors (HTML pages, long 451 bodies, …) readably. */
  white-space: pre-wrap;
  word-break: break-word;
  max-height: 180px;
  overflow: auto;
  font-size: 12px;
  line-height: 1.45;
  font-family: var(--mono, ui-monospace, monospace);
}

@media (max-width: 840px) {
  .selector-overlay { padding: 14px; }
  .selector-modal { width: 100%; padding: 14px; border-radius: 18px; }
  .selector-title { font-size: 18px; }
  /* Dense, not stacked. Making these full-width one per row avoided cramped
     columns and cost something worse: three tall cards filled the screen and
     pushed the model list — the only interactive thing here — below the fold.
     Provider, current model and count are reference; the list is the task. */
  .selector-meta { grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 8px; }
  .meta-chip { padding: 7px 9px; border-radius: 12px; }
  .meta-k { font-size: 10px; }
  .meta-v { font-size: 12px; }
  /* The count is the least useful of the three on a phone; let it share a row
     rather than claim one. */
  .selector-meta > :global(*:last-child) { grid-column: span 2; }
  .selector-toolbar,
  .manual-controls { flex-direction: column; }
  .refresh-btn,
  .apply-btn { min-height: 42px; }
  .pill-model { max-width: 48vw; }
  .effort-row { flex-direction: column; align-items: stretch; }
  .effort-select-wrap,
  .effort-select { width: 100%; }
  .effort-dropdown { left: 0; right: 0; }
}
</style>
