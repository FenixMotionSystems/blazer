<script lang="ts">
  import { copyFor } from '$lib/i18n';
  import { app, confirmModal } from '$lib/stores/app.svelte';
  import {
    DIRECT_PROVIDER_PRESETS,
    addBackendProvider,
    checkProviderModels,
    conn,
    removeProvider,
    setProviderEnabled,
  } from '$lib/stores/connection.svelte';
  import {
    addProviderAndCheck,
    cancelModelChecks,
    removeProviderById,
    setProviderEnabledById,
    type AddProviderFormState,
    type ProviderActionLabels,
    type ProviderSwitchState,
    type RemoveProviderState,
  } from '$lib/providerActions';
  import { isProviderEnabled, routesThatLeftProvider } from '$lib/providerEnabled';
  import ProviderLogo from '../ProviderLogo.svelte';
  import Dropdown from '$lib/components/ui/Dropdown.svelte';
  import ChatGptLinkSection from './ChatGptLinkSection.svelte';
  import ModelCardsSection from './ModelCardsSection.svelte';
  import ConfigDesignerPanel from '$lib/components/settings/ConfigDesignerPanel.svelte';
  import { filterProviders, type ProviderSearchEntry } from '$lib/providerSearch';
  import { formFromPreset, newProviderProblem, type NewProviderProblem } from '$lib/providerForm';
  import SecretInput from '../SecretInput.svelte';
  import { browseCatalog } from '$lib/providerCatalog';
  import type { BackendProvider } from '$lib/types';

  const copy = $derived(copyFor(app.locale));

  // Saving and checking live in `$lib/providerActions`: here we only hold the
  // state it writes to and the buttons that start it.
  const providerActions = {
    addProvider: addBackendProvider,
    removeProvider,
    setProviderEnabled,
    refreshModels: checkProviderModels,
  };

  const addForm = $state<AddProviderFormState>({
    busy: false,
    tone: 'idle',
    message: '',
    warnings: {},
  });

  const removal = $state<RemoveProviderState>({ busyId: null, tone: 'idle', message: '' });

  // The rows' switches, with the same busy/tone/message shape as the removal:
  // `providerActions` writes it, this section only paints it.
  const switching = $state<ProviderSwitchState>({ busyId: null, tone: 'idle', message: '' });

  /// «Añadir con ayuda»: the designer panel, in its provider mode.
  let designerOpen = $state(false);

  // Closing the modal drops the model-list checks still in flight. The save is
  // never cancelled, so a provider added just before the ✕ is still there.
  $effect(() => () => cancelModelChecks());

  // Both provider lists are the same catalogue seen from two sides, so both are
  // filtered with the same rules the TUI picker uses (`providerSearch.ts`).
  let configuredFilter = $state('');
  let catalogFilter = $state('');

  /** The filter needs plain fields; the row still needs the whole provider. */
  type ConfiguredEntry = ProviderSearchEntry & { provider: BackendProvider };

  // `?.` guards `conn.backend`, not `providers` inside it: a body of the wrong
  // shape made `.filter` throw during render and took the whole modal with it,
  // so the list degrades to empty instead.
  const backendProviders = $derived(conn.backend?.providers ?? []);

  const configuredProviders = $derived(
    backendProviders.filter((p) => p.configured !== false),
  );

  const configuredEntries = $derived<ConfiguredEntry[]>(
    configuredProviders.map((provider) => ({
      id: provider.id,
      label: provider.label || provider.id,
      baseUrl: provider.baseUrl,
      models: [provider.activeModel ?? '', ...provider.models],
      provider,
    })),
  );

  const configuredResult = $derived(filterProviders(configuredEntries, configuredFilter));

  const catalogEntries = $derived<ProviderSearchEntry[]>(
    DIRECT_PROVIDER_PRESETS.map((preset) => ({
      id: preset.id,
      label: preset.label,
      baseUrl: preset.baseUrl,
      models: [preset.defaultModel],
    })),
  );

  const catalogResult = $derived(browseCatalog(catalogEntries, configuredEntries, catalogFilter));

  function labelFor(entry: ProviderSearchEntry): string {
    return entry.label || entry.id;
  }

  const providerWorkloads = $derived.by(() => {
    const map: Record<string, string[]> = {};
    const b = conn.backend;
    if (!b) return map;
    const add = (providerId: string | undefined, workload: string) => {
      if (!providerId) return;
      if (!map[providerId]) map[providerId] = [];
      map[providerId].push(workload);
    };
    add(b.configuredVisionProviderId, 'vision');
    add(b.configuredOcrProviderId, 'ocr');
    add(b.configuredOracleProviderId, 'oracle');
    add(b.configuredTitleProviderId, 'title');
    add(b.configuredFimProviderId, 'fim');
    return map;
  });

  let newProviderId = $state('');
  let newProviderLabel = $state('');
  let newProviderBaseUrl = $state('http://localhost:11434/v1');
  let newProviderModel = $state('');
  let newProviderEngine = $state(''); // empty = auto-detect; templates set it explicitly
  let newProviderSource = $state<'local' | 'lan' | 'cloud'>('local');
  let newProviderApiKey = $state('');
  let newProviderSecretMode = $state<'none' | 'inline' | 'chatgpt'>('none');
  let newProviderVision = $state(false);
  let newProviderAudio = $state(false);
  let newProviderVideo = $state(false);

  function providerLabels(): ProviderActionLabels {
    return {
      saved: copy.providerAdded,
      modelCheckFailed: copy.providerModelsCheckFailed,
      disconnected: copy.providerDisconnected,
      enabled: copy.providerEnabledSaved,
      disabled: copy.providerDisabledSaved,
    };
  }

  function confirmRemove(id: string) {
    confirmModal(copy.disconnect + ' ' + id + '?', () => void executeRemove(id));
  }

  async function executeRemove(id: string) {
    await removeProviderById(providerActions, removal, id, providerLabels());
  }

  /** Returns false when the server refused, so the switch can go back. */
  async function toggleEnabled(id: string, enabled: boolean): Promise<boolean> {
    return setProviderEnabledById(providerActions, switching, id, enabled, providerLabels());
  }

  /**
   * The routes the server already moved away from this provider, named for a
   * person (`web_filter` → «filtro web»). A route this build does not know is
   * printed as the server named it rather than dropped: it is still a route
   * that changed.
   */
  function fallenRoutes(providerId: string): string {
    const names = routesThatLeftProvider(conn.backend?.disabledRoutes, providerId).map(
      (route) =>
        (copy as unknown as Record<string, string>)[`disabledRoute_${route}`] ?? route,
    );
    return names.join(', ');
  }

  function applyNewProviderTemplate(template: 'blank-local' | 'blank-lan' | 'blank-cloud' | string) {
    addForm.message = '';
    addForm.tone = 'idle';
    newProviderApiKey = '';

    if (template === 'blank-local') {
      newProviderId = '';
      newProviderLabel = '';
      newProviderBaseUrl = 'http://localhost:11434/v1';
      newProviderModel = '';
      newProviderEngine = '';
      newProviderSource = 'local';
      newProviderSecretMode = 'none';
      return;
    }
    if (template === 'blank-lan') {
      newProviderId = '';
      newProviderLabel = '';
      newProviderBaseUrl = 'http://localhost:11434/v1';
      newProviderModel = '';
      newProviderEngine = '';
      newProviderSource = 'lan';
      newProviderSecretMode = 'none';
      return;
    }
    if (template === 'blank-cloud') {
      newProviderId = '';
      newProviderLabel = '';
      newProviderBaseUrl = 'https://api.example.com/v1';
      newProviderModel = '';
      newProviderEngine = '';
      newProviderSource = 'cloud';
      newProviderSecretMode = 'inline';
      return;
    }

    if (template === 'chatgpt-account') {
      // Everything about this one is fixed: the subscription answers on one
      // path, speaks only Responses, and authenticates by linking an account.
      // None of it is a choice, so none of it is offered as one.
      newProviderId = 'chatgpt';
      newProviderLabel = copy.providerChatGptSubscription;
      newProviderBaseUrl = 'https://chatgpt.com/backend-api/codex/responses';
      newProviderModel = '';
      newProviderEngine = 'responses';
      newProviderSource = 'cloud';
      newProviderSecretMode = 'chatgpt';
      return;
    }

    const preset = DIRECT_PROVIDER_PRESETS.find((item) => item.id === template);
    if (!preset) return;

    const form = formFromPreset(preset);
    newProviderId = form.id;
    newProviderLabel = form.label;
    newProviderBaseUrl = form.baseUrl;
    newProviderModel = form.model;
    newProviderEngine = form.engine;
    newProviderSource = form.source;
    newProviderSecretMode = newProviderSource === 'cloud' ? 'inline' : 'none';
  }

  /** The sentence for each blocking problem; `initialModelRequired` is gone:
   *  the model is optional now. */
  function problemMessage(problem: NewProviderProblem): string {
    switch (problem) {
      case 'providerIdRequired': return copy.providerIdRequired;
      case 'providerIdExists': return copy.providerIdExists;
      case 'baseUrlRequired': return copy.baseUrlRequired;
    }
  }

  async function createBackendProvider() {
    const providerId = newProviderId.trim().toLowerCase();
    const baseUrl = newProviderBaseUrl.trim();
    // Optional: empty means "save it now, pick its model later".
    const model = newProviderModel.trim();

    addForm.message = '';
    addForm.tone = 'idle';

    const problem = newProviderProblem(
      { id: providerId, baseUrl, model },
      backendProviders.filter((provider) => provider.configured !== false).map((provider) => provider.id),
    );
    if (problem) {
      addForm.message = problemMessage(problem);
      addForm.tone = 'error';
      return;
    }

    const { saved } = await addProviderAndCheck(
      providerActions,
      addForm,
      {
        id: providerId,
        label: newProviderLabel.trim() || undefined,
        provider: newProviderEngine.trim() || (/anthropic|claude/i.test(baseUrl) ? 'anthropic_compat' : 'openai_compat'),
        source: newProviderSource,
        baseUrl,
        // Absent — not empty — when the form named no model: `providerActions`
        // drops a blank one before the request leaves.
        modelName: model || undefined,
        apiKey: newProviderSecretMode === 'inline' ? newProviderApiKey : undefined,
        visionSupported: newProviderVision,
        audioSupported: newProviderAudio,
        videoSupported: newProviderVideo,
      },
      providerLabels(),
    );

    if (!saved) return;
    newProviderApiKey = '';
    newProviderVision = false;
    newProviderAudio = false;
    newProviderVideo = false;
  }
