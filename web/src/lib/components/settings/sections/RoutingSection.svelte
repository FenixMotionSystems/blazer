<script lang="ts">
  import Icon from '$lib/components/ui/Icon.svelte';
  import { copyFor } from '$lib/i18n';
  import { app, confirmModal } from '$lib/stores/app.svelte';
  import {
    conn,
    fetchBackendState,
    refreshBackendModels,
    removeBackendModel,
    updateBackendConfig,
    updateBackendRoutes,
  } from '$lib/stores/connection.svelte';
  import ModelPicker from './ModelPicker.svelte';
  import ModelMetadataPanel from './ModelMetadataPanel.svelte';
  import Dropdown from '$lib/components/ui/Dropdown.svelte';
  import { selectableProviders } from '$lib/providerEnabled';
  import { cardName } from '$lib/settings/modelCards';

  const copy = $derived(copyFor(app.locale));

  let backendBusy = $state(false);
  let backendMsg = $state('');
  let backendMsgKind = $state<'idle' | 'ok' | 'error'>('idle');
  let backendProviderDraft = $state('');
  let backendModelDraft = $state('');
  let backendSyncedProviderId = $state('');
  let oracleProviderDraft = $state('');
  let oracleModelDraft = $state('');
  let oracleRouteBusy = $state(false);
  let oracleRouteMsg = $state('');
  let oracleRouteMsgKind = $state<'idle' | 'ok' | 'error'>('idle');
  let visionProviderDraft = $state('');
  let visionModelDraft = $state('');
  let ocrProviderDraft = $state('');
  let ocrModelDraft = $state('');
  let titleProviderDraft = $state('');
  let titleModelDraft = $state('');
  let decisionProviderDraft = $state('');
  let decisionModelDraft = $state('');
  // Its own busy/message pair, like the oracle card: one shared `routeMsg`
  // printed the save of another workload under this card too.
  let decisionRouteBusy = $state(false);
  let decisionRouteMsg = $state('');
  let decisionRouteMsgKind = $state<'idle' | 'ok' | 'error'>('idle');
  // The reviewer's bar, as text so an empty box means "the shared default".
  let decisionThresholdDraft = $state('');
  let routeBusy = $state(false);
  let routeMsg = $state('');
  let routeMsgKind = $state<'idle' | 'ok' | 'error'>('idle');

  const BACKEND_CUSTOM_MODEL = '__custom__';

  const selectedBackendProvider = $derived(
    conn.backend?.providers.find((provider) => provider.id === backendProviderDraft)
      ?? conn.backend?.providers.find((provider) => provider.id === conn.backend?.activeProviderId)
      ?? null
  );
  // A provider that is switched off is not a choice (lote 163): the shared
  // rule first, then the configured-or-active rule this screen already had.
  const configuredBackendProviders = $derived(
    selectableProviders(conn.backend?.providers).filter(
      (provider) =>
        provider.configured !== false || provider.id === conn.backend?.activeProviderId,
    )
  );
  const visionCapableProviders = $derived(
    configuredBackendProviders.filter((p) => p.visionCapable)
  );
  const selectedBackendModels = $derived(selectedBackendProvider?.models ?? []);
  const backendModelPresetValue = $derived(
    selectedBackendModels.includes(backendModelDraft) ? backendModelDraft : BACKEND_CUSTOM_MODEL
  );

  // Follow the server's active provider/model only when THAT changes. Every
  // save refreshes `conn.backend`, and resetting the form on each refresh threw
  // the user back to the active model right after saving a limit for another.
  let lastActiveKey = '';
  $effect(() => {
    const activeProviderId = conn.backend?.activeProviderId;
    if (!activeProviderId) return;
    const activeModel = conn.backend?.activeModel ?? '';
    const key = `${activeProviderId}:${activeModel}`;
    if (key === lastActiveKey) return;
    lastActiveKey = key;
    backendProviderDraft = activeProviderId;
    backendModelDraft = activeModel;
    backendMsg = '';
    backendMsgKind = 'idle';
    backendSyncedProviderId = activeProviderId;
  });


  $effect(() => {
    const provider = selectedBackendProvider;
    if (!provider) return;
    if (backendSyncedProviderId === provider.id) return;

    backendModelDraft = provider.activeModel ?? provider.models[0] ?? '';
    backendMsg = '';
    backendMsgKind = 'idle';
    backendSyncedProviderId = provider.id;
  });

  $effect(() => {
    const configured = conn.backend?.configuredOracleProviderId;
    oracleProviderDraft = configured ?? '';
    oracleModelDraft = conn.backend?.configuredOracleModel ?? '';
    visionProviderDraft = conn.backend?.configuredVisionProviderId ?? '';
    visionModelDraft = conn.backend?.configuredVisionModel ?? '';
    ocrProviderDraft = conn.backend?.configuredOcrProviderId ?? '';
    ocrModelDraft = conn.backend?.configuredOcrModel ?? '';
    titleProviderDraft = conn.backend?.configuredTitleProviderId ?? '';
    titleModelDraft = conn.backend?.configuredTitleModel ?? '';
    decisionProviderDraft = conn.backend?.configuredDecisionProviderId ?? '';
    decisionModelDraft = conn.backend?.configuredDecisionModel ?? '';
    decisionThresholdDraft = conn.backend?.decisionThreshold?.toString() ?? '';
  });

  async function selectActiveProviderAndModel() {
    if (!backendProviderDraft) return;
    backendBusy = true;
    backendMsg = '';
    backendMsgKind = 'idle';
    try {
      await updateBackendConfig(backendProviderDraft, {
        modelName: backendModelDraft,
      });
      backendMsg = copy.routingActiveSaved;
      backendMsgKind = 'ok';
    } catch (error) {
      backendMsg = (error as Error).message;
      backendMsgKind = 'error';
    } finally {
      backendBusy = false;
    }
  }

  async function refreshSelectedBackendModels() {
    if (!backendProviderDraft) return;
    backendBusy = true;
    backendMsg = '';
    backendMsgKind = 'idle';
    try {
      await refreshBackendModels(backendProviderDraft);
      backendMsg = copy.routingModelsRefreshed;
      backendMsgKind = 'ok';
      backendModelDraft = conn.backend?.providers.find((provider) => provider.id === backendProviderDraft)?.activeModel ?? backendModelDraft;
    } catch (error) {
      backendMsg = (error as Error).message;
      backendMsgKind = 'error';
    } finally {
      backendBusy = false;
    }
  }

  function removeSelectedModel() {
    if (!backendProviderDraft || backendModelPresetValue === BACKEND_CUSTOM_MODEL) return;
    confirmModal(copy.routingRemoveModelConfirm.replace('{model}', backendModelPresetValue), () => void executeRemoveSelectedModel());
  }

  async function executeRemoveSelectedModel() {
    backendBusy = true;
    backendMsg = '';
    backendMsgKind = 'idle';
    try {
      await removeBackendModel(backendProviderDraft, backendModelPresetValue);
      backendMsg = copy.routingModelRemoved;
      backendMsgKind = 'ok';
      backendModelDraft = conn.backend?.providers.find((provider) => provider.id === backendProviderDraft)?.activeModel ?? backendModelDraft;
    } catch (error) {
      backendMsg = (error as Error).message;
      backendMsgKind = 'error';
    } finally {
      backendBusy = false;
    }
  }

  async function applyOracleRoute() {
    if (oracleProviderDraft && !oracleModelDraft) {
      oracleRouteMsg = copy.pickModelForOracle;
      oracleRouteMsgKind = 'error';
      return;
    }
    oracleRouteBusy = true;
    oracleRouteMsg = '';
    oracleRouteMsgKind = 'idle';
    try {
      await updateBackendRoutes({
        oracleProviderId: oracleProviderDraft,
        oracleModel: oracleProviderDraft ? oracleModelDraft : '',
      });
      oracleRouteMsg = copy.routingOracleSaved;
      oracleRouteMsgKind = 'ok';
    } catch (error) {
      oracleRouteMsg = (error as Error).message;
      oracleRouteMsgKind = 'error';
    } finally {
      oracleRouteBusy = false;
    }
  }

  async function applyVisionRoute() {
    if (visionProviderDraft && !visionModelDraft) {
      routeMsg = copy.pickModelForVision;
      routeMsgKind = 'error';
      return;
    }
    routeBusy = true;
    routeMsg = '';
    routeMsgKind = 'idle';
    try {
      await updateBackendRoutes({
        visionProviderId: visionProviderDraft,
        visionModel: visionProviderDraft ? visionModelDraft : '',
      });
      routeMsg = 'Vision provider updated';
      routeMsgKind = 'ok';
    } catch (error) {
      routeMsg = (error as Error).message;
      routeMsgKind = 'error';
    } finally {
      routeBusy = false;
    }
  }

  async function applyOcrRoute() {
    if (ocrProviderDraft && !ocrModelDraft) {
      routeMsg = copy.pickModelForOcr;
      routeMsgKind = 'error';
      return;
    }
    routeBusy = true;
    routeMsg = '';
    routeMsgKind = 'idle';
    try {
      await updateBackendRoutes({
        ocrProviderId: ocrProviderDraft,
        ocrModel: ocrProviderDraft ? ocrModelDraft : '',
      });
      routeMsg = 'OCR provider updated';
      routeMsgKind = 'ok';
    } catch (error) {
      routeMsg = (error as Error).message;
      routeMsgKind = 'error';
    } finally {
      routeBusy = false;
    }
  }

  async function applyDecisionRoute() {
    if (decisionProviderDraft && !decisionModelDraft) {
      decisionRouteMsg = copy.pickModelForDecision;
      decisionRouteMsgKind = 'error';
      return;
    }
    // An unparseable or out-of-range bar would silently turn every review into
    // a coin toss, so it is refused before the request goes out.
    const threshold = decisionThresholdDraft.trim() === ''
      ? undefined
      : Number(decisionThresholdDraft.replace(',', '.'));
    if (threshold !== undefined && (!Number.isFinite(threshold) || threshold <= 0 || threshold >= 1)) {
      decisionRouteMsg = copy.decisionThresholdRange;
      decisionRouteMsgKind = 'error';
      return;
    }
    decisionRouteBusy = true;
    decisionRouteMsg = '';
    decisionRouteMsgKind = 'idle';
    try {
      await updateBackendRoutes({
        decisionProviderId: decisionProviderDraft,
        decisionModel: decisionProviderDraft ? decisionModelDraft : '',
        ...(threshold === undefined ? {} : { decisionThreshold: threshold }),
      });
      decisionRouteMsg = copy.autoReviewerUpdated;
      decisionRouteMsgKind = 'ok';
    } catch (error) {
      decisionRouteMsg = (error as Error).message;
      decisionRouteMsgKind = 'error';
    } finally {
      decisionRouteBusy = false;
    }
  }

  async function applyTitleRoute() {
    if (titleProviderDraft && !titleModelDraft) {
      routeMsg = copy.pickModelForTitle;
      routeMsgKind = 'error';
      return;
    }
    routeBusy = true;
    routeMsg = '';
    routeMsgKind = 'idle';
    try {
      await updateBackendRoutes({
        titleProviderId: titleProviderDraft,
        titleModel: titleProviderDraft ? titleModelDraft : '',
      });
      routeMsg = 'Title provider updated';
      routeMsgKind = 'ok';
    } catch (error) {
      routeMsg = (error as Error).message;
      routeMsgKind = 'error';
    } finally {
      routeBusy = false;
    }
  }
