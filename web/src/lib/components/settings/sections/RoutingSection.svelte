<script lang="ts">
  import { copyFor } from '$lib/i18n';
  import { app } from '$lib/stores/app.svelte';
  import {
    conn,
    refreshBackendModels,
    removeProvider,
    removeBackendModel,
    updateBackendConfig,
    updateBackendRoutes,
    serverFetch,
    effectiveServerUrl,
  } from '$lib/stores/connection.svelte';
  import ModelPicker from './ModelPicker.svelte';

  const copy = $derived(copyFor(app.locale));

  let backendBusy = $state(false);
  let backendMsg = $state('');
  let backendMsgKind = $state<'idle' | 'ok' | 'error'>('idle');
  let backendProviderDraft = $state('');
  let backendModelDraft = $state('');
  let backendBaseUrlDraft = $state('');
  let backendEngineDraft = $state('');
  let backendApiKeyDraft = $state('');
  let backendApiKeyEnvDraft = $state('');
  let backendSecretMode = $state<'keep' | 'inline' | 'env'>('keep');
  let backendSyncedProviderId = $state('');
  let modelContextDraft = $state('');
  let backendEffortDraft = $state('');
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
  let routeBusy = $state(false);
  let routeMsg = $state('');
  let routeMsgKind = $state<'idle' | 'ok' | 'error'>('idle');

  const BACKEND_CUSTOM_MODEL = '__custom__';

  const selectedBackendProvider = $derived(
    conn.backend?.providers.find((provider) => provider.id === backendProviderDraft)
      ?? conn.backend?.providers.find((provider) => provider.id === conn.backend?.activeProviderId)
      ?? null
  );
  const configuredBackendProviders = $derived(
    conn.backend?.providers.filter((provider) =>
      provider.configured !== false || provider.id === conn.backend?.activeProviderId
    ) ?? []
  );
  // Vision route: only providers with at least one vision-capable model.
  const visionCapableProviders = $derived(
    configuredBackendProviders.filter((p) => p.visionCapable)
  );
  const selectedBackendModels = $derived(selectedBackendProvider?.models ?? []);
  const backendModelPresetValue = $derived(
    selectedBackendModels.includes(backendModelDraft) ? backendModelDraft : BACKEND_CUSTOM_MODEL
  );

  $effect(() => {
    const activeProviderId = conn.backend?.activeProviderId;
    if (!activeProviderId) return;
    backendProviderDraft = activeProviderId;
    backendModelDraft = conn.backend?.activeModel ?? '';
    const activeProvider = conn.backend?.providers.find((provider) => provider.id === activeProviderId);
    backendBaseUrlDraft = activeProvider?.baseUrl ?? '';
    backendEngineDraft = activeProvider?.provider ?? '';
    backendApiKeyDraft = '';
    backendApiKeyEnvDraft = activeProvider?.apiKeyEnv ?? '';
    backendSecretMode = activeProvider?.apiKeyEnv ? 'env' : 'keep';
    const activeModel = conn.backend?.activeModel ?? '';
    const ctxSizes = activeProvider?.modelContextSizes ?? {};
    modelContextDraft = ctxSizes[activeModel] ? String(ctxSizes[activeModel]) : '';
    backendEffortDraft = activeProvider?.reasoningEffort ?? '';
    backendMsg = '';
    backendMsgKind = 'idle';
    backendSyncedProviderId = activeProviderId;
  });

  $effect(() => {
    const provider = selectedBackendProvider;
    if (!provider) return;
    if (backendSyncedProviderId === provider.id) return;

    backendModelDraft = provider.activeModel ?? provider.models[0] ?? '';
    backendBaseUrlDraft = provider.baseUrl ?? '';
    backendEngineDraft = provider.provider ?? '';
    backendApiKeyDraft = '';
    backendApiKeyEnvDraft = provider.apiKeyEnv ?? '';
    backendSecretMode = provider.apiKeyEnv ? 'env' : (provider.apiKeyConfigured ? 'keep' : 'keep');
    backendEffortDraft = provider.reasoningEffort ?? '';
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
  });

  function onBackendModelPresetChange(event: Event) {
    const value = (event.currentTarget as HTMLSelectElement).value;
    if (value === BACKEND_CUSTOM_MODEL) return;
    backendModelDraft = value;
  }

  async function applyBackendSelection() {
    if (!backendProviderDraft) return;
    backendBusy = true;
    backendMsg = '';
    backendMsgKind = 'idle';
    try {
      await updateBackendConfig(backendProviderDraft, {
        provider: backendEngineDraft,
        baseUrl: backendBaseUrlDraft,
        modelName: backendModelDraft,
        apiKey: backendSecretMode === 'inline' ? backendApiKeyDraft : (backendSecretMode === 'env' ? '' : undefined),
        apiKeyEnv: backendSecretMode === 'env' ? backendApiKeyEnvDraft : (backendSecretMode === 'inline' ? '' : undefined),
        reasoningEffort: backendEffortDraft,
      });
      backendMsg = 'Backend actualizado';
      backendMsgKind = 'ok';
      backendApiKeyDraft = '';
      if (backendSecretMode !== 'env') backendApiKeyEnvDraft = '';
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
      backendMsg = 'Modelos actualizados';
      backendMsgKind = 'ok';
      backendModelDraft = conn.backend?.providers.find((provider) => provider.id === backendProviderDraft)?.activeModel ?? backendModelDraft;
    } catch (error) {
      backendMsg = (error as Error).message;
      backendMsgKind = 'error';
    } finally {
      backendBusy = false;
    }
  }

  async function removeSelectedModel() {
    if (!backendProviderDraft || backendModelPresetValue === BACKEND_CUSTOM_MODEL) return;
    if (!confirm(`¿Eliminar '${backendModelPresetValue}' de la lista de modelos?`)) return;
    backendBusy = true;
    backendMsg = '';
    backendMsgKind = 'idle';
    try {
      await removeBackendModel(backendProviderDraft, backendModelPresetValue);
      backendMsg = 'Modelo eliminado';
      backendMsgKind = 'ok';
      backendModelDraft = conn.backend?.providers.find((provider) => provider.id === backendProviderDraft)?.activeModel ?? backendModelDraft;
    } catch (error) {
      backendMsg = (error as Error).message;
      backendMsgKind = 'error';
    } finally {
      backendBusy = false;
    }
  }

  async function saveModelContext() {
    const v = parseInt(modelContextDraft, 10);
    if (!Number.isFinite(v) || v <= 0) return;
    if (!backendProviderDraft || !backendModelDraft) return;
    const baseUrl = effectiveServerUrl();
    try {
      const res = await serverFetch(`${baseUrl}/api/backend/set-model-context`, {
        method: 'POST',
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify({ providerId: backendProviderDraft, model: backendModelDraft, contextTokens: v }),
      });
      if (!res.ok) throw new Error(`HTTP ${res.status}`);
      await refreshBackendModels(backendProviderDraft);
      backendMsg = `Contexto de '${backendModelDraft}' = ${v} tokens`;
      backendMsgKind = 'ok';
    } catch (error) {
      backendMsg = (error as Error).message;
      backendMsgKind = 'error';
    }
  }

  async function clearModelContext() {
    if (!backendProviderDraft || !backendModelDraft) return;
    const baseUrl = effectiveServerUrl();
    try {
      const res = await serverFetch(`${baseUrl}/api/backend/set-model-context`, {
        method: 'POST',
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify({ providerId: backendProviderDraft, model: backendModelDraft, contextTokens: null }),
      });
      if (!res.ok) throw new Error(`HTTP ${res.status}`);
      await refreshBackendModels(backendProviderDraft);
      modelContextDraft = '';
      backendMsg = `Contexto de '${backendModelDraft}' borrado (auto)`;
      backendMsgKind = 'ok';
    } catch (error) {
      backendMsg = (error as Error).message;
      backendMsgKind = 'error';
    }
  }

  async function confirmRemove(id: string) {
    if (!confirm(copy.disconnect + ' ' + id + '?')) return;
    backendBusy = true;
    backendMsg = '';
    backendMsgKind = 'idle';
    try {
      await removeProvider(id);
      backendMsg = `${copy.providerDisconnected}: '${id}'`;
      backendMsgKind = 'ok';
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
      oracleRouteMsg = 'Oracle provider actualizado';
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
      <label class="flabel" for="backend-provider">Provider activo</label>
      <select id="backend-provider" class="finput" bind:value={backendProviderDraft}>
        {#each configuredBackendProviders as provider}
          <option value={provider.id}>
            {provider.label} · {provider.source}
          </option>
        {/each}
      </select>
    </div>

    <div class="field">
      <label class="flabel" for="backend-model-preset">{copy.modelFromCore}</label>
      {#if selectedBackendModels.length > 0}
        <div class="preset-row">
          <div class="select-wrap">
            <select
              id="backend-model-preset"
              class="finput fselect"
              value={backendModelPresetValue}
              onchange={onBackendModelPresetChange}
            >
              {#each selectedBackendModels as model}
                <option value={model}>{model}</option>
              {/each}
              <option value={BACKEND_CUSTOM_MODEL}>Custom / manual…</option>
            </select>
          </div>
          <button
            class="preset-btn"
            type="button"
            onclick={removeSelectedModel}
            disabled={backendModelPresetValue === BACKEND_CUSTOM_MODEL || backendBusy}
            title="Eliminar este modelo de la lista"
          >
            🗑
          </button>
        </div>
        <div class="hint-box">
          Elige un modelo anunciado por el core o escribe uno manualmente abajo.
        </div>
      {/if}
      <input
        id="backend-model"
        class="finput"
        bind:value={backendModelDraft}
        placeholder="google/gemma-4-26b-a4b-it:free"
      />
    </div>

    <div class="field">
      <label class="flabel" for="backend-context">Contexto (tokens)</label>
      <div class="preset-row">
        <input
          id="backend-context"
          class="finput"
          type="number"
          min="1"
          bind:value={modelContextDraft}
          placeholder="auto"
        />
        <button
          class="preset-btn"
          type="button"
          onclick={saveModelContext}
          disabled={!modelContextDraft || parseInt(modelContextDraft, 10) <= 0}
        >
          Guardar
        </button>
        <button
          class="preset-btn"
          type="button"
          onclick={clearModelContext}
          disabled={!modelContextDraft}
        >
          Limpiar
        </button>
      </div>
      <div class="hint-box">
        Tamaño de ventana de contexto para el modelo activo. Vacío = auto (models.dev).
      </div>
    </div>

    <div class="field">
      <label class="flabel" for="backend-effort">Esfuerzo de razonamiento</label>
      <div class="select-wrap">
        <select id="backend-effort" class="finput fselect" bind:value={backendEffortDraft}>
          <option value="">Auto (por defecto del provider)</option>
          <option value="none">Desactivado</option>
          <option value="low">Bajo</option>
          <option value="medium">Medio</option>
          <option value="high">Alto</option>
        </select>
      </div>
      <div class="hint-box">
        Cuánto "piensa" el modelo antes de responder. Se traduce por provider. Se aplica con «{copy.applyBackend}».
      </div>
    </div>

    <div class="field">
      <label class="flabel" for="backend-engine">{copy.providerEngine}</label>
      <div class="select-wrap">
        <select id="backend-engine" class="finput" bind:value={backendEngineDraft}>
          <option value="openai_compat">OpenAI-compatible</option>
          <option value="anthropic_compat">Anthropic-compatible</option>
          <option value="ollama">Ollama</option>
          <option value="llamacpp">llama.cpp</option>
          <option value="lmstudio">LM Studio</option>
          <option value="openrouter">OpenRouter</option>
        </select>
      </div>
    </div>

    <div class="field">
      <label class="flabel" for="backend-base-url">{copy.backendEndpoint}</label>
      <input
        id="backend-base-url"
        class="finput"
        bind:value={backendBaseUrlDraft}
        placeholder="https://openrouter.ai/api/v1"
      />
    </div>

    <div class="field">
      <div class="flabel">{copy.backendSecretEnv}</div>
      <div class="preset-row">
        <button
          class="preset-btn"
          class:active-pill={backendSecretMode === 'keep'}
          type="button"
          onclick={() => backendSecretMode = 'keep'}
        >
          {copy.keepCurrent}
        </button>
        <button
          class="preset-btn"
          class:active-pill={backendSecretMode === 'env'}
          type="button"
          onclick={() => backendSecretMode = 'env'}
        >
          {copy.envVar}
        </button>
        <button
          class="preset-btn"
          class:active-pill={backendSecretMode === 'inline'}
          type="button"
          onclick={() => backendSecretMode = 'inline'}
        >
          {copy.inlineKey}
        </button>
      </div>
      {#if backendSecretMode === 'env'}
        <input
          id="backend-api-key-env"
          class="finput"
          bind:value={backendApiKeyEnvDraft}
          placeholder="OPENROUTER_API_KEY"
        />
        <div class="hint-box">{copy.serverSecretEnvHint}</div>
      {:else if backendSecretMode === 'inline'}
        <input
          id="backend-api-key"
          class="finput"
          type="password"
          bind:value={backendApiKeyDraft}
          placeholder="•••••"
        />
        <div class="hint-box">{copy.serverSecretInlineHint}</div>
      {:else}
        <div class="hint-box">
          {#if selectedBackendProvider?.apiKeyEnv}
            {copy.secretMasked} {copy.viaEnvVar} <code>{selectedBackendProvider.apiKeyEnv}</code>.
          {:else if selectedBackendProvider?.apiKeyConfigured}
            {copy.secretMasked} {copy.alreadyConfigured}
          {:else}
            {copy.noBackendSecret}
          {/if}
        </div>
      {/if}
    </div>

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
      <button
        class="test-btn"
        onclick={applyBackendSelection}
        disabled={backendBusy}
      >
        {backendBusy ? copy.applying : copy.applyBackend}
      </button>
      <button
        class="btn-danger"
        type="button"
        onclick={() => confirmRemove(backendProviderDraft)}
        disabled={backendBusy || !backendProviderDraft || configuredBackendProviders.length <= 1}
      >
        {copy.disconnect}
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
        <select
          id="oracle-provider-select"
          class="finput"
          bind:value={oracleProviderDraft}
        >
          <option value="">{copy.disabled}</option>
          {#each configuredBackendProviders as p}
            <option value={p.id}>{p.label} ({p.id})</option>
          {/each}
        </select>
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
  <section class="card">
    <div class="card-label">{copy.visionOcrRouting}</div>
    <p class="hint-box" style="margin:0">{copy.visionOcrDesc}</p>
    <div class="field">
      <label class="flabel" for="vision-provider-select">{copy.pickModelForVision}</label>
      <div class="select-wrap">
        <select id="vision-provider-select" class="finput" bind:value={visionProviderDraft}>
          <option value="">{copy.autoUseAgent}</option>
          {#each visionCapableProviders as p}
            <option value={p.id}>{p.label} ({p.id})</option>
          {/each}
        </select>
      </div>
    </div>
    {#if visionProviderDraft}
      <div class="field">
        <label class="flabel">'Vision model'</label>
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
        <select id="ocr-provider-select" class="finput" bind:value={ocrProviderDraft}>
          <option value="">{copy.autoUseAgent}</option>
          {#each configuredBackendProviders as p}
            <option value={p.id}>{p.label} ({p.id})</option>
          {/each}
        </select>
      </div>
    </div>
    {#if ocrProviderDraft}
      <div class="field">
        <label class="flabel">'OCR model'</label>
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
        <select id="title-provider-select" class="finput" bind:value={titleProviderDraft}>
          <option value="">{copy.autoUseAgent}</option>
          {#each configuredBackendProviders as p}
            <option value={p.id}>{p.label} ({p.id})</option>
          {/each}
        </select>
      </div>
    </div>
    {#if titleProviderDraft}
      <div class="field">
        <label class="flabel">'Title model'</label>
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