</script>

<section class="card">
  <div class="card-label">{copy.myProviders}</div>
  {#if conn.backend}
    <div class="provider-list">
      <input
        id="provider-filter-configured"
        class="finput"
        type="search"
        bind:value={configuredFilter}
        placeholder={copy.filterConfiguredProviders}
        aria-label={copy.myProviders}
      />
      {#if configuredResult.error}
        <div class="conn-status s-err">
          {copy.providerFilterBadRegex.replace('{error}', configuredResult.error)}
        </div>
      {/if}
      {#each configuredResult.matches as entry (entry.id)}
        {@const on = isProviderEnabled(entry.provider)}
        {@const left = fallenRoutes(entry.id)}
        <div class="provider-row" class:prov-off={!on}>
          <div class="prov-id-cell">
            <ProviderLogo id={entry.id} />
            <div>
              <div class="prov-name">
                {labelFor(entry)}
                {#if providerWorkloads[entry.id]}
                  {#each providerWorkloads[entry.id] as wl}
                    <span class="prov-badge">{wl}</span>
                  {/each}
                {/if}
              </div>
              <div class="prov-endpoint">{entry.provider.baseUrl}</div>
              {#if addForm.warnings[entry.id]}
                <div class="prov-warning">{addForm.warnings[entry.id]}</div>
              {/if}
              {#if !on}
                <div class="prov-note" data-provider-off-note={entry.id}>
                  {copy.providerDisabledKeeps}
                </div>
              {/if}
              {#if left}
                <div class="prov-note prov-note-route" data-provider-routes={entry.id}>
                  {copy.providerDisabledRoutes.replace('{routes}', left)}
                </div>
              {/if}
            </div>
          </div>
          <div class="prov-row-actions">
            <!-- Off is not deleted (lote 163): the row stays, dimmed, and this
                 switch is the only way back. Its own busy flag is `switching`,
                 so a slow save does not make the whole list look broken. -->
            <label class="prov-switch" class:busy={switching.busyId === entry.id}>
              <input
                class="prov-switch-input"
                type="checkbox"
                role="switch"
                data-provider-switch={entry.id}
                aria-label={`${labelFor(entry)}: ${on ? copy.providerEnabledOn : copy.providerEnabledOff}`}
                checked={on}
                disabled={switching.busyId !== null || removal.busyId !== null}
                onchange={(event) => {
                  // The clicked box flips itself; the truth is the snapshot the
                  // server answers. A refused switch goes back where it was
                  // instead of showing a state that was never saved.
                  const input = event.currentTarget;
                  const wanted = input.checked;
                  void toggleEnabled(entry.id, wanted).then((saved) => {
                    if (!saved) input.checked = !wanted;
                  });
                }}
              />
              <span class="prov-track" aria-hidden="true"><span class="prov-knob"></span></span>
              <span class="prov-switch-label">
                {switching.busyId === entry.id
                  ? copy.saving
                  : on
                    ? copy.providerEnabledOn
                    : copy.providerEnabledOff}
              </span>
            </label>
            <button
              class="btn-danger"
              type="button"
              disabled={removal.busyId !== null || switching.busyId !== null}
              onclick={() => confirmRemove(entry.id)}
            >
              {removal.busyId === entry.id ? copy.removing : copy.disconnect}
            </button>
          </div>
        </div>
      {/each}
      {#if configuredResult.matches.length === 0 && !configuredResult.error}
        <div class="conn-status">{copy.noProviderMatches}</div>
      {/if}
    </div>
    {#if removal.message}
      <div class="conn-status" class:s-ok={removal.tone === 'ok'} class:s-err={removal.tone === 'error'}>
        {removal.message}
      </div>
    {/if}
    {#if switching.message}
      <div class="conn-status" class:s-ok={switching.tone === 'ok'} class:s-err={switching.tone === 'error'}>
        {switching.message}
      </div>
    {/if}
  {:else}
    <div class="conn-status">{copy.noProvidersConfigured}</div>
  {/if}
</section>

<!-- Above «add»: under the catalogue of providers nobody would find them. -->
<ModelCardsSection />

<section class="card">
  <div class="card-label">{copy.addProvider}</div>

  {#if conn.backend}
    <div class="hint-box">
      {copy.addProviderHint}
    </div>

    <!-- The same job by talking: the designer reads the vendor docs, probes the
         endpoint and proposes the entry, and the panel shows the diff. -->
    <div class="designer-open-row">
      <button class="preset-btn" type="button" onclick={() => (designerOpen = true)}>
        {copy.configDesignerAdd}
      </button>
      <span class="designer-open-hint">{copy.configDesignerAddHint}</span>
    </div>

    <div class="field">
      <label class="flabel">{copy.quickTemplates}</label>
      <div class="preset-row">
        <button class="preset-btn" type="button" onclick={() => applyNewProviderTemplate('blank-local')}>{copy.blankLocal}</button>
        <button class="preset-btn" type="button" onclick={() => applyNewProviderTemplate('blank-lan')}>{copy.lanTailscale}</button>
        <button class="preset-btn" type="button" onclick={() => applyNewProviderTemplate('blank-cloud')}>{copy.blankCloud}</button>
        <button class="preset-btn" type="button" onclick={() => applyNewProviderTemplate('chatgpt-account')}>{copy.chatgptAuthMode}</button>
      </div>
      <!-- The official path is what a fresh install starts on, and it spends the
           plan of whichever account signs in: the notice says so where the
           option is picked. -->
      <p class="hint-box">{copy.chatgptExperimentalNotice}</p>
    </div>

    <div class="field">
      <label class="flabel" for="provider-filter-catalog">{copy.providerCatalog}</label>
      <!-- The models.dev catalogue is ~210 entries. As a wall of buttons of
           different widths it was unreadable and unsearchable, so it is a list
           of equal rows with its own filter, and the quick templates above
           stay as the four things worth one click. -->
      <input
        id="provider-filter-catalog"
        class="finput"
        type="search"
        bind:value={catalogFilter}
        placeholder={copy.filterProviderCatalog}
      />
      {#if catalogResult.error}
        <div class="conn-status s-err">
          {copy.providerFilterBadRegex.replace('{error}', catalogResult.error)}
        </div>
      {/if}
      <div class="catalog-list">
        {#each catalogResult.rows as entry (entry.id)}
          <button class="catalog-row" type="button" onclick={() => applyNewProviderTemplate(entry.id)}>
            <ProviderLogo id={entry.id} size={16} />
            <span class="catalog-name">{labelFor(entry)}</span>
            <span class="catalog-id">{entry.id}</span>
          </button>
        {/each}
        {#if catalogResult.rows.length === 0 && !catalogResult.error && catalogResult.alreadyAdded.length === 0}
          <div class="conn-status">{copy.noProviderMatches}</div>
        {/if}
      </div>
      <!-- What the search found is already configured: say where it lives
           instead of offering to add it a second time. -->
      {#if catalogResult.alreadyAdded.length > 0}
        <div class="hint-box">
          {copy.catalogAlreadyAdded.replace(
            '{ids}',
            catalogResult.alreadyAdded.map((entry) => entry.id).join(', '),
          )}
        </div>
      {/if}
    </div>

    <div class="field">
      <label class="flabel" for="new-provider-id">Provider ID</label>
      <input
        id="new-provider-id"
        class="finput"
        bind:value={newProviderId}
        autocomplete="off"
        data-1p-ignore="true"
        data-lpignore="true"
        data-bwignore="true"
        data-protonpass-ignore="true"
        placeholder="ollama / my-provider"
      />
    </div>

    <div class="field">
      <label class="flabel" for="new-provider-label">{copy.displayName}</label>
      <input
        id="new-provider-label"
        class="finput"
        bind:value={newProviderLabel}
        autocomplete="off"
        data-1p-ignore="true"
        data-lpignore="true"
        data-bwignore="true"
        data-protonpass-ignore="true"
        placeholder={copy.providerNamePlaceholder}
      />
    </div>

    <div class="field">
      <label class="flabel" for="new-provider-source">{copy.source}</label>
      <!-- No `.select-wrap` here: that class exists to add a `▾` to a native
           <select>, and Dropdown draws its own chevron. Wrapping it put a
           second, stray arrow next to the first. -->
      <Dropdown
        options={[
          { value: 'local', label: copy.sourceLocal },
          { value: 'lan', label: copy.sourceLan },
          { value: 'cloud', label: copy.sourceCloud }
        ]}
        value={newProviderSource}
        onchange={(v) => newProviderSource = v as 'local' | 'lan' | 'cloud'}
      />
    </div>



    <div class="field">
      <label class="flabel" for="new-provider-base-url">{copy.backendEndpoint}</label>
      <input
        id="new-provider-base-url"
        class="finput"
        bind:value={newProviderBaseUrl}
        autocomplete="off"
        data-1p-ignore="true"
        data-lpignore="true"
        data-bwignore="true"
        data-protonpass-ignore="true"
        placeholder="http://localhost:11434/v1"
      />
    </div>

    <div class="field">
      <label class="flabel" for="new-provider-model">{copy.initialModel}</label>
      <input
        id="new-provider-model"
        class="finput"
        bind:value={newProviderModel}
        autocomplete="off"
        data-1p-ignore="true"
        data-lpignore="true"
        data-bwignore="true"
        data-protonpass-ignore="true"
        placeholder="model-name"
      />
      <p class="hint-box">{copy.initialModelOptional}</p>
    </div>

    <div class="field">
      <label class="check-row">
        <input type="checkbox" bind:checked={newProviderVision} />
        {copy.providerHasVision}
      </label>
      <label class="check-row">
        <input type="checkbox" bind:checked={newProviderAudio} />
        {copy.providerHasAudio}
      </label>
      <label class="check-row">
        <input type="checkbox" bind:checked={newProviderVideo} />
        {copy.providerHasVideo}
      </label>
    </div>

    <div class="field">
      <div class="flabel">{copy.authentication}</div>
      <!-- No chooser when the provider already decides. Every other provider
           takes a key; this one takes an account and cannot take a key. Showing
           three buttons implied they combine, and they do not. -->
      {#if newProviderSecretMode !== 'chatgpt'}
        <div class="preset-row">
          <button
            class="preset-btn"
            class:active-pill={newProviderSecretMode === 'none'}
            type="button"
            onclick={() => newProviderSecretMode = 'none'}
          >
            {copy.noKey}
          </button>
          <button
            class="preset-btn"
            class:active-pill={newProviderSecretMode === 'inline'}
            type="button"
            onclick={() => newProviderSecretMode = 'inline'}
          >
            {copy.inlineKey}
          </button>
        </div>
      {/if}
      {#if newProviderSecretMode === 'inline'}
        <!-- Not a login. The ID and display name fields above read like a
             username, so every password manager offers to save this key as a
             login; these attributes are how each one is told to stay out.
             `new-password` because browsers ignore `off` on a password field. -->
        <SecretInput id="new-provider-api-key" bind:value={newProviderApiKey} placeholder="•••••" />
      {:else if newProviderSecretMode === 'chatgpt'}
        <ChatGptLinkSection />
      {:else}
        <div class="hint-box">{copy.noKeyHint}</div>
      {/if}
    </div>

    <div class="input-row">
      <button
        class="test-btn primary"
        type="button"
        onclick={createBackendProvider}
        disabled={addForm.busy}
      >
        {addForm.busy ? copy.adding : copy.addProvider}
      </button>
    </div>

    {#if addForm.message}
      <div class="conn-status" class:s-ok={addForm.tone === 'ok'} class:s-err={addForm.tone === 'error'}>
        {addForm.message}
      </div>
    {/if}
  {:else}
    <div class="conn-status">{copy.addProviderFirst}</div>
  {/if}

  {#if designerOpen}
    <ConfigDesignerPanel kind="provider" onclose={() => (designerOpen = false)} />
  {/if}
</section>

<style>
  .prov-id-cell { display: flex; align-items: center; gap: 10px; }
  /* Switched off is not removed: the row keeps its place in the list, dimmed,
     because the switch on it is how it comes back (lote 163). The switch itself
     stays at full strength: it is the one live thing in that row. */
  .provider-row.prov-off .prov-name,
  .provider-row.prov-off .prov-endpoint { opacity: 0.55; }
  .provider-row.prov-off :global(.logo-img),
  .provider-row.prov-off :global(.logo-fallback) { opacity: 0.45; }
  .prov-row-actions {
    display: flex;
    align-items: center;
    gap: 10px;
    flex-shrink: 0;
  }
  /* The same switch the connectors list uses: a real control, not a checkbox
     next to a word. The box itself is hidden; the track is what is drawn. */
  .prov-switch {
    display: inline-flex;
    align-items: center;
    gap: 7px;
    font-size: 11.5px;
    font-weight: 500;
    color: var(--text-2);
    white-space: nowrap;
    cursor: pointer;
  }
  .prov-switch.busy { cursor: progress; }
  .prov-switch-input {
    position: absolute;
    opacity: 0;
    width: 0;
    height: 0;
    margin: 0;
  }
  .prov-track {
    position: relative;
    width: 36px;
    height: 20px;
    flex-shrink: 0;
    border-radius: 999px;
    background: var(--border-2);
    transition: background 0.15s ease;
  }
  .prov-knob {
    position: absolute;
    top: 2px;
    left: 2px;
    width: 16px;
    height: 16px;
    border-radius: 50%;
    background: var(--text);
    transition: transform 0.15s ease;
  }
  .prov-switch-input:checked + .prov-track { background: var(--accent); }
  .prov-switch-input:checked + .prov-track .prov-knob { transform: translateX(16px); }
  .prov-switch-input:focus-visible + .prov-track { outline: 2px solid var(--accent); outline-offset: 2px; }
  .prov-switch-input:disabled + .prov-track { opacity: 0.5; }
  /* What off means for the key and the settings, and what changed while the
     person was not looking. Both wrap: they are sentences, not labels. */
  .prov-note {
    margin-top: 3px;
    font-size: 10.5px;
    line-height: 1.4;
    color: var(--text-3);
    overflow-wrap: anywhere;
  }
  .prov-note-route { color: var(--yellow); }
  .designer-open-row {
    display: flex;
    align-items: center;
    gap: 10px;
    flex-wrap: wrap;
    margin: 0 0 12px;
  }
  .designer-open-hint {
    font-size: 11.5px;
    line-height: 1.45;
    color: var(--muted, #98a2b3);
    flex: 1;
    min-width: 200px;
  }
  /* The model list is a side check, not a blocker: it reads as a footnote of
     that provider's row, and it wraps instead of pushing the row wide. */
  .prov-warning {
    margin-top: 3px;
    font-size: 10.5px;
    line-height: 1.4;
    color: var(--yellow);
    overflow-wrap: anywhere;
  }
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

  /* One row per provider, all the same shape, with the list itself bounded:
     ~210 rows of buttons used to push the rest of the form off the screen. */
  .catalog-list {
    display: flex;
    flex-direction: column;
    gap: 4px;
    max-height: 260px;
    overflow-y: auto;
    margin-top: 8px;
    padding-right: 2px;
  }
  .catalog-row {
    display: grid;
    grid-template-columns: 16px 1fr auto;
    align-items: center;
    gap: 8px;
    width: 100%;
    padding: 7px 10px;
    text-align: left;
    background: var(--bg);
    border: 1px solid var(--border);
    border-radius: var(--r-sm);
    color: var(--text);
    cursor: pointer;
    transition: border-color 0.15s;
  }
  .catalog-row:hover { border-color: color-mix(in srgb, var(--accent) 50%, transparent); }
  .catalog-name {
    font-size: 12.5px;
    font-weight: 600;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .catalog-id {
    font-size: 10.5px;
    color: var(--text-3);
    font-family: var(--font-mono);
  }
  .prov-badge {
    display: inline-block;
    font-size: 9.5px;
    padding: 1px 5px;
    border-radius: 4px;
    background: color-mix(in srgb, var(--accent) 12%, transparent);
    color: var(--accent);
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: 0.3px;
    vertical-align: middle;
    margin-left: 4px;
  }

  /* The label has to be allowed to wrap, or the checkbox row widens the panel. */
  .check-row > * { min-width: 0; }
  .prov-id-cell, .prov-id-cell > * { min-width: 0; }
</style>
