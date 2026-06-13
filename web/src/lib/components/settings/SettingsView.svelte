<script lang="ts">
  import { copyFor } from '$lib/i18n';
  import { SUPPORTS_DIRECT_PROVIDER } from '$lib/runtime';
  import { app }                              from '$lib/stores/app.svelte';
  import {
    DIRECT_PROVIDER_PRESETS,
    addBackendProvider,
    applyDirectPreset,
    conn,
    isServerMode as isServerConnectionMode,
    probeServer,
    persistConfig,
    refreshBackendModels,
    removeProvider,
    updateBackendConfig,
    updateBackendRoutes,
  } from '$lib/stores/connection.svelte';
  import type { ConnectionMode }              from '$lib/types';

  // Persist config to localStorage whenever any field changes
  $effect(() => {
    // Read all fields so Svelte tracks them as dependencies
    void conn.config.mode;
    void conn.config.serverUrl;
    void conn.config.providerKind;
    void conn.config.directBaseUrl;
    void conn.config.apiKey;
    void conn.config.model;
    persistConfig();
  });

  function back() {
    app.mode = app.prevMode ?? 'chat';
  }

  const copy = $derived(copyFor(app.locale));

  const MODES = $derived(
    SUPPORTS_DIRECT_PROVIDER
      ? [
          { id: 'server' as ConnectionMode, label: copy.serverMode, desc: copy.serverModeDesc, icon: '⬡' },
          { id: 'direct' as ConnectionMode, label: copy.directApi,  desc: copy.directModeDesc, icon: '⬡' },
        ]
      : [
          { id: 'server' as ConnectionMode, label: copy.serverMode, desc: copy.serverModeDesc, icon: '⬡' },
        ]
  );

  const CAPS: { key: keyof import('$lib/types').ServerCapabilities; label: string }[] = [
    { key: 'chat',       label: 'Chat'          },
    { key: 'coder',      label: 'blazer-remote' },
    { key: 'fim',        label: 'Autocomplete'  },
    { key: 'vision',     label: 'Vision'        },
    { key: 'webSearch',  label: 'Web search'    },
    { key: 'oracleCall', label: 'OracleCall'    },
  ];

  let showKey = $state(false);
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
  let newProviderBusy = $state(false);
  let newProviderMsg = $state('');
  let newProviderMsgKind = $state<'idle' | 'ok' | 'error'>('idle');
  let newProviderId = $state('');
  let newProviderLabel = $state('');
  let newProviderBaseUrl = $state('http://localhost:11434/v1');
  let newProviderModel = $state('');
  let newProviderEngine = $state('openai_compat');
  let newProviderSource = $state<'local' | 'lan' | 'cloud'>('local');
  let newProviderApiKey = $state('');
  let newProviderApiKeyEnv = $state('');
  let modelContextDraft = $state('');
  let newProviderSecretMode = $state<'none' | 'inline' | 'env'>('none');
  let oracleProviderDraft = $state('');
  let oracleRouteBusy = $state(false);
  let oracleRouteMsg = $state('');
  let oracleRouteMsgKind = $state<'idle' | 'ok' | 'error'>('idle');

  let exaKey = $state('');
  let exaConfigured = $state(false);
  let exaSaving = $state(false);

  const BACKEND_CUSTOM_MODEL = '__custom__';

  const isServerMode = $derived(isServerConnectionMode(conn.config));

  type SettingsSection = 'connection' | 'providers' | 'routing' | 'capabilities';
  let activeSection = $state<SettingsSection>('connection');

  const NAV_SECTIONS = $derived(
    [
      { id: 'connection'   as SettingsSection, label: app.locale === 'en' ? 'Connection'   : 'Conexión'    },
      { id: 'providers'    as SettingsSection, label: app.locale === 'en' ? 'Providers'     : 'Providers'   },
      { id: 'routing'      as SettingsSection, label: app.locale === 'en' ? 'Routing'       : 'Routing'     },
      { id: 'capabilities' as SettingsSection, label: app.locale === 'en' ? 'Capabilities'  : 'Capacidades' },
    ].filter((s) => s.id === 'connection' || isServerMode)
  );

  $effect(() => {
    if (!SUPPORTS_DIRECT_PROVIDER && conn.config.mode !== 'server') {
      conn.config.mode = 'server';
    }
  });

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
    backendMsg = '';
    backendMsgKind = 'idle';
    backendSyncedProviderId = provider.id;
  });

  function onBackendModelPresetChange(event: Event) {
    const value = (event.currentTarget as HTMLSelectElement).value;
    if (value === BACKEND_CUSTOM_MODEL) return;
    backendModelDraft = value;
  }

  function applyNewProviderTemplate(template: 'blank-local' | 'blank-lan' | 'blank-cloud' | string) {
    newProviderMsg = '';
    newProviderMsgKind = 'idle';
    newProviderApiKey = '';
    newProviderApiKeyEnv = '';

    if (template === 'blank-local') {
      newProviderId = '';
      newProviderLabel = '';
      newProviderBaseUrl = 'http://localhost:11434/v1';
      newProviderModel = '';
      newProviderEngine = 'openai_compat';
      newProviderSource = 'local';
      newProviderSecretMode = 'none';
      return;
    }
    if (template === 'blank-lan') {
      newProviderId = '';
      newProviderLabel = '';
      newProviderBaseUrl = 'http://localhost:11434/v1';
      newProviderModel = '';
      newProviderEngine = 'openai_compat';
      newProviderSource = 'lan';
      newProviderSecretMode = 'none';
      return;
    }
    if (template === 'blank-cloud') {
      newProviderId = '';
      newProviderLabel = '';
      newProviderBaseUrl = 'https://api.example.com/v1';
      newProviderModel = '';
      newProviderEngine = 'openai_compat';
      newProviderSource = 'cloud';
      newProviderSecretMode = 'inline';
      return;
    }

    const preset = DIRECT_PROVIDER_PRESETS.find((item) => item.id === template);
    if (!preset) return;

    newProviderId = preset.id;
    newProviderLabel = preset.label;
    newProviderBaseUrl = preset.baseUrl;
    newProviderModel = preset.defaultModel;
    newProviderEngine = preset.provider ?? 'openai_compat';
    newProviderSource = preset.source ?? (preset.baseUrl.startsWith('https://') ? 'cloud' : 'local');
    newProviderApiKeyEnv = preset.apiKeyEnv ?? '';
    newProviderSecretMode = preset.apiKeyEnv ? 'env' : (newProviderSource === 'cloud' ? 'inline' : 'none');
  }

  async function createBackendProvider() {
    const providerId = newProviderId.trim().toLowerCase();
    const baseUrl = newProviderBaseUrl.trim();
    const model = newProviderModel.trim();

    newProviderMsg = '';
    newProviderMsgKind = 'idle';

    if (!providerId) {
      newProviderMsg = 'El ID del provider es obligatorio';
      newProviderMsgKind = 'error';
      return;
    }
    if (conn.backend?.providers.some((provider) => provider.id === providerId && provider.configured !== false)) {
      newProviderMsg = `Ya existe un provider con ID '${providerId}'`;
      newProviderMsgKind = 'error';
      return;
    }
    if (!baseUrl) {
      newProviderMsg = 'La URL base es obligatoria';
      newProviderMsgKind = 'error';
      return;
    }
    if (!model) {
      newProviderMsg = 'El modelo inicial es obligatorio';
      newProviderMsgKind = 'error';
      return;
    }

    newProviderBusy = true;
    try {
      await addBackendProvider({
        id: providerId,
        label: newProviderLabel.trim() || undefined,
        provider: newProviderEngine.trim() || undefined,
        source: newProviderSource,
        baseUrl,
        modelName: model,
        apiKey: newProviderSecretMode === 'inline' ? newProviderApiKey : undefined,
        apiKeyEnv: newProviderSecretMode === 'env' ? newProviderApiKeyEnv : undefined,
      });
      newProviderMsg = 'Provider añadido y activado';
      newProviderMsgKind = 'ok';
      newProviderApiKey = '';
      if (newProviderSecretMode !== 'env') newProviderApiKeyEnv = '';
    } catch (error) {
      newProviderMsg = (error as Error).message;
      newProviderMsgKind = 'error';
    } finally {
      newProviderBusy = false;
    }
  }

  async function confirmRemove(id: string) {
    if (!confirm((app.locale === 'en' ? 'Disconnect ' : 'Desconectar ') + id + '?')) return;
    backendBusy = true;
    backendMsg = '';
    backendMsgKind = 'idle';
    try {
      await removeProvider(id);
      backendMsg = app.locale === 'en' ? `Provider '${id}' disconnected` : `Provider '${id}' desconectado`;
      backendMsgKind = 'ok';
    } catch (error) {
      backendMsg = (error as Error).message;
      backendMsgKind = 'error';
    } finally {
      backendBusy = false;
    }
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

  async function saveModelContext() {
    const v = parseInt(modelContextDraft, 10);
    if (!Number.isFinite(v) || v <= 0) return;
    if (!backendProviderDraft || !backendModelDraft) return;
    const baseUrl = conn.config.serverUrl.replace(/\/$/, '');
    try {
      const res = await fetch(`${baseUrl}/api/backend/set-model-context`, {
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
    const baseUrl = conn.config.serverUrl.replace(/\/$/, '');
    try {
      const res = await fetch(`${baseUrl}/api/backend/set-model-context`, {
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

  $effect(() => {
    const configured = conn.backend?.configuredOracleProviderId;
    oracleProviderDraft = configured ?? '';
  });

  async function applyOracleRoute() {
    oracleRouteBusy = true;
    oracleRouteMsg = '';
    oracleRouteMsgKind = 'idle';
    try {
      await updateBackendRoutes({ oracleProviderId: oracleProviderDraft });
      oracleRouteMsg = 'Oracle provider actualizado';
      oracleRouteMsgKind = 'ok';
    } catch (error) {
      oracleRouteMsg = (error as Error).message;
      oracleRouteMsgKind = 'error';
    } finally {
      oracleRouteBusy = false;
    }
  }

  async function loadExaStatus() {
    const base = (conn.config.serverUrl ?? '').trim().replace(/\/$/, '');
    if (!base) return;
    try {
      const res = await fetch(`${base}/api/tools/exa-key`);
      if (res.ok) exaConfigured = (await res.json()).configured ?? false;
    } catch { /* ignore */ }
  }

  async function saveExaKey() {
    if (!exaKey.trim()) return;
    const base = (conn.config.serverUrl ?? '').trim().replace(/\/$/, '');
    if (!base) return;
    exaSaving = true;
    try {
      const res = await fetch(`${base}/api/tools/exa-key`, {
        method: 'PUT',
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify({ apiKey: exaKey.trim() }),
      });
      const body = await res.json();
      exaConfigured = body.configured ?? false;
      exaKey = '';
    } finally {
      exaSaving = false;
    }
  }

  async function clearExaKey() {
    const base = (conn.config.serverUrl ?? '').trim().replace(/\/$/, '');
    if (!base) return;
    try {
      const res = await fetch(`${base}/api/tools/exa-key`, { method: 'DELETE' });
      if (res.ok) exaConfigured = (await res.json()).configured ?? false;
    } catch { /* ignore */ }
  }

  $effect(() => {
    if (isServerMode) loadExaStatus();
  });
</script>

<div class="settings-view">
  <div class="s-header">
    <button class="back-btn" onclick={back}>
      <svg viewBox="0 0 16 16" fill="currentColor">
        <path fill-rule="evenodd" d="M15 8a.5.5 0 0 0-.5-.5H2.707l3.147-3.146a.5.5 0 1 0-.708-.708l-4 4a.5.5 0 0 0 0 .708l4 4a.5.5 0 0 0 .708-.708L2.707 8.5H14.5A.5.5 0 0 0 15 8"/>
      </svg>
      {copy.back}
    </button>
    <h1 class="s-title">{copy.settings}</h1>
  </div>

  <div class="s-layout">
    <nav class="s-nav">
      {#each NAV_SECTIONS as s}
        <button
          class="s-nav-item"
          class:active={activeSection === s.id}
          type="button"
          onclick={() => (activeSection = s.id)}
        >{s.label}</button>
      {/each}
    </nav>
    <div class="s-panel">

    {#if activeSection === 'connection'}
    <!-- ── Connection ── -->
    <section class="card">
      <div class="card-label">{copy.connection}</div>

      {#if SUPPORTS_DIRECT_PROVIDER}
        <div class="mode-grid">
          {#each MODES as m}
            <button
              class="mode-card"
              class:active={(m.id === 'direct' && conn.config.mode === 'direct') || (m.id === 'server' && conn.config.mode !== 'direct')}
              onclick={() => {
                conn.config.mode = m.id === 'direct' ? 'direct' : 'server';
                if (conn.config.mode === 'server' && !conn.config.serverUrl?.trim()) {
                  conn.config.serverUrl = 'http://localhost:8080';
                }
              }}
            >
              <div class="mc-label">{m.label}</div>
              <div class="mc-desc">{m.desc}</div>
            </button>
          {/each}
        </div>
      {:else}
        <div class="hint-box">
          {app.locale === 'en'
            ? 'This browser build always talks to a server. Use Tauri later if you want direct provider mode on the local machine.'
            : 'Esta build de navegador siempre habla con un server. Cuando llegue Tauri, ahí sí tendrá sentido el modo directo contra providers locales o remotos.'}
        </div>
      {/if}

      {#if isServerMode}
        <div class="field">
          <label class="flabel" for="srv-url">{copy.serverUrl}</label>
          <div class="input-row">
            <input
              id="srv-url"
              class="finput"
              bind:value={conn.config.serverUrl}
              placeholder="http://localhost:8080"
            />
            <button
              class="test-btn"
              onclick={probeServer}
              disabled={conn.status === 'connecting'}
            >
              {conn.status === 'connecting' ? '…' : copy.test}
            </button>
          </div>
          <div
            class="conn-status"
            class:s-ok={conn.status === 'connected'}
            class:s-err={conn.status === 'error'}
            class:s-busy={conn.status === 'connecting'}
          >
            {#if conn.status === 'idle'}        —
            {:else if conn.status === 'connecting'} {copy.connecting}
            {:else if conn.status === 'connected'} {copy.connected}
            {:else if conn.status === 'error'}     {conn.statusMsg}
            {/if}
          </div>
          <div class="hint-box">
            {app.locale === 'en'
              ? 'Use the same mode for localhost, LAN, Tailscale, VPN, or any remote server URL.'
              : 'Usa el mismo modo tanto para localhost como para LAN, Tailscale, VPN o cualquier URL remota del server.'}
          </div>
        </div>
      {/if}

      {#if SUPPORTS_DIRECT_PROVIDER && conn.config.mode === 'direct'}
        <div class="field">
          <label class="flabel" for="provider-sel">{copy.providerId}</label>
          <input
            id="provider-sel"
            class="finput"
            bind:value={conn.config.providerKind}
            placeholder="openrouter / openai / ollama / custom"
          />
          <div class="preset-row">
            {#each DIRECT_PROVIDER_PRESETS as preset}
              <button class="preset-btn" type="button" onclick={() => applyDirectPreset(preset.id)}>
                {preset.label}
              </button>
            {/each}
          </div>
        </div>
        <div class="field">
          <label class="flabel" for="direct-base-url">{copy.endpointBaseUrl}</label>
          <input
            id="direct-base-url"
            class="finput"
            bind:value={conn.config.directBaseUrl}
            placeholder="https://openrouter.ai/api/v1"
          />
        </div>
        <div class="field">
          <label class="flabel" for="api-key">{copy.apiKey}</label>
          <div class="input-row">
            <input
              id="api-key"
              class="finput"
              type={showKey ? 'text' : 'password'}
              bind:value={conn.config.apiKey}
              placeholder="sk-…"
            />
            <button class="icon-btn" onclick={() => showKey = !showKey} aria-label="Toggle visibility">
              <svg viewBox="0 0 16 16" fill="currentColor">
                {#if showKey}
                  <path d="M13.359 11.238C15.06 9.72 16 8 16 8s-3-5.5-8-5.5a7 7 0 0 0-2.79.588l.77.771A6 6 0 0 1 8 3.5c2.12 0 3.879 1.168 5.168 2.457A13 13 0 0 1 14.828 8q-.086.13-.195.288c-.335.48-.83 1.12-1.465 1.755q-.247.248-.517.486z"/>
                  <path d="M11.297 9.176a3.5 3.5 0 0 0-4.474-4.474l.823.823a2.5 2.5 0 0 1 2.829 2.829zm-2.943 1.299.822.822a3.5 3.5 0 0 1-4.474-4.474l.823.823a2.5 2.5 0 0 0 2.829 2.829"/>
                  <path d="M3.35 5.47q-.27.24-.518.487A13 13 0 0 0 1.172 8l.195.288c.335.48.83 1.12 1.465 1.755C4.121 11.332 5.881 12.5 8 12.5c.716 0 1.39-.133 2.02-.36l.77.772A7 7 0 0 1 8 13.5C3 13.5 0 8 0 8s.939-1.721 2.641-3.238l.708.709zm10.296 8.884-12-12 .708-.708 12 12z"/>
                {:else}
                  <path d="M16 8s-3-5.5-8-5.5S0 8 0 8s3 5.5 8 5.5S16 8 16 8M1.173 8a13 13 0 0 1 1.66-2.043C4.12 4.668 5.88 3.5 8 3.5s3.879 1.168 5.168 2.457A13 13 0 0 1 14.828 8q-.086.13-.195.288c-.335.48-.83 1.12-1.465 1.755C11.879 11.332 10.119 12.5 8 12.5s-3.879-1.168-5.168-2.457A13 13 0 0 1 1.172 8z"/>
                  <path d="M8 5.5a2.5 2.5 0 1 0 0 5 2.5 2.5 0 0 0 0-5M4.5 8a3.5 3.5 0 1 1 7 0 3.5 3.5 0 0 1-7 0"/>
                {/if}
              </svg>
            </button>
          </div>
        </div>
        <div class="field">
          <label class="flabel" for="model-input">{copy.model}</label>
          {#if conn.directModels.length > 0}
            <select id="model-input" class="finput" bind:value={conn.config.model}>
              {#each conn.directModels as model}
                <option value={model}>{model}</option>
              {/each}
            </select>
          {:else}
            <input
              id="model-input"
              class="finput"
              bind:value={conn.config.model}
              placeholder="e.g. anthropic/claude-sonnet-4-6"
            />
          {/if}
        </div>
        <div class="input-row">
          <button
            class="test-btn"
            onclick={probeServer}
            disabled={conn.status === 'connecting'}
          >
            {conn.status === 'connecting' ? '…' : copy.testDirect}
          </button>
        </div>
        <div
          class="conn-status"
          class:s-ok={conn.status === 'connected'}
          class:s-err={conn.status === 'error'}
          class:s-busy={conn.status === 'connecting'}
        >
          {#if conn.status === 'idle'}        {copy.configureDirect}
          {:else if conn.status === 'connecting'} {copy.connecting}
          {:else if conn.status === 'connected'} {copy.directReady}
          {:else if conn.status === 'error'}     {conn.statusMsg}
          {/if}
        </div>
        <div class="hint-box">
          {copy.directStorageHint}
        </div>
      {/if}
    </section>
    {/if}

    {#if activeSection === 'providers' && isServerMode}
      <section class="card">
        <div class="card-label">{copy.myProviders}</div>
        {#if conn.backend}
          <div class="provider-list">
            {#each conn.backend.providers.filter((p) => p.configured !== false) as provider (provider.id)}
              <div class="provider-row">
                <div>
                  <div class="prov-name">{provider.label || provider.id}</div>
                  <div class="prov-endpoint">{provider.baseUrl}</div>
                </div>
                <button class="btn-danger" type="button" onclick={() => confirmRemove(provider.id)}>
                  {copy.disconnect}
                </button>
              </div>
            {/each}
          </div>
        {:else}
          <div class="conn-status">{copy.noProvidersConfigured}</div>
        {/if}
      </section>

      <section class="card">
        <div class="card-label">{copy.addProvider}</div>

        {#if conn.backend}
          <div class="hint-box">
            {app.locale === 'en'
              ? 'Use the same form for a local, LAN/Tailscale, or cloud provider. What matters is the endpoint and whether it needs an API key.'
              : 'Usa el mismo formulario para un provider local, LAN/Tailscale o cloud. Lo importante es a qué endpoint apunta y si necesita API key.'}
          </div>

          <div class="field">
            <label class="flabel">{copy.quickTemplates}</label>
            <div class="preset-row">
              <button class="preset-btn" type="button" onclick={() => applyNewProviderTemplate('blank-local')}>{copy.blankLocal}</button>
              <button class="preset-btn" type="button" onclick={() => applyNewProviderTemplate('blank-lan')}>{copy.lanTailscale}</button>
              <button class="preset-btn" type="button" onclick={() => applyNewProviderTemplate('blank-cloud')}>{copy.blankCloud}</button>
              {#each DIRECT_PROVIDER_PRESETS as preset}
                <button class="preset-btn" type="button" onclick={() => applyNewProviderTemplate(preset.id)}>
                  {preset.label}
                </button>
              {/each}
            </div>
          </div>

          <div class="field">
            <label class="flabel" for="new-provider-id">Provider ID</label>
            <input
              id="new-provider-id"
              class="finput"
              bind:value={newProviderId}
              placeholder="ollama / my-provider"
            />
          </div>

          <div class="field">
            <label class="flabel" for="new-provider-label">{copy.displayName}</label>
            <input
              id="new-provider-label"
              class="finput"
              bind:value={newProviderLabel}
              placeholder="Aura local / My provider"
            />
          </div>

          <div class="field">
            <label class="flabel" for="new-provider-source">{copy.source}</label>
            <div class="select-wrap">
              <select id="new-provider-source" class="finput" bind:value={newProviderSource}>
                <option value="local">{copy.sourceLocal}</option>
                <option value="lan">{copy.sourceLan}</option>
                <option value="cloud">{copy.sourceCloud}</option>
              </select>
            </div>
          </div>

          <div class="field">
            <label class="flabel" for="new-provider-engine">{copy.providerEngine}</label>
            <div class="select-wrap">
              <select id="new-provider-engine" class="finput" bind:value={newProviderEngine}>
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
            <label class="flabel" for="new-provider-base-url">{copy.backendEndpoint}</label>
            <input
              id="new-provider-base-url"
              class="finput"
              bind:value={newProviderBaseUrl}
              placeholder="http://localhost:11434/v1"
            />
          </div>

          <div class="field">
            <label class="flabel" for="new-provider-model">{copy.initialModel}</label>
            <input
              id="new-provider-model"
              class="finput"
              bind:value={newProviderModel}
              placeholder="qwen3.6-35b"
            />
          </div>

          <div class="field">
            <div class="flabel">{copy.authentication}</div>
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
                class:active-pill={newProviderSecretMode === 'env'}
                type="button"
                onclick={() => newProviderSecretMode = 'env'}
              >
                {copy.envVar}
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
            {#if newProviderSecretMode === 'env'}
              <input
                id="new-provider-api-key-env"
                class="finput"
                bind:value={newProviderApiKeyEnv}
                placeholder="MY_PROVIDER_API_KEY"
              />
            {:else if newProviderSecretMode === 'inline'}
              <input
                id="new-provider-api-key"
                class="finput"
                type="password"
                bind:value={newProviderApiKey}
                placeholder="•••••"
              />
            {:else}
              <div class="hint-box">{copy.noKeyHint}</div>
            {/if}
          </div>

          <div class="input-row">
            <button
              class="test-btn"
              onclick={createBackendProvider}
              disabled={newProviderBusy}
            >
              {newProviderBusy ? (app.locale === 'en' ? 'Adding…' : 'Añadiendo…') : copy.addProvider}
            </button>
          </div>

          {#if newProviderMsg}
            <div class="conn-status" class:s-ok={newProviderMsgKind === 'ok'} class:s-err={newProviderMsgKind === 'error'}>
              {newProviderMsg}
            </div>
          {/if}
        {:else}
          <div class="conn-status">{copy.addProviderFirst}</div>
        {/if}
      </section>
    {/if}

    {#if activeSection === 'routing' && isServerMode}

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
                  {copy.secretMasked} {app.locale === 'en' ? 'via env var' : 'desde env var'} <code>{selectedBackendProvider.apiKeyEnv}</code>.
                {:else if selectedBackendProvider?.apiKeyConfigured}
                  {copy.secretMasked} {app.locale === 'en' ? 'already configured for this provider.' : 'ya configurada para este provider.'}
                {:else}
                  {app.locale === 'en' ? 'No backend secret configured. Useful for local providers or public endpoints.' : 'No hay secreto configurado en el backend. Útil para providers locales o endpoints públicos.'}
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
              {backendBusy ? (app.locale === 'en' ? 'Refreshing…' : 'Refrescando…') : copy.refreshModels}
            </button>
            <button
              class="test-btn"
              onclick={applyBackendSelection}
              disabled={backendBusy}
            >
              {backendBusy ? (app.locale === 'en' ? 'Applying…' : 'Aplicando…') : copy.applyBackend}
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

      {#if isServerMode && conn.backend}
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
          <div class="input-row">
            <button
              class="test-btn"
              onclick={applyOracleRoute}
              disabled={oracleRouteBusy}
            >
              {oracleRouteBusy ? (app.locale === 'en' ? 'Applying…' : 'Aplicando…') : copy.applyOracleRoute}
            </button>
          </div>
          {#if oracleRouteMsg}
            <div class="conn-status" class:s-ok={oracleRouteMsgKind === 'ok'} class:s-err={oracleRouteMsgKind === 'error'}>
              {oracleRouteMsg}
            </div>
          {/if}
        </section>
      {/if}
    {/if}

    {#if activeSection === 'capabilities' && isServerMode}
      <section class="card">
        <div class="card-label">{copy.serverCaps}</div>
        <div class="caps-grid">
          {#each CAPS as c}
            {@const available = conn.caps[c.key] as boolean}
            <div class="cap-item" class:cap-on={available} class:cap-off={!available}>
              <span class="cap-dot"></span>
              {c.label}
            </div>
          {/each}
        </div>
        {#if conn.caps.agentModel !== '—'}
          <div class="model-row">
            <span class="model-k">Agent</span>
            <span class="model-v">{conn.caps.agentModel}</span>
          </div>
        {/if}
        {#if conn.caps.fimModel}
          <div class="model-row">
            <span class="model-k">FIM</span>
            <span class="model-v">{conn.caps.fimModel}</span>
          </div>
        {/if}
        {#if conn.caps.visionModel}
          <div class="model-row">
            <span class="model-k">Vision</span>
            <span class="model-v">{conn.caps.visionModel}</span>
          </div>
        {/if}
        {#if conn.caps.oracleCall && conn.caps.oracleModel}
          <div class="model-row">
            <span class="model-k">Oracle</span>
            <span class="model-v">{conn.caps.oracleModel}</span>
          </div>
        {/if}
      </section>

      {#if isServerMode && conn.backend}
        <section class="card">
          <div class="card-label">{app.locale === 'en' ? 'Web search (Exa)' : 'Búsqueda web (Exa)'}</div>
          <p class="hint-box" style="margin:0">
            {app.locale === 'en'
              ? 'API key for Exa web search. When configured and outbound API is enabled, the agent can search the web.'
              : 'API key para la búsqueda web de Exa. Cuando está configurada y la API saliente está habilitada, el agente puede buscar en la web.'}
          </p>
          <div class="field">
            <label class="flabel" for="exa-api-key">{app.locale === 'en' ? 'API Key' : 'Clave API'}</label>
            <div class="input-row">
              <input
                id="exa-api-key"
                class="finput"
                type="password"
                bind:value={exaKey}
                placeholder="exa-…"
              />
              <button
                class="test-btn"
                onclick={saveExaKey}
                disabled={exaSaving || !exaKey.trim()}
              >
                {exaSaving ? '…' : (app.locale === 'en' ? 'Save' : 'Guardar')}
              </button>
              <button
                class="btn-danger"
                type="button"
                onclick={clearExaKey}
                disabled={!exaConfigured}
              >
                {app.locale === 'en' ? 'Clear' : 'Borrar'}
              </button>
            </div>
          </div>
          <div class="conn-status" class:s-ok={exaConfigured} class:s-err={!exaConfigured}>
            {exaConfigured
              ? (app.locale === 'en' ? 'Configured' : 'Configurada')
              : (app.locale === 'en' ? 'Not configured' : 'Sin configurar')}
          </div>
        </section>
      {/if}
    {/if}

    </div>
  </div>
</div>

<style>
.settings-view {
  display: flex; flex-direction: column;
  height: 100%; overflow: hidden;
  background: var(--bg);
}

/* Header */
.s-header {
  display: flex; align-items: center; gap: 12px;
  padding: 14px 24px; border-bottom: 1px solid var(--border);
  background: var(--surface); flex-shrink: 0;
}
.back-btn {
  display: flex; align-items: center; gap: 5px;
  background: transparent; border: none; color: var(--text-3);
  cursor: pointer; font-size: 12.5px; padding: 5px 8px;
  border-radius: var(--r-sm); font-family: inherit;
  transition: all 0.18s;
}
.back-btn:hover { background: var(--surface-2); color: var(--text-2); transform: translateX(-2px); }
.back-btn svg { width: 13px; height: 13px; }
.s-title { font-size: 14px; font-weight: 600; }

/* Layout */
.s-layout {
  flex: 1; min-height: 0;
  display: grid; grid-template-columns: 200px 1fr;
}
.s-nav {
  border-right: 1px solid var(--border);
  padding: 16px 8px; display: flex; flex-direction: column; gap: 2px;
  overflow-y: auto;
}
.s-nav-item {
  text-align: left; padding: 8px 12px; border-radius: 8px;
  background: transparent; border: none; color: var(--text-dim);
  font-size: 13px; cursor: pointer;
}
.s-nav-item:hover { background: var(--bg-hover); color: var(--text); }
.s-nav-item.active { background: var(--accent-soft, var(--bg-hover)); color: var(--text); font-weight: 600; }
.s-panel {
  overflow-y: auto;
  padding: 24px; display: flex; flex-direction: column; gap: 16px;
  max-width: 720px; width: 100%;
}

/* Cards */
.card {
  background: var(--surface); border: 1px solid var(--border);
  border-radius: 12px; padding: 18px 20px;
  display: flex; flex-direction: column; gap: 14px;
  transition: border-color 0.2s;
}
.card:hover { border-color: var(--border-2); }
.card-label {
  font-size: 10px; font-weight: 600; letter-spacing: 0.08em;
  text-transform: uppercase; color: var(--text-3);
}

/* Connection mode grid */
.mode-grid {
  display: grid; grid-template-columns: 1fr 1fr; gap: 6px;
}
.mode-card {
  background: var(--bg); border: 1px solid var(--border-2);
  border-radius: var(--r-sm); padding: 10px 12px;
  text-align: left; cursor: pointer; transition: all 0.18s;
  font-family: inherit;
}
.mode-card:hover { border-color: rgba(155,135,255,0.35); transform: translateY(-1px); }
.mode-card.active {
  border-color: var(--accent); background: var(--accent-soft);
  box-shadow: 0 0 0 2px rgba(155,135,255,0.06);
}
.mc-label { font-size: 12.5px; font-weight: 500; color: var(--text); margin-bottom: 2px; }
.mc-desc  { font-size: 11px; color: var(--text-3); }
.mode-card.active .mc-label { color: var(--accent); }

/* Fields */
.field { display: flex; flex-direction: column; gap: 5px; }
.flabel { font-size: 11.5px; color: var(--text-2); font-weight: 500; }
.finput {
  background: var(--bg); border: 1px solid var(--border-2);
  color: var(--text); padding: 8px 10px; border-radius: var(--r-sm);
  font-size: 12.5px; font-family: inherit; outline: none;
  transition: border-color 0.2s, box-shadow 0.2s; appearance: none; flex: 1;
  /* force text color on <select> in all browsers */
  color-scheme: dark;
}
:root.light .finput { color-scheme: light; }
.finput:focus {
  border-color: rgba(155,135,255,0.5);
  box-shadow: 0 0 0 2px rgba(155,135,255,0.06);
}
.finput::placeholder { color: var(--text-3); }
.select-wrap {
  position: relative;
}
.select-wrap::after {
  content: '▾';
  position: absolute;
  right: 12px;
  top: 50%;
  transform: translateY(-50%);
  color: var(--text-3);
  pointer-events: none;
  font-size: 12px;
}
.fselect {
  padding-right: 30px;
}
.preset-row {
  display: flex;
  flex-wrap: wrap;
  gap: 8px;
}
.preset-btn {
  padding: 6px 10px;
  background: var(--surface-2);
  border: 1px solid var(--border-2);
  color: var(--text-2);
  border-radius: var(--r-sm);
  cursor: pointer;
  font-size: 12px;
  font-family: inherit;
  transition: all 0.15s;
}
.preset-btn:hover {
  border-color: var(--accent);
  color: var(--accent);
  transform: translateY(-1px);
}
.preset-btn.active-pill {
  border-color: var(--accent);
  color: var(--accent);
  background: var(--accent-soft);
}
.input-row { display: flex; gap: 6px; }
.test-btn {
  padding: 0 14px; background: var(--surface-2);
  border: 1px solid var(--border-2); color: var(--text-2);
  border-radius: var(--r-sm); cursor: pointer; font-size: 12.5px;
  font-family: inherit; white-space: nowrap; flex-shrink: 0;
  transition: all 0.18s;
}
.test-btn:hover:not(:disabled) {
  border-color: var(--accent); color: var(--accent);
  transform: translateY(-1px);
}
.test-btn:disabled { opacity: .4; cursor: default; }
.icon-btn {
  width: 36px; background: var(--surface-2); border: 1px solid var(--border-2);
  border-radius: var(--r-sm); cursor: pointer; color: var(--text-3);
  display: flex; align-items: center; justify-content: center;
  flex-shrink: 0; transition: all 0.15s;
}
.icon-btn:hover { color: var(--text-2); }
.icon-btn svg { width: 13px; height: 13px; }

/* Connection status */
.conn-status {
  font-size: 11.5px; color: var(--text-3); padding-left: 2px;
}
.s-ok  { color: var(--green); }
.s-err { color: var(--red); }
.s-busy { color: var(--yellow); }
.hint-box {
  font-size: 11.5px;
  color: var(--text-3);
  line-height: 1.5;
  background: var(--bg);
  border: 1px solid var(--border);
  border-radius: var(--r-sm);
  padding: 10px 12px;
}

/* Capabilities */
.caps-grid {
  display: grid; grid-template-columns: 1fr 1fr 1fr; gap: 6px;
}
.cap-item {
  display: flex; align-items: center; gap: 6px;
  font-size: 12px; padding: 6px 8px;
  background: var(--bg); border-radius: var(--r-sm);
  border: 1px solid var(--border);
  transition: all 0.15s;
}
.cap-dot {
  width: 6px; height: 6px; border-radius: 50%; flex-shrink: 0;
  transition: all 0.2s;
}
.cap-on  .cap-dot { background: var(--green); box-shadow: 0 0 6px rgba(74,222,128,0.5); }
.cap-off .cap-dot { background: var(--text-3); }
.cap-on  { color: var(--text-2); }
.cap-off { color: var(--text-3); }

.backend-grid {
  display: grid;
  grid-template-columns: 1fr;
  gap: 6px;
}
.backend-chip {
  display: flex;
  flex-direction: column;
  gap: 2px;
  padding: 8px 10px;
  background: var(--bg);
  border: 1px solid var(--border);
  border-radius: var(--r-sm);
}
.chip-k {
  color: var(--text-3);
  font-size: 10.5px;
  text-transform: uppercase;
  letter-spacing: 0.06em;
}
.chip-v {
  color: var(--text-2);
  font-size: 12px;
  word-break: break-word;
}

/* Model info */
.model-row {
  display: flex; gap: 8px; align-items: center;
  padding-top: 4px; font-size: 12px;
}
.model-k { color: var(--text-3); min-width: 48px; }
.model-v { color: var(--text-2); font-family: var(--font-mono); }

/* Provider list */
.provider-list {
  display: flex;
  flex-direction: column;
  gap: 8px;
}
.provider-row {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  padding: 10px 12px;
  background: var(--bg);
  border: 1px solid var(--border);
  border-radius: var(--r-sm);
}
.prov-name {
  font-size: 13px;
  font-weight: 600;
  color: var(--text);
}
.prov-endpoint {
  font-size: 10.5px;
  color: var(--text-3);
}
.btn-danger {
  padding: 6px 12px;
  border-radius: var(--r-sm);
  border: 1px solid rgba(248, 113, 113, 0.3);
  background: rgba(248, 113, 113, 0.1);
  color: var(--red);
  font-size: 12px;
  font-weight: 600;
  cursor: pointer;
  transition: all 0.15s;
}
.btn-danger:hover {
  background: rgba(248, 113, 113, 0.2);
  border-color: rgba(248, 113, 113, 0.5);
}

@media (max-width: 720px) {
  .s-layout { grid-template-columns: 1fr; }
  .s-nav { flex-direction: row; overflow-x: auto; border-right: none; border-bottom: 1px solid var(--border); }
  .s-panel { padding: 16px; }
  .caps-grid { grid-template-columns: 1fr 1fr; }
  .mode-grid { grid-template-columns: 1fr; }
}
</style>
