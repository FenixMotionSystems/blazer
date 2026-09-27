<script lang="ts">
  import { copyFor } from '$lib/i18n';
  import { app, confirmModal } from '$lib/stores/app.svelte';
  import {
    DIRECT_PROVIDER_PRESETS,
    addBackendProvider,
    conn,
    removeProvider,
  } from '$lib/stores/connection.svelte';
  import ProviderLogo from '../ProviderLogo.svelte';
  import Dropdown from '$lib/components/ui/Dropdown.svelte';
  import ChatGptLinkSection from './ChatGptLinkSection.svelte';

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
  let newProviderSecretMode = $state<'none' | 'inline' | 'chatgpt'>('none');
  let newProviderVision = $state(false);
  let newProviderAudio = $state(false);
  let newProviderVideo = $state(false);

  let removeBusy = $state(false);
  let removeMsg = $state('');
  let removeMsgKind = $state<'idle' | 'ok' | 'error'>('idle');

  function confirmRemove(id: string) {
    confirmModal(copy.disconnect + ' ' + id + '?', () => void executeRemove(id));
  }

  async function executeRemove(id: string) {
    removeBusy = true;
    removeMsg = '';
    removeMsgKind = 'idle';
    try {
      await removeProvider(id);
      removeMsg = `${copy.providerDisconnected}: '${id}'`;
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
      newProviderLabel = 'ChatGPT (suscripción)';
      newProviderBaseUrl = 'https://chatgpt.com/backend-api/codex/responses';
      newProviderModel = '';
      newProviderEngine = 'responses';
      newProviderSource = 'cloud';
      newProviderSecretMode = 'chatgpt';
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
    newProviderSecretMode = newProviderSource === 'cloud' ? 'inline' : 'none';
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
        visionSupported: newProviderVision,
        audioSupported: newProviderAudio,
        videoSupported: newProviderVideo,
      });
      newProviderMsg = 'Provider añadido y activado';
      newProviderMsgKind = 'ok';
      newProviderApiKey = '';
      newProviderVision = false;
      newProviderAudio = false;
      newProviderVideo = false;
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
      {copy.addProviderHint}
    </div>

    <div class="field">
      <label class="flabel">{copy.quickTemplates}</label>
      <div class="preset-row">
        <button class="preset-btn" type="button" onclick={() => applyNewProviderTemplate('blank-local')}>{copy.blankLocal}</button>
        <button class="preset-btn" type="button" onclick={() => applyNewProviderTemplate('blank-lan')}>{copy.lanTailscale}</button>
        <button class="preset-btn" type="button" onclick={() => applyNewProviderTemplate('blank-cloud')}>{copy.blankCloud}</button>
        <button class="preset-btn" type="button" onclick={() => applyNewProviderTemplate('chatgpt-account')}>{copy.chatgptAuthMode}</button>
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
        <input
          id="new-provider-api-key"
          class="finput"
          type="password"
          bind:value={newProviderApiKey}
          placeholder="•••••"
        />
      {:else if newProviderSecretMode === 'chatgpt'}
        <ChatGptLinkSection />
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
        {newProviderBusy ? copy.adding : copy.addProvider}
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

  /* The label has to be allowed to wrap, or the checkbox row widens the panel. */
  .check-row > * { min-width: 0; }
  .prov-id-cell, .prov-id-cell > * { min-width: 0; }
</style>
