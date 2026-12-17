<script lang="ts">
  import { portal } from '$lib/actions/portal';
  import { edgeFade } from '$lib/actions/edgeFade';
  import { formatModelLabel } from '$lib/modelLabel';
  import { modelName } from '$lib/settings/modelCards';
  import { copyFor } from '$lib/i18n';
  import { app } from '$lib/stores/app.svelte';
  import { conn, directBaseUrl, isServerMode as isServerConnectionMode, probeServer, refreshBackendModels, refreshDirectModels, effectiveServerUrl, fetchValidEfforts } from '$lib/stores/connection.svelte';
  import { applyModelSelection, applyEffortSelection, modelUi } from '$lib/stores/modelSelection.svelte';
  import { selectedPair } from '$lib/stores/sessionModel.svelte';
  import { modelPrefs, toggleFavoriteModel } from '$lib/stores/modelFavorites.svelte';
  import { isFavorite } from '$lib/modelFavorites';
  import { activeModelMissing, CAPABILITY_LABELS, buildRow, chatModelRows, favoriteRows, filterRows, formatContext, formatPrice, visibleModelRows, type ProviderModelData } from '$lib/modelCatalog';
  import { createModelPicker, IDLE_PICKER_STATE, type PickerState, type RefreshTarget } from '$lib/modelPicker';
  import { effortOptions as buildEffortOptions, effortLabel as buildEffortLabel, effortLabelOf, reasoningModelFor, seedManualModel, serverEffortLadder, storedEffort, modelRefFor, DIRECT_PROVIDER_REF, refsForMode } from '$lib/modelSelection';
  import { uniqueBy } from '$lib/unique';
  import SectionBoundary from '$lib/components/ui/SectionBoundary.svelte';
  import { selectableProviders } from '$lib/providerEnabled';

  // `showPill=false`: el modal vive aquí pero lo abre el chip del cuadro (modelUi.modalOpen).
  let { tone = 'chat', showPill = true }: { tone?: 'chat' | 'coder'; showPill?: boolean } = $props();

  let open = $state(false);

  /** The small line under a model's name: its raw id only when the name shown
   *  differs, the provider in the favourites view, and where its data comes from. */
  function rowSubtitle(row: { id: string; name?: string; providerLabel?: string; source?: string | null }): string {
    return [
      (row.name ?? formatModelLabel(row.id)) !== row.id ? row.id : '',
      showFavs ? row.providerLabel ?? '' : '',
      row.source ? copy.modelsDataFrom.replace('{source}', row.source) : '',
    ].filter(Boolean).join(' · ');
  }
  // Las dos prisas del modal (recargar la lista, aplicar un modelo) y su nota
  // viven en `$lib/modelPicker`, puro y probado: aquí solo se pinta su último
  // estado. Compartir un único «busy» para las dos era el fallo: pulsar Aplicar
  // ponía «Refrescando…» en el botón de al lado, y la lista se recargaba en
  // mitad de todo.
  let pickerState = $state<PickerState>({ ...IDLE_PICKER_STATE });
  let filter = $state('');
  let manualModel = $state('');
  let localProviderId = $state<string | null>(null);
  let showFavs = $state(false);
  /** Ver también los embeddings, el OCR y los modelos de voz, que no charlan. */
  let showAllModels = $state(false);
  let effortMenuOpen = $state(false);
  let effortBusy = $state(false);
  /** `/provider` opened the modal: the provider column is where the person is
   *  being asked to look, so it says so until they pick one. */
  let providerHighlight = $state(false);
  /** El modelo MARCADO en la lista: un clic lo marca, un doble clic (o Enter)
   *  lo aplica (lote 192). Antes cualquier clic aplicaba y cerraba, así que el
   *  esfuerzo del modelo que acababas de mirar no se podía elegir sin volver a
   *  abrir el modal; en el móvil, donde no hay doble clic, lo aplica «Usar». */
  let marked = $state<{ providerId: string; model: string } | null>(null);

  const isServerMode = $derived(isServerConnectionMode(conn.config));
  const copy = $derived(copyFor(app.locale));
  // The pair of the open chat, else the server's default. This is what the
  // modal highlights and the pill shows; the default lives in the server and
  // only Settings writes it (design 2026-11-14, step 7).
  const chatPair = $derived(selectedPair(app.activeChatId));

  const activeProvider = $derived(
    isServerMode
      ? (conn.backend?.providers.find((provider) => provider.id === (localProviderId || chatPair?.providerId || conn.backend?.activeProviderId)) ?? null)
      : null
  );
  // `selectableProviders` is the shared rule (lote 163): a provider that is
  // switched off is not offered here at all, so neither is any of its models.
  const pickerProviders = $derived(
    selectableProviders(conn.backend?.providers).filter((provider) => {
      if (provider.chatSelectable === false) return false;
      return provider.configured !== false || provider.id === conn.backend?.activeProviderId;
    })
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

  /** How a direct endpoint is named in a failure message: the engine
   *  (llama.cpp), never the URL, which the user does not need to read. */
  function directProviderName(): string {
    const kind = conn.config.providerKind?.trim();
    return kind ? providerKindLabel(kind) : copy.directApi;
  }

  /** The provider this modal is listing, in the shape the controller wants. */
  function refreshTarget(): RefreshTarget {
    const server = isServerMode;
    return {
      providerId: localProviderId || chatPair?.providerId || conn.backend?.activeProviderId || null,
      providerLabel: server ? providerLabel : directProviderName(),
      mode: server ? 'server' : 'direct',
    };
  }

  const picker = createModelPicker({
    load: async (target) => {
      if (target.mode === 'direct') return (await refreshDirectModels()).length;
      if (!target.providerId && !conn.backend?.activeProviderId) await probeServer();
      const providerId = target.providerId ?? conn.backend?.activeProviderId;
      if (!providerId) throw new Error('No active backend provider');
      await refreshBackendModels(providerId);
      return conn.backend?.providers.find((provider) => provider.id === providerId)?.models?.length ?? 0;
    },
    apply: (model, providerId) => applyModelSelection(model, providerId || localProviderId),
    loadedText: (count, mode) =>
      `${count} ${mode === 'server' ? copy.modelsLoadedFromServer : copy.modelsLoadedFromDirect}`,
    loadFailedText: (provider) => copy.modelsLoadFailed.replace('{provider}', provider),
    get applyFailedText() {
      return copy.modelApplyFailed;
    },
    onChange: (state) => {
      pickerState = state;
    },
  });


  const currentModel = $derived.by(() => {
    if (isServerMode) {
      return chatPair?.model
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
    reasoningModelFor(isServerMode, manualModel, activeProvider?.activeModel),
  );
  const reasoningEffortValue = $derived(
    storedEffort(activeProvider?.modelReasoningEfforts, reasoningEffortModel)
  );

  // Which effort levels the current provider/model combination actually
  // supports (e.g. MiniMax only documents "none"). `null` = unknown/loading,
  // in which case effortOptions() shows the full vocabulary so the dropdown
  // is never empty while the fetch is in flight.
  //
  // The server's own answer comes first: `/api/backend` carries the ladder of
  // every model it has (`modelEffortValues`), and it is the field the TUI's
  // `/effort` reads. Asking a second endpoint for the same question is how one
  // model ended up with two ladders — `low/medium/high/max` in the TUI and
  // `none/on` here, on 03-12. The endpoint stays for a server that says nothing
  // about this pair.
  let validEfforts = $state<string[] | null>(null);
  $effect(() => {
    const provider = activeProvider;
    const providerId = provider?.id;
    const model = reasoningEffortModel;
    if (!providerId || !model) {
      validEfforts = null;
      return;
    }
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

  const availableModels = $derived.by(() => {
    const raw = isServerMode ? (activeProvider?.models ?? []) : conn.directModels;
    return raw.filter((model, index, all) => model && all.indexOf(model) === index);
  });

  // Proveedores del modal: en server los seleccionables; en directo, uno solo.
  // Una pestaña por proveedor: una lista de `providers` con el mismo id dos
  // veces era `each_key_duplicate` en la columna, y con él la app entera caía
  // (07-12). El primero manda y el orden es el del servidor.
  const providerData = $derived.by((): ProviderModelData[] => {
    if (isServerMode) {
      return uniqueBy(
        pickerProviders.map((provider) => ({
          id: provider.id,
          label: providerDisplayName(provider),
          activeModel: provider.activeModel,
          visionSupported: provider.visionSupported,
          modelContextSizes: provider.modelContextSizes,
          modelMetadataSource: provider.modelMetadataSource,
          modelCapabilities: provider.modelCapabilities,
          modelPricing: provider.modelPricing,
          modelTypes: provider.modelTypes,
          modelVariants: provider.modelVariants,
          // 195: which ids nobody describes, so the row can say the type is a
          // guess instead of the picker trusting the name.
          untypedModels: provider.untypedModels,
          // What window this provider serves and whether that number is only the
          // generic default: the context column has to say when nobody knows.
          contextSize: provider.contextSize,
          contextIsDefault: provider.contextIsDefault,
          // What the endpoint says it serves: the only way to tell a model the
          // catalogue still lists from one that is still there (06-12).
          servedModels: provider.servedModels,
        })),
        (provider) => provider.id,
      );
    }
    return [{ id: DIRECT_PROVIDER_REF, label: endpointLabel, activeModel: conn.config.model }];
  });
  const providerTabs = $derived(
    providerData.map((p) => ({
      id: p.id,
      label: p.label ?? p.id,
      hint: isServerMode ? (conn.backend?.providers.find((x) => x.id === p.id)?.baseUrl ?? '') : endpointLabel,
    }))
  );
  const currentTabId = $derived(isServerMode ? (localProviderId || chatPair?.providerId || conn.backend?.activeProviderId || '') : DIRECT_PROVIDER_REF);
  const favRows = $derived(favoriteRows(refsForMode(isServerMode, modelPrefs.favorites), providerData));
  const baseRows = $derived.by(() => {
    if (showFavs) return favRows;
    const data = providerData.find((p) => p.id === currentTabId);
    return data ? availableModels.map((model) => buildRow(data, model)) : [];
  });
  const visibleRows = $derived(filterRows(visibleModelRows(baseRows, showAllModels), filter));
  /** Cuántos modelos de esta lista no pueden charlar: los que el botón destapa. */
  const hiddenCount = $derived(baseRows.length - chatModelRows(baseRows).length);
  const hiddenCountLabel = $derived(copy.hiddenNonChatModels.replace('{count}', String(hiddenCount)));

  /** The active model of this provider that the endpoint says it does not
   *  serve: `providers.json` outlives the model a llama-server was started with,
   *  and a saved pair that is not there cannot answer (06-12). */
  const ghostActive = $derived.by(() => {
    const data = providerData.find((provider) => provider.id === currentTabId);
    return data ? activeModelMissing(data) : null;
  });

  /** The model this modal would apply, when nobody knows its context window.
   *
   *  The window in force then is the provider's generic default, and the
   *  conversation is compacted far earlier than the list's «—» suggests. The
   *  server is the only one that can tell a real provider-wide ceiling (a local
   *  llama.cpp configured at 350k) from that default, which it does with
   *  `contextIsDefault`. */
  const unknownWindow = $derived.by(() => {
    const data = providerData.find((provider) => provider.id === currentTabId);
    const model = reasoningEffortModel;
    if (!data || !model) return null;
    const row = buildRow(data, model);
    if (!row.contextUnknown) return null;
    return { model, tokens: data.contextSize ?? 0 };
  });

  const statusTone = $derived.by(() => {
    if (pickerState.refreshing || pickerState.applying || conn.status === 'connecting') return 'dot-busy';
    if (conn.status === 'error') return 'dot-error';
    return 'dot-ok';
  });

  function closePanel() {
    open = false;
    modelUi.modalOpen = false;
    showFavs = false;
    effortMenuOpen = false;
    providerHighlight = false;
    marked = null;
    filter = '';
    picker.reset();
  }

  function onOverlayClick(event: MouseEvent) {
    if (event.target === event.currentTarget) closePanel();
  }

  function onDocumentKeydown(event: KeyboardEvent) {
    if (!open) return;
    if (event.key === 'Escape') closePanel();
  }

  function seedDrafts() {
    // From the model in force, never from the pill's text: with no model that
    // text is the «Elige un modelo» label, and it used to be saved as an id.
    manualModel = seedManualModel(isServerMode ? chatPair?.model : conn.config.model);
    filter = '';
    effortMenuOpen = false;
    picker.reset();
  }

  function effortOptions() {
    return buildEffortOptions(copy, validEfforts);
  }

  function effortLabel(value: string): string {
    return buildEffortLabel(copy, validEfforts, value);
  }

  function selectProviderTab(providerId: string) {
    showFavs = false;
    effortMenuOpen = false;
    providerHighlight = false;
    if (!isServerMode || providerId === currentTabId) return;
    localProviderId = providerId;
    // El borrador vuelve al modelo propio de ese proveedor: uno elegido en otro
    // proveedor no debe viajar con la pestaña y aplicarse al equivocado.
    manualModel = conn.backend?.providers.find((p) => p.id === providerId)?.activeModel?.trim() || '';
    filter = '';
    void picker.refresh(refreshTarget());
  }

  // Abre desde fuera: el chip del cuadro y las órdenes que configuran por el
  // selector (`/model`, `/provider`, `/effort`). Solo la copia del chat
  // escucha: la del coder vive en otra pestaña y no la abre una orden dada en
  // la conversación. Antes escuchaba únicamente la instancia sin píldora, así
  // que con el diseño por defecto (píldora en la barra) `/model` no abría nada
  // (02-12).
  $effect(() => {
    if (tone === 'chat' && modelUi.modalOpen && !open) void openPanel();
  });

  function openPanel() {
    open = true;
    localProviderId = chatPair?.providerId ?? conn.backend?.activeProviderId ?? null;
    seedDrafts();
    // Lo que está en vigor entra ya marcado: abrir el modal y mirar no cambia
    // nada, y el primer clic elige otra cosa.
    marked = chatPair ? { providerId: chatPair.providerId ?? '', model: chatPair.model } : null;
    // The order that opened it says where to land: `/provider` on the provider
    // column, `/effort` on the reasoning-effort menu (decided 02-12). The chip
    // opens on the model list, as before.
    providerHighlight = modelUi.focus === 'provider';
    effortMenuOpen = modelUi.focus === 'effort' && Boolean(reasoningEffortModel);
    // Refrescar no bloquea la apertura: la lista que ya hay se puede usar, y si
    // el proveedor está ocupado el aviso sale cuando toca, sin dejar el modal
    // esperando con todo deshabilitado.
    void picker.refresh(refreshTarget());
  }

  async function applyModel(modelId: string, providerId?: string) {
    const applied = await picker.apply(modelId, providerId || localProviderId);
    if (!applied) return;
    manualModel = modelId.trim();
    closePanel();
  }

  /** Un clic en una fila: la marca, sin aplicarla. La píldora del chat no se
   *  mueve hasta que se aplica, y el modal se queda abierto para elegir el
   *  esfuerzo del modelo que se acaba de marcar. */
  function markRow(row: { id: string; providerId: string }): void {
    if (pickerState.applying) return;
    marked = { providerId: row.providerId, model: row.id };
    localProviderId = row.providerId;
    // The effort control follows the marked model, not the one in force.
    manualModel = row.id;
  }

  /** Doble clic (o Enter) en una fila: aplica ese par y cierra. */
  function applyRow(row: { id: string; providerId: string }): void {
    if (pickerState.applying) return;
    void applyModel(row.id, row.providerId);
  }

  /** «Usar»: el gesto que aplica en el móvil, donde no hay doble clic. */
  function applyMarked(): void {
    if (!marked || pickerState.applying) return;
    void applyModel(marked.model, marked.providerId);
  }

  function isMarkedRow(row: { id: string; providerId: string }): boolean {
    return marked !== null && marked.model === row.id && marked.providerId === row.providerId;
  }

  /** La fila del modelo en vigor (el par del chat). No es la selección: la
   *  marca es `isMarkedRow`; esta solo alimenta la etiqueta «En uso» (lote
   *  244: antes llevaba un fondo de acento casi igual al de la marcada). */
  function isActiveRow(row: { id: string; providerId: string }): boolean {
    return row.id === currentModel && row.providerId === (chatPair?.providerId ?? row.providerId);
  }

  function onRowKeydown(event: KeyboardEvent, row: { id: string; providerId: string }): void {
    if (event.key !== 'Enter') return;
    event.preventDefault();
    applyRow(row);
  }

  async function applyReasoningEffort(value: string) {
    const providerId = localProviderId || chatPair?.providerId || conn.backend?.activeProviderId;
    const model = reasoningEffortModel;
    if (!providerId || !model || effortBusy) return;

    effortBusy = true;
    picker.setNote('', 'idle');

    try {
      await applyEffortSelection(providerId, model, value);
      picker.setNote(`${copy.reasoningEffort}: ${effortLabelOf(copy, value)}`, 'ok');
      effortMenuOpen = false;
    } catch {
      // Same rule as the list: a failed save is a sentence, not an upstream dump.
      picker.setNote(copy.effortApplyFailed, 'error');
    } finally {
      effortBusy = false;
    }
  }

  function toggleEffortMenu() {
    if (effortBusy || !reasoningEffortModel) return;
    effortMenuOpen = !effortMenuOpen;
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
  {#if showPill}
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
    <span class="pill-model" title="{providerLabel} · {currentModel}">{modelName(conn.backend?.providers, chatPair?.providerId, currentModel)}</span>
    <svg viewBox="0 0 16 16" fill="currentColor" class="arr">
      <path d="M7.247 11.14 2.451 5.658C1.885 5.013 2.345 4 3.204 4h9.592a1 1 0 0 1 .753 1.659l-4.796 5.48a1 1 0 0 1-1.506 0z"/>
    </svg>
  </button>
  {/if}

  {#if open}
    <!-- svelte-ignore a11y_click_events_have_key_events a11y_no_static_element_interactions -->
    <div class="selector-overlay" role="presentation" use:portal onclick={onOverlayClick}>
      <!-- El modal de modelos, en su barrera: una lista repetida aquí no puede
           dejar la app sin ninguna pantalla. Cerrar y volver a abrirlo estrena
           la barrera, que es lo que hace Reintentar. -->
      <SectionBoundary label="modal de modelos">
      <div class="selector-modal">
        <div class="selector-head">
          <div class="selector-title-wrap">
            <h3 class="selector-title">{copy.chooseActiveModel}</h3>
            <p class="selector-subtitle">
              {providerLabel}{#if !isServerMode} · {copy.directProviderMode}{/if}
            </p>
          </div>
          <button class="close-btn" type="button" onclick={closePanel}>×</button>
        </div>

        <div class="selector-body">
          <!-- On a phone this is a row that scrolls sideways: with no edge
               gradient, «ChatGPT (suscripción)» and «Gra…» showed up clipped
               and nothing said there was more behind (lot 172). -->
          <nav class="prov-col" class:is-focus={providerHighlight} aria-label={copy.modelsProvidersNav} use:edgeFade>
            <button
              class="prov-tab"
              class:is-active={showFavs}
              type="button"
              onclick={() => { showFavs = true; }}
            >
              <span class="prov-star">★</span><span class="prov-name">{copy.modelsFavoritesTab}</span>
              <span class="prov-count">{favRows.length}</span>
            </button>
            {#each providerTabs as tab (tab.id)}
              <button
                class="prov-tab"
                class:is-active={!showFavs && tab.id === currentTabId}
                type="button"
                title={tab.hint}
                data-provider-tab={tab.id}
                onclick={() => selectProviderTab(tab.id)}
              >
                <span class="prov-name">{tab.label}</span>
              </button>
            {/each}
          </nav>

          <div class="models-pane">
            <div class="selector-toolbar">
              <input
                class="selector-search"
                bind:value={filter}
                placeholder={copy.modelsSearchPlaceholder}
                aria-label={copy.modelsSearchAria}
                spellcheck="false"
              />
              <button
                class="show-all-btn"
                class:is-on={showAllModels}
                type="button"
                aria-pressed={showAllModels}
                title={hiddenCount > 0 ? `${copy.showAllModelsHint} · ${hiddenCountLabel}` : copy.showAllModelsHint}
                onclick={() => { showAllModels = !showAllModels; }}
              >
                {copy.showAllModels}
                {#if hiddenCount > 0}<span class="show-all-count">{hiddenCount}</span>{/if}
              </button>
              <button
                class="refresh-btn"
                type="button"
                onclick={() => void picker.refresh(refreshTarget())}
                disabled={pickerState.refreshing || pickerState.applying}
              >
                {pickerState.refreshing ? copy.refreshing : copy.refresh}
              </button>
            </div>

            {#if ghostActive}
              <div class="ghost-notice" role="status">
                <span class="ghost-icon" aria-hidden="true">!</span>
                <span>
                  {copy.servedModelMissing
                    .replace('{model}', ghostActive.active)
                    .replace('{served}', ghostActive.served.slice(0, 3).join(', ') || '—')}
                </span>
              </div>
            {/if}

            {#if unknownWindow}
              <div class="ghost-notice" role="status">
                <span class="ghost-icon" aria-hidden="true">!</span>
                <span>
                  {copy.contextUnknownNotice
                    .replace('{model}', unknownWindow.model)
                    .replace('{tokens}', unknownWindow.tokens.toLocaleString(app.locale))}
                </span>
              </div>
            {/if}

            <div class="selector-list" role="listbox" aria-label={copy.modelsListAria}>
              <div class="trow thead" role="presentation">
                <span>{copy.modelsColumnModel}</span>
                <span>{copy.modelsColumnCaps}</span>
                <span>{copy.modelsColumnContext}</span>
                <span title={copy.modelsPriceHint}>{copy.modelsColumnPrice}</span>
                <span></span>
              </div>
              {#if visibleRows.length > 0}
                {#each visibleRows as row (row.providerId + '\u0000' + row.id)}
                  {@const favRef = modelRefFor(isServerMode, row.providerId, row.id)}
                  {@const faved = favRef ? isFavorite(modelPrefs.favorites, favRef) : false}
                  <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
                  <div
                    class="trow model-row"
                    class:is-active={isActiveRow(row)}
                    class:is-marked={isMarkedRow(row)}
                    class:is-disabled={pickerState.applying}
                    data-model-row={row.id}
                    tabindex="0"
                    role="option"
                    aria-selected={isMarkedRow(row)}
                    onclick={() => markRow(row)}
                    ondblclick={() => applyRow(row)}
                    onkeydown={(event) => onRowKeydown(event, row)}
                  >
                    <div class="cell-name">
                      <div class="name-line">
                        <button class="name-btn" type="button" disabled={pickerState.applying} title={row.id} onclick={(e) => { e.stopPropagation(); markRow(row); }}>
                          {row.name ?? formatModelLabel(row.id)}
                        </button>
                        {#if isActiveRow(row)}
                          <!-- La señal de «este es el que está en vigor», discreta
                               y distinta del resaltado de selección (lote 244). -->
                          <span class="in-use-badge">{copy.modelInUse}</span>
                        {/if}
                      </div>
                      {#if rowSubtitle(row)}<span class="cell-sub">{rowSubtitle(row)}</span>{/if}
                      {#if row.served === false}
                        <span class="ghost-badge" title={copy.servedModelBadge}>{copy.servedModelBadge}</span>
                      {/if}
                      {#if row.kindUnknown}
                        <span class="ghost-badge untyped-badge" title={copy.untypedModelBadge}>{copy.untypedModelBadge}</span>
                      {/if}
                    </div>
                    <div class="cell-caps">
                      {#each row.capabilities as cap (cap)}
                        <span class="cap-icon" data-capability={cap} title={CAPABILITY_LABELS[cap]} aria-label={CAPABILITY_LABELS[cap]}>
                          <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                            {#if cap === 'vision'}<path d="M2 12s3.5-7 10-7 10 7 10 7-3.5 7-10 7S2 12 2 12z"/><circle cx="12" cy="12" r="3"/>
                            {:else if cap === 'audio'}<path d="M4 10v4M8 7v10M12 4v16M16 8v8M20 11v2"/>
                            {:else if cap === 'video'}<rect x="3" y="6" width="13" height="12" rx="2"/><path d="M16 10l5-3v10l-5-3"/>
                            {:else if cap === 'tools'}<path d="M14.7 6.3a4 4 0 0 0-5.4 5.4L3 18l3 3 6.3-6.3a4 4 0 0 0 5.4-5.4l-2.6 2.6-2.4-.6-.6-2.4z"/>
                            {:else}<path d="M12 3l1.8 5.2L19 10l-5.2 1.8L12 17l-1.8-5.2L5 10l5.2-1.8z"/>{/if}
                          </svg>
                        </span>
                      {:else}
                        <span class="cap-none" title={copy.modelsNoCaps}>—</span>
                      {/each}
                    </div>
                    <div
                      class="cell-ctx"
                      class:is-unknown-window={row.contextUnknown}
                      data-label={copy.modelsColumnContext}
                      title={row.contextUnknown ? copy.contextUnknownTitle : ''}
                    >{formatContext(row.context)}</div>
                    <div class="cell-price" class:is-unknown={!row.price} data-label={copy.modelsPriceLabel} title={row.price ? copy.modelsPriceCell : copy.modelsPriceUnknown}>{row.price ? formatPrice(row.price) : '—'}</div>
                    <div class="cell-star">
                      {#if favRef}
                        <button
                          class="star-btn"
                          class:is-on={faved}
                          type="button"
                          aria-pressed={faved}
                          aria-label={faved ? copy.modelsFavoriteRemove : copy.modelsFavoriteAdd}
                          title={faved ? copy.modelsFavoriteRemove : copy.modelsFavoriteAdd}
                          onclick={(e) => { e.stopPropagation(); toggleFavoriteModel(favRef); }}
                        >{faved ? '★' : '☆'}</button>
                      {/if}
                    </div>
                  </div>
                {/each}
              {:else if showFavs && favRows.length === 0}
                <div class="empty-state">{copy.modelsFavoritesEmpty}</div>
              {:else if baseRows.length > 0 && hiddenCount > 0 && !showAllModels && !filter.trim()}
                <div class="empty-state">{copy.noChatModels.replace('{count}', String(hiddenCount))}</div>
              {:else if baseRows.length > 0}
                <div class="empty-state">{copy.noModelsMatch}</div>
              {:else}
                <div class="empty-state">{copy.noModelsLoaded}</div>
              {/if}
            </div>
          </div>
        </div>

        <div class="selector-foot">
          <div class="effort-row" class:is-visible={!!reasoningEffortModel} data-effort-for={reasoningEffortModel}>
            <div class="effort-copy">
              <span class="effort-label">{copy.reasoningEffort}</span>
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
              <button class="apply-btn" type="button" onclick={() => void applyModel(manualModel)} disabled={pickerState.applying || !manualModel.trim()}>
                {copy.apply}
              </button>
              <!-- El gesto del móvil (y el de quien prefiera no hacer doble
                   clic): aplica lo marcado. En un portátil el doble clic sigue
                   siendo el camino corto. -->
              <button
                class="use-btn"
                type="button"
                data-use-marked
                title={marked ? `${copy.useMarkedModel}: ${marked.model}` : copy.useMarkedModelHint}
                onclick={applyMarked}
                disabled={pickerState.applying || !marked}
              >
                {copy.useMarkedModel}
              </button>
            </div>
          </div>

        </div>
        <div
          class="selector-note"
          class:is-visible={!!pickerState.note}
          class:note-ok={pickerState.noteKind === 'ok'}
          class:note-error={pickerState.noteKind === 'error'}
        >
          <span class="note-text">{pickerState.note}</span>
          {#if pickerState.retry}
            <button class="note-retry" type="button" onclick={() => void picker.refresh(refreshTarget())}>
              {copy.retryLoad}
            </button>
          {/if}
        </div>
      </div>
      </SectionBoundary>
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
  /* A fixed height, not a max: the list takes whatever is left and scrolls
     inside it, so the footer can never be pushed over the rows (it used to
     be — the body had no min-height:0 and the list kept its own 42vh). */
  width: min(940px, calc(100vw - 32px));
  /* `dvh`: the window you can see. With `vh` an 88vh modal is taller than a
     phone screen (the browser bar counts as `vh`) and the title and the footer
     went off the top and the bottom (lot 172). The `vh` line stays for a
     browser that does not know `dvh`. */
  height: min(88vh, 680px);
  height: min(88dvh, 680px);
  max-height: 100%;
  display: flex;
  flex-direction: column;
  gap: 14px;
  padding: 20px 22px 16px;
  border-radius: var(--r-lg);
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


.selector-title {
  font-size: 18px;
  font-weight: 600;
  line-height: 1.2;
  color: var(--text);
  margin-bottom: 2px;
}

.selector-subtitle {
  color: var(--text-3);
  font-size: 12.5px;
  line-height: 1.5;
}

.close-btn {
  width: 34px;
  height: 34px;
  border-radius: var(--r-sm);
  border: 1px solid var(--border);
  background: rgba(255,255,255,0.02);
  color: var(--text-2);
  font-size: 22px;
  line-height: 1;
  cursor: pointer;
  flex-shrink: 0;
}

.close-btn:hover { background: var(--surface-2); color: var(--text); }

.selector-foot {
  flex: none;
  display: flex;
  align-items: center;
  gap: 16px;
  padding-top: 12px;
  border-top: 1px solid var(--border);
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
  gap: 10px;
  flex: none;
  visibility: hidden;
}

.effort-row.is-visible { visibility: visible; }

.effort-copy {
  display: flex;
  flex-direction: column;
  gap: 2px;
  min-width: 0;
}

.effort-label {
  font-size: 12.5px;
  color: var(--text-2);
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
  min-height: var(--ctl-h);
  border-radius: var(--r-sm);
  border: 1px solid var(--border-2);
  background: var(--bg);
  color: var(--text);
  padding: 0 30px 0 12px;
  font: inherit;
  font-weight: 500;
  font-size: 13px;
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
  /* Opens upward: it lives in the modal's footer. */
  position: absolute;
  bottom: calc(100% + 8px);
  right: 0;
  z-index: 120;
  min-width: 100%;
  padding: 6px;
  border: 1px solid var(--border);
  border-radius: var(--r-sm);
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
  border-radius: var(--r-xs);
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
  /* Same field as everywhere else in the app (see "Controls" in app.css). */
  min-height: var(--ctl-h);
  border-radius: var(--r-sm);
  border: 1px solid var(--border-2);
  background: var(--bg);
  color: var(--text);
  padding: 0 12px;
  font: inherit;
  font-size: 13px;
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

/* The app's buttons (see "Controls" in app.css): Refrescar is a normal action,
   Aplicar is what the dialog is for. They used to share one tinted look, so
   nothing said which of the two was the point. */
.refresh-btn,
.apply-btn,
.show-all-btn {
  min-height: var(--ctl-h);
  border: 1px solid var(--border-2);
  background: var(--surface-2);
  color: var(--text);
  border-radius: var(--r-sm);
  padding: 0 14px;
  font: inherit;
  font-size: 13px;
  font-weight: 500;
  cursor: pointer;
  white-space: nowrap;
  transition: background 0.15s, border-color 0.15s;
}
.refresh-btn:hover:not(:disabled) {
  background: var(--surface-3);
  border-color: color-mix(in srgb, var(--accent) 45%, var(--border-2));
}
/* The "show all" switch: quiet while it hides the embeddings, tinted while it
   does not, and carrying the count it is hiding so the list never looks short. */
.show-all-btn {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  font-size: 12.5px;
  color: var(--text-2);
}
.show-all-btn:hover { background: var(--surface-3); color: var(--text); }
.show-all-btn.is-on {
  color: color-mix(in srgb, var(--accent) 76%, white 24%);
  border-color: color-mix(in srgb, var(--accent) 40%, var(--border-2));
  background: color-mix(in srgb, var(--accent) 12%, transparent);
}
.show-all-count {
  min-width: 18px;
  padding: 1px 5px;
  border-radius: 999px;
  background: rgba(255,255,255,0.08);
  color: var(--text-3);
  font-size: 11px;
  text-align: center;
}
.apply-btn {
  background: var(--accent);
  border-color: transparent;
  color: #14121f;
  font-weight: 600;
  padding: 0 18px;
}
:global(:root.light) .apply-btn { color: #fff; }
.apply-btn:hover:not(:disabled) {
  background: color-mix(in srgb, var(--accent) 88%, white);
}

.refresh-btn:disabled,
.apply-btn:disabled,
.show-all-btn:disabled {
  opacity: 0.55;
  cursor: not-allowed;
}

.selector-body {
  flex: 1;
  display: grid;
  grid-template-columns: 180px minmax(0, 1fr);
  gap: 14px;
  min-height: 0;
}

.prov-col {
  display: flex;
  flex-direction: column;
  gap: 2px;
  min-width: 0;
  overflow-y: auto;
}

/* `/provider` opened the modal: the column says where the question is. */
.prov-col.is-focus {
  outline: 1px solid color-mix(in srgb, var(--accent) 55%, transparent);
  outline-offset: 3px;
  border-radius: var(--r-sm);
}

.prov-tab {
  display: flex;
  align-items: center;
  gap: 8px;
  width: 100%;
  padding: 9px 11px;
  border: 1px solid transparent;
  border-radius: var(--r-sm);
  background: transparent;
  color: var(--text-2);
  font: inherit;
  font-size: 13px;
  text-align: left;
  cursor: pointer;
}
.prov-tab:hover { background: var(--surface-2); color: var(--text); }
.prov-tab.is-active {
  color: var(--text);
  background: color-mix(in srgb, var(--accent) 14%, transparent);
  border-color: color-mix(in srgb, var(--accent) 32%, transparent);
}
.prov-tab:focus-visible { outline: 2px solid var(--accent); outline-offset: 1px; }
.prov-star { color: var(--yellow); flex: none; }
.prov-name { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.prov-count { flex: none; font-size: 11px; color: var(--text-3); }

.models-pane { display: flex; flex-direction: column; gap: 10px; min-width: 0; min-height: 0; }

.selector-list {
  flex: 1;
  min-height: 0;
  overflow: auto;
  /* No top padding: the sticky header pins to the padding edge, and rows
     scrolling under it showed through that strip. */
  padding: 0 4px 4px;
  border-radius: var(--r);
  border: 1px solid var(--border);
  background: color-mix(in srgb, var(--surface-2) 82%, black 18%);
}

.trow {
  display: grid;
  grid-template-columns: minmax(0, 1fr) 132px 64px 96px 34px;
  align-items: center;
  gap: 10px;
  padding: 8px 8px 8px 12px;
  border-radius: var(--r-sm);
  border: 1px solid transparent;
}
.thead {
  position: sticky;
  top: 0;
  z-index: 1;
  border-radius: 0;
  margin: 0 -4px;
  padding-left: 16px;
  padding-right: 12px;
  background: color-mix(in srgb, var(--surface-2) 92%, black 8%);
  font-size: 10px;
  letter-spacing: 0.08em;
  text-transform: uppercase;
  color: var(--text-3);
  padding-top: 6px;
  padding-bottom: 6px;
}
.model-row { cursor: pointer; }
.model-row:hover { background: rgba(255,255,255,0.03); border-color: var(--border); }
.model-row.is-disabled { opacity: 0.6; cursor: default; }
.model-row:focus-visible {
  outline: 2px solid color-mix(in srgb, var(--accent) 60%, transparent);
  outline-offset: -2px;
}
/* Marcado (un clic) y en vigor (`is-active`, el par del chat) son dos cosas
   distintas: la marca es la que espera un doble clic o «Usar» (lote 192) y
   SOLO ella lleva el resaltado de selección. La en vigor no lleva fondo de
   acento — con él las dos filas parecían seleccionadas a la vez (lote 244) —
   y se señala con la etiqueta «En uso» junto al nombre. */
.model-row.is-marked {
  background: color-mix(in srgb, var(--accent) 12%, transparent);
  border-color: color-mix(in srgb, var(--accent) 60%, transparent);
}
.use-btn {
  border: 1px solid color-mix(in srgb, var(--accent) 50%, transparent);
  background: transparent;
  color: var(--accent);
  border-radius: var(--r-sm);
  padding: 0 14px;
  font: inherit;
  font-size: 13px;
  font-weight: 600;
  cursor: pointer;
  white-space: nowrap;
}
.use-btn:hover:not(:disabled) { background: color-mix(in srgb, var(--accent) 12%, transparent); }
.use-btn:disabled { opacity: 0.55; cursor: not-allowed; }

.cell-name { display: flex; flex-direction: column; gap: 2px; min-width: 0; }
.name-line { display: flex; align-items: center; gap: 6px; min-width: 0; }
/* «En uso»: la señal de la fila en vigor. Tono de estado (verde), no de
   selección (acento), y legible en claro y en oscuro. */
.in-use-badge {
  flex-shrink: 0;
  padding: 1px 6px;
  border-radius: 999px;
  font-size: 10px;
  font-weight: 600;
  letter-spacing: 0.02em;
  white-space: nowrap;
  color: var(--green);
  background: var(--green-soft);
  border: 1px solid color-mix(in srgb, var(--green) 35%, transparent);
}
.name-btn {
  padding: 0;
  border: 0;
  background: transparent;
  color: var(--text);
  font: inherit;
  font-size: 13.5px;
  font-weight: 600;
  text-align: left;
  cursor: pointer;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.name-btn:focus-visible { outline: 2px solid var(--accent); outline-offset: 2px; border-radius: 4px; }
.cell-sub {
  font-size: 11px;
  color: var(--text-3);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.cell-caps { display: flex; gap: 4px; min-width: 0; }
.cap-icon {
  display: inline-flex;
  width: 22px;
  height: 22px;
  align-items: center;
  justify-content: center;
  border-radius: var(--r-xs);
  color: color-mix(in srgb, var(--accent) 75%, var(--text-2));
  background: color-mix(in srgb, var(--accent) 10%, transparent);
}
.cap-icon svg { width: 14px; height: 14px; }
.cell-ctx, .cell-price { font-size: 12px; color: var(--text-2); font-variant-numeric: tabular-nums; }
/* A window nobody knows: the «—» is a warning, not a missing cell. */
.cell-ctx.is-unknown-window { color: var(--yellow); text-decoration: underline dotted; text-underline-offset: 2px; cursor: help; }
.cell-price.is-unknown { color: var(--text-3); }
.cap-none { font-size: 12px; color: var(--text-3); }
.cell-star { display: flex; justify-content: center; }
.star-btn {
  flex: none;
  width: 30px;
  height: 30px;
  border: 0;
  border-radius: var(--r-sm);
  background: transparent;
  color: var(--text-3);
  font-size: 17px;
  line-height: 1;
  cursor: pointer;
}
.star-btn:hover { background: rgba(255,255,255,0.05); color: var(--text); }
.star-btn.is-on { color: var(--yellow); }
.star-btn:focus-visible { outline: 2px solid var(--accent); outline-offset: 1px; }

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
  flex: 1;
  min-width: 0;
  display: flex;
  align-items: center;
  gap: 10px;
}

.manual-label {
  flex: none;
  font-size: 12.5px;
  color: var(--text-2);
}

.manual-controls {
  flex: 1;
  min-width: 0;
  display: flex;
  gap: 8px;
}

.selector-note {
  /* Always in the layout (never conditionally mounted) so it reserves a
     stable min-height. Otherwise its appearance/disappearance changes the
     modal's total height, and since the overlay centers the modal via flex,
     that recenters the whole thing right as `busy` flips back to false and
     the model buttons re-enable — shifting rows out from under a click that
     was already in flight. */
  flex: none;
  min-height: 18px;
  box-sizing: border-box;
  display: flex;
  align-items: center;
  justify-content: center;
  border-radius: var(--r-sm);
  border: 1px solid transparent;
  padding: 4px 10px;
  font-size: 12px;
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
  /* A success is a passing remark, not a banner. */
  justify-content: flex-end;
  border-color: transparent;
  background: transparent;
  color: var(--text-3);
}

.selector-note.note-error {
  /* A failed load or apply is a sentence plus a way out, never the upstream
     text (a URL, an HTML page, a stack): it stays on one readable line next to
     its Retry button. */
  justify-content: flex-start;
  gap: 10px;
  text-align: left;
  border-color: rgba(248, 113, 113, 0.26);
  color: color-mix(in srgb, var(--red) 72%, white 28%);
  background: rgba(248, 113, 113, 0.08);
  line-height: 1.45;
  padding: 5px 10px;
}

.note-text {
  min-width: 0;
  overflow-wrap: anywhere;
}

.note-retry {
  flex: none;
  min-height: 24px;
  padding: 0 10px;
  border-radius: var(--r-xs);
  border: 1px solid rgba(248, 113, 113, 0.4);
  background: transparent;
  color: inherit;
  font: inherit;
  font-size: 11.5px;
  font-weight: 600;
  cursor: pointer;
}
.note-retry:hover { background: rgba(248, 113, 113, 0.16); }
.note-retry:focus-visible { outline: 2px solid var(--red); outline-offset: 1px; }

@media (max-width: 840px) {
  .selector-overlay { padding: 14px; }
  /* `dvh`, not `vh`: on a phone, 92vh with the browser bar inside leaves the
     modal taller than the screen and eats the header and the footer. With
     `max-height: 100%` it never outgrows the veil either, whatever its air. */
  .selector-modal { width: 100%; padding: 14px; border-radius: 18px; height: 92vh; height: 92dvh; max-height: 100%; }
  .selector-title { font-size: 18px; }
  .selector-body { grid-template-columns: minmax(0, 1fr); gap: 10px; }
  /* Proveedores como pestañas en una fila que se desplaza dentro de su caja. */
  .prov-col { flex-direction: row; max-height: none; overflow-x: auto; overflow-y: hidden; padding-bottom: 2px; }
  .prov-tab { width: auto; flex: none; white-space: nowrap; }
  /* 128 px, not 160: with the tab at full width not one pixel of the next one
     stayed in sight, so the row looked like it ended there. At 128 the next
     tab peeks out just enough to be half readable, and the edge gradient
     (edgeFade) finishes the hint that there is more (lot 172). */
  .prov-name { flex: none; max-width: 128px; }
  .thead { display: none; }
  .trow {
    grid-template-columns: minmax(0, 1fr) auto auto 34px;
    grid-template-areas: "name name name star" "caps ctx price price";
    row-gap: 4px;
  }
  /* Lo que el servidor dice que ya no sirve: una etiqueta en la fila y un aviso
     arriba, con lo que sí está. */
  .ghost-badge {
    display: inline-block;
    margin-left: 6px;
    padding: 1px 6px;
    border-radius: 999px;
    font-size: 10px;
    font-weight: 600;
    letter-spacing: 0.02em;
    color: var(--warn, #d08b2c);
    background: color-mix(in srgb, var(--warn, #d08b2c) 16%, transparent);
    border: 1px solid color-mix(in srgb, var(--warn, #d08b2c) 35%, transparent);
    white-space: nowrap;
  }
  /* 195: nadie describe este modelo; el tipo es una suposición, así que la
     marca va en el tono de las dudas y no en el de los avisos. */
  .untyped-badge {
    color: var(--text-3);
    background: color-mix(in srgb, var(--text-3) 14%, transparent);
    border-color: color-mix(in srgb, var(--text-3) 32%, transparent);
  }
  .ghost-notice {
    display: flex;
    align-items: flex-start;
    gap: 8px;
    margin: 6px 8px 2px;
    padding: 8px 10px;
    border-radius: 8px;
    font-size: 12px;
    line-height: 1.45;
    color: var(--text-2);
    background: color-mix(in srgb, var(--warn, #d08b2c) 10%, transparent);
    border: 1px solid color-mix(in srgb, var(--warn, #d08b2c) 30%, transparent);
  }
  .ghost-icon {
    flex: 0 0 auto;
    width: 16px; height: 16px;
    display: grid; place-items: center;
    border-radius: 50%;
    font-size: 11px; font-weight: 700;
    color: var(--warn, #d08b2c);
    border: 1px solid currentColor;
  }
  .cell-name { grid-area: name; }
  .cell-star { grid-area: star; }
  .cell-caps { grid-area: caps; }
  .cell-ctx { grid-area: ctx; }
  .cell-price { grid-area: price; }
  .cell-ctx::before, .cell-price::before { content: attr(data-label) ' '; color: var(--text-3); }
  .cap-none { visibility: hidden; }
  .selector-body { grid-template-rows: auto minmax(0, 1fr); }
  .selector-foot { flex-wrap: wrap; gap: 10px; }
  /* The effort label («Esfuerzo de razonamiento», 153 px) and its 152 px
     selector do not fit side by side in a phone footer: the row measured 315
     in a 302 box and the selector ran out of the modal on the right. It gives
     up width instead of overflowing (lot 172). */
  .effort-row { flex: 1 1 100%; }
  .effort-select-wrap { flex: 1 1 120px; min-width: 96px; }
  .manual-row { flex-basis: 100%; }
  .manual-label { display: none; }
  .refresh-btn,
  .apply-btn { min-height: 42px; }
  .selector-toolbar { flex-wrap: wrap; }
  .selector-search { flex-basis: 100%; }
  .pill-model { max-width: 48vw; }
  .effort-dropdown { left: 0; right: auto; }
}
</style>
