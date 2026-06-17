<script lang="ts">
  import { copyFor } from '$lib/i18n';
  import { app } from '$lib/stores/app.svelte';
  import {
    DIRECT_PROVIDER_PRESETS,
    addBackendProvider,
    conn,
    removeProvider,
  } from '$lib/stores/connection.svelte';
  import ProviderLogo from '../ProviderLogo.svelte';

  const copy = $derived(copyFor(app.locale));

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

  let newProviderBusy = $state(false);
  let newProviderMsg = $state('');
  let newProviderMsgKind = $state<'idle' | 'ok' | 'error'>('idle');
  let newProviderId = $state('');
  let newProviderLabel = $state('');
  let newProviderBaseUrl = $state('http://localhost:11434/v1');
  let newProviderModel = $state('');
  let newProviderEngine = $state(''); // empty = auto-detect; templates set it explicitly
  let newProviderSource = $state<'local' | 'lan' | 'cloud'>('local');
  let newProviderApiKey = $state('');
  let newProviderApiKeyEnv = $state('');
  let newProviderSecretMode = $state<'none' | 'inline' | 'env'>('none');

  let removeBusy = $state(false);
  let removeMsg = $state('');
  let removeMsgKind = $state<'idle' | 'ok' | 'error'>('idle');

  async function confirmRemove(id: string) {
    if (!confirm((app.locale === 'en' ? 'Disconnect ' : 'Desconectar ') + id + '?')) return;
    removeBusy = true;
    removeMsg = '';
    removeMsgKind = 'idle';
    try {
      await removeProvider(id);
      removeMsg = app.locale === 'en' ? `Provider '${id}' disconnected` : `Provider '${id}' desconectado`;
      removeMsgKind = 'ok';
    } catch (error) {
      removeMsg = (error as Error).message;
      removeMsgKind = 'error';
    } finally {
      removeBusy = false;
    }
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
        provider: newProviderEngine.trim() || (/anthropic|claude/i.test(baseUrl) ? 'anthropic_compat' : 'openai_compat'),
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

<section class="card">
  <div class="card-label">{copy.myProviders}</div>
  {#if conn.backend}
    <div class="provider-list">
      {#each conn.backend.providers.filter((p) => p.configured !== false) as provider (provider.id)}
        <div class="provider-row">
          <div class="prov-id-cell">
            <ProviderLogo id={provider.id} />
            <div>
              <div class="prov-name">
                {provider.label || provider.id}
                {#if providerWorkloads[provider.id]}
                  {#each providerWorkloads[provider.id] as wl}
                    <span class="prov-badge">{wl}</span>
                  {/each}
                {/if}
              </div>
              <div class="prov-endpoint">{provider.baseUrl}</div>
            </div>
          </div>
          <button class="btn-danger" type="button" onclick={() => confirmRemove(provider.id)}>
            {copy.disconnect}
          </button>
        </div>
      {/each}
    </div>
    {#if removeMsg}
      <div class="conn-status" class:s-ok={removeMsgKind === 'ok'} class:s-err={removeMsgKind === 'error'}>
        {removeMsg}
      </div>
    {/if}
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
          <button class="preset-btn preset-btn-logo" type="button" onclick={() => applyNewProviderTemplate(preset.id)}>
            <ProviderLogo id={preset.id} size={16} />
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

<style>
  .prov-id-cell { display: flex; align-items: center; gap: 10px; }
  .preset-btn-logo { display: inline-flex; align-items: center; gap: 6px; }
  .prov-badge {
    display: inline-block;
    font-size: 9.5px;
    padding: 1px 5px;
    border-radius: 4px;
    background: rgba(155, 135, 255, 0.12);
    color: var(--accent);
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: 0.3px;
    vertical-align: middle;
    margin-left: 4px;
  }
</style>
