<script lang="ts">
  import { copyFor } from '$lib/i18n';
  import { SUPPORTS_DIRECT_PROVIDER } from '$lib/runtime';
  import { app }                              from '$lib/stores/app.svelte';
  import {
    DIRECT_PROVIDER_PRESETS,
    addBackendProvider,
    conn,
    isServerMode as isServerConnectionMode,
    persistConfig,
  } from '$lib/stores/connection.svelte';
  import ConnectionSection from './sections/ConnectionSection.svelte';
  import CapabilitiesSection from './sections/CapabilitiesSection.svelte';
  import RoutingSection from './sections/RoutingSection.svelte';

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
  let newProviderSecretMode = $state<'none' | 'inline' | 'env'>('none');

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
      <ConnectionSection />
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
      <RoutingSection />
    {/if}

    {#if activeSection === 'capabilities' && isServerMode}
      <CapabilitiesSection />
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