</script>

<section class="card">
  <div class="card-label">{copy.activeProvider}</div>

  {#if conn.backend}
    <div class="field">
      <label class="flabel" for="backend-provider">{copy.activeProvider}</label>
      <Dropdown
        options={configuredBackendProviders.map(provider => ({
          value: provider.id,
          label: `${provider.label} · ${provider.source}`
        }))}
        value={backendProviderDraft}
        onchange={(v) => backendProviderDraft = v}
      />
    </div>

    <div class="field">
      <label class="flabel" for="backend-model-preset">{copy.modelFromCore}</label>
      {#if selectedBackendModels.length > 0}
        <div class="preset-row">
          <div class="select-wrap">
            <Dropdown
              options={[
                ...selectedBackendModels.map(model => ({
                  value: model,
                  label: cardName(conn.backend?.providers, backendProviderDraft, model) ?? model,
                })),
                { value: BACKEND_CUSTOM_MODEL, label: 'Custom / manual…' }
              ]}
              value={backendModelPresetValue}
              onchange={(v) => {
                if (v !== BACKEND_CUSTOM_MODEL) backendModelDraft = v;
              }}
            />
          </div>
          <button
            class="preset-btn"
            type="button"
            onclick={removeSelectedModel}
            disabled={backendModelPresetValue === BACKEND_CUSTOM_MODEL || backendBusy}
            title={copy.routingRemoveModelTitle}
          >
            <Icon name="trash" size={14} />
          </button>
        </div>
        <div class="hint-box">
          {copy.chooseModelHint}
        </div>
      {/if}
      <input
        id="backend-model"
        class="finput"
        bind:value={backendModelDraft}
        placeholder="google/gemma-4-26b-a4b-it:free"
      />
    </div>

    <!-- Every fact about the model picked above, with where each one comes
         from. Replaces the two separate context/output fields. -->
    <ModelMetadataPanel
      providerId={backendProviderDraft}
      model={backendModelDraft}
      onsaved={() => void fetchBackendState()}
    />

    {#if selectedBackendProvider}
      <div class="backend-grid">
        <div class="backend-chip">
          <span class="chip-k">Endpoint</span>
          <span class="chip-v">{selectedBackendProvider.baseUrl}</span>
        </div>
        <div class="backend-chip">
          <span class="chip-k">Engine</span>
          <span class="chip-v">{selectedBackendProvider.provider}</span>
        </div>
        <div class="backend-chip">
          <span class="chip-k">Vision</span>
          <span class="chip-v">{selectedBackendProvider.visionSupported ? 'Yes' : 'No'}</span>
        </div>
        <div class="backend-chip">
          <span class="chip-k">Auth</span>
          <span class="chip-v">{selectedBackendProvider.apiKeyConfigured ? 'Configured' : 'Local / none'}</span>
        </div>
        <div class="backend-chip">
          <span class="chip-k">Outbound</span>
          <span class="chip-v">{conn.backend.allowOutboundApi ? 'Enabled' : 'Local-first'}</span>
        </div>
      </div>
    {/if}

    <div class="input-row">
      <button
        class="test-btn"
        onclick={refreshSelectedBackendModels}
        disabled={backendBusy || !backendProviderDraft}
      >
        {backendBusy ? copy.refreshing : copy.refreshModels}
      </button>
    </div>

    {#if backendMsg}
      <div class="conn-status" class:s-ok={backendMsgKind === 'ok'} class:s-err={backendMsgKind === 'error'}>
        {backendMsg}
      </div>
    {/if}
  {:else}
    <div class="conn-status">{copy.addProviderFirst}</div>
  {/if}
</section>

{#if conn.backend}
  <section class="card">
    <div class="card-label">{copy.oracleProvider}</div>
    <p class="hint-box" style="margin:0">{copy.oracleDesc}</p>
    <div class="field">
      <label class="flabel" for="oracle-provider-select">Provider</label>
      <div class="select-wrap">
        <Dropdown
          options={[
            { value: '', label: copy.disabled },
            ...configuredBackendProviders.map(p => ({
              value: p.id,
              label: `${p.label} (${p.id})`
            }))
          ]}
          value={oracleProviderDraft}
          onchange={(v) => oracleProviderDraft = v}
        />
      </div>
    </div>
    {#if oracleProviderDraft}
      <div class="field">
        <label class="flabel">{copy.model}</label>
        <ModelPicker
          bind:provider={oracleProviderDraft}
          workload="oracle"
          bind:value={oracleModelDraft}
          candidateModels={conn.caps?.workloads?.oracle?.candidateModels ?? []}
        />
      </div>
    {/if}
    <div class="input-row">
      <button
        class="test-btn"
        onclick={applyOracleRoute}
        disabled={oracleRouteBusy}
      >
        {oracleRouteBusy ? copy.applying : copy.applyOracleRoute}
      </button>
    </div>
    {#if oracleRouteMsg}
      <div class="conn-status" class:s-ok={oracleRouteMsgKind === 'ok'} class:s-err={oracleRouteMsgKind === 'error'}>
        {oracleRouteMsg}
      </div>
    {/if}
  </section>
{/if}

{#if conn.backend}
  <!-- P4 — the `auto`-mode reviewer: a decision model, not a chat model. It
       has no fallback to the active provider (judging risk with the chat
       model would change cost and latency), so an empty provider is a real
       value: no reviewer, and High actions pass as before. -->
  <section class="card">
    <div class="card-label">{copy.autoReviewerRouting}</div>
    <p class="hint-box" style="margin:0">{copy.autoReviewerDesc}</p>
    <div class="field">
      <label class="flabel" for="decision-provider-select">{copy.pickModelForDecision}</label>
      <div class="select-wrap">
        <Dropdown
          options={[
            { value: '', label: copy.disabled },
            ...configuredBackendProviders.map(p => ({
              value: p.id,
              label: `${p.label} (${p.id})`
            }))
          ]}
          value={decisionProviderDraft}
          onchange={(v) => decisionProviderDraft = v}
        />
      </div>
    </div>
    {#if decisionProviderDraft}
      <div class="field">
        <label class="flabel">{copy.routingDecisionModel}</label>
        <ModelPicker
          bind:provider={decisionProviderDraft}
          workload="decision"
          bind:value={decisionModelDraft}
          candidateModels={conn.caps?.workloads?.decision?.candidateModels ?? []}
        />
      </div>
    {/if}
    {#if decisionProviderDraft}
      <div class="field">
        <label class="flabel" for="decision-threshold">{copy.decisionThresholdLabel}</label>
        <input
          id="decision-threshold"
          class="finput"
          bind:value={decisionThresholdDraft}
          placeholder="0.5"
          inputmode="decimal"
        />
        <div class="hint-box">{copy.decisionThresholdHint}</div>
      </div>
    {/if}
    <div class="input-row">
      <button class="test-btn" onclick={applyDecisionRoute} disabled={decisionRouteBusy}>
        {decisionRouteBusy ? copy.saving : copy.saveDecision}
      </button>
    </div>
    {#if decisionRouteMsg}
      <div class="conn-status" class:s-ok={decisionRouteMsgKind === 'ok'} class:s-err={decisionRouteMsgKind === 'error'}>
        {decisionRouteMsg}
      </div>
    {/if}
  </section>
{/if}

{#if conn.backend}
  <section class="card">
    <div class="card-label">{copy.visionOcrRouting}</div>
    <p class="hint-box" style="margin:0">{copy.visionOcrDesc}</p>
    <div class="field">
      <label class="flabel" for="vision-provider-select">{copy.pickModelForVision}</label>
      <div class="select-wrap">
        <Dropdown
          options={[
            { value: '', label: copy.autoUseAgent },
            ...visionCapableProviders.map(p => ({
              value: p.id,
              label: `${p.label} (${p.id})`
            }))
          ]}
          value={visionProviderDraft}
          onchange={(v) => visionProviderDraft = v}
        />
      </div>
    </div>
    {#if visionProviderDraft}
      <div class="field">
        <label class="flabel">{copy.routingVisionModel}</label>
        <ModelPicker
          bind:provider={visionProviderDraft}
          workload="vision"
          bind:value={visionModelDraft}
          candidateModels={conn.caps?.workloads?.vision?.candidateModels ?? []}
        />
      </div>
    {/if}
    <div class="field">
      <label class="flabel" for="ocr-provider-select">{copy.pickModelForOcr}</label>
      <div class="select-wrap">
        <Dropdown
          options={[
            { value: '', label: copy.autoUseAgent },
            ...configuredBackendProviders.map(p => ({
              value: p.id,
              label: `${p.label} (${p.id})`
            }))
          ]}
          value={ocrProviderDraft}
          onchange={(v) => ocrProviderDraft = v}
        />
      </div>
    </div>
    {#if ocrProviderDraft}
      <div class="field">
        <label class="flabel">{copy.routingOcrModel}</label>
        <ModelPicker
          bind:provider={ocrProviderDraft}
          workload="ocr"
          bind:value={ocrModelDraft}
          candidateModels={conn.caps?.workloads?.ocr?.candidateModels ?? []}
        />
      </div>
    {/if}
    <div class="field">
      <label class="flabel" for="title-provider-select">{copy.pickModelForTitle}</label>
      <div class="select-wrap">
        <Dropdown
          options={[
            { value: '', label: copy.autoUseAgent },
            ...configuredBackendProviders.map(p => ({
              value: p.id,
              label: `${p.label} (${p.id})`
            }))
          ]}
          value={titleProviderDraft}
          onchange={(v) => titleProviderDraft = v}
        />
      </div>
    </div>
    {#if titleProviderDraft}
      <div class="field">
        <label class="flabel">{copy.routingTitleModel}</label>
        <ModelPicker
          bind:provider={titleProviderDraft}
          workload="title"
          bind:value={titleModelDraft}
          candidateModels={conn.caps?.workloads?.title?.candidateModels ?? []}
        />
      </div>
    {/if}
    <div class="input-row">
      <button class="test-btn" onclick={applyVisionRoute} disabled={routeBusy}>
        {routeBusy ? copy.saving : copy.saveVision}
      </button>
      <button class="test-btn" onclick={applyOcrRoute} disabled={routeBusy}>
        {routeBusy ? copy.saving : copy.saveOcr}
      </button>
      <button class="test-btn" onclick={applyTitleRoute} disabled={routeBusy}>
        {routeBusy ? copy.saving : copy.saveTitle}
      </button>
    </div>
    {#if routeMsg}
      <div class="conn-status" class:s-ok={routeMsgKind === 'ok'} class:s-err={routeMsgKind === 'error'}>
        {routeMsg}
      </div>
    {/if}
  </section>
{/if}
