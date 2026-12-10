<script lang="ts">
  import { copyFor } from '$lib/i18n';
  import { SUPPORTS_DIRECT_PROVIDER } from '$lib/runtime';
  import { app } from '$lib/stores/app.svelte';
  import {
    DIRECT_PROVIDER_PRESETS,
    applyDirectPreset,
    conn,
    isServerMode as isServerConnectionMode,
    probeServer,
    effectiveServerUrl,
  } from '$lib/stores/connection.svelte';
  import type { ConnectionMode } from '$lib/types';
  import Dropdown from '$lib/components/ui/Dropdown.svelte';

  const copy = $derived(copyFor(app.locale));
  const isServerMode = $derived(isServerConnectionMode(conn.config));
  let showKey = $state(false);
  let showApiToken = $state(false);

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
</script>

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
            // Leave serverUrl empty on purpose: empty means same-origin (talk
            // to the server that served this page), which is the right default.
            // Forcing localhost here re-broke every non-localhost access.
          }}
        >
          <div class="mc-label">{m.label}</div>
          <div class="mc-desc">{m.desc}</div>
        </button>
      {/each}
    </div>
  {:else}
  {/if}

  {#if isServerMode}
    <div class="field">
      <label class="flabel">{copy.connectionStatus}</label>
      <div class="status-badge-container">
        <span class="status-badge" class:status-connected={conn.status === 'connected'} class:status-error={conn.status === 'error'} class:status-connecting={conn.status === 'connecting'}>
          <span class="status-dot"></span>
          {#if conn.status === 'idle'}
            {copy.disconnected}
          {:else if conn.status === 'connecting'}
            {copy.connecting}
          {:else if conn.status === 'connected'}
            {copy.connectedTo} <code class="url-text">{effectiveServerUrl()}</code>
          {:else if conn.status === 'error'}
            {copy.connectionErrorTitle} <code class="url-text">{effectiveServerUrl()}</code>
          {/if}
        </span>
        {#if conn.status === 'error'}
          <div class="conn-status s-err" style="font-size: calc(11px + var(--font-step, 0px));">{conn.statusMsg}</div>
        {/if}
      </div>
    </div>

    <div class="field">
      <label class="flabel" for="api-token">API token</label>
      <!-- The token and the key below are the only masked fields here. They are
           not logins, so every password manager is told to stay out (see
           passwordManagers.test.ts): `new-password` because `off` is ignored on
           a password field, plus the vendor-specific ignore attributes. -->
      <div class="input-row">
        <input
          id="api-token"
          class="finput"
          type={showApiToken ? 'text' : 'password'}
          autocomplete="new-password"
          data-1p-ignore="true"
          data-lpignore="true"
          data-bwignore="true"
          data-protonpass-ignore="true"
          bind:value={conn.config.apiToken}
          placeholder="BLAZER_API_TOKEN"
        />
        <button class="test-btn" type="button" onclick={() => showApiToken = !showApiToken}>
          {showApiToken ? copy.hide : copy.show}
        </button>
      </div>
    </div>

    <details class="adv-details">
      <summary class="adv-summary">
        <svg class="summary-arrow" viewBox="0 0 16 16" fill="currentColor">
          <path fill-rule="evenodd" d="M4.646 1.646a.5.5 0 0 1 .708 0l6 6a.5.5 0 0 1 0 .708l-6 6a.5.5 0 0 1-.708-.708L10.293 8 4.646 2.354a.5.5 0 0 1 0-.708z"/>
        </svg>
        {copy.advancedSettings}
      </summary>
      <div class="adv-content">
        <div class="field">
          <label class="flabel" for="srv-url">{copy.serverUrl}</label>
          <div class="input-row">
            <input
              id="srv-url"
              class="finput"
              bind:value={conn.config.serverUrl}
              placeholder={copy.serverUrlPlaceholder}
            />
            <button
              class="test-btn"
              onclick={probeServer}
              disabled={conn.status === 'connecting'}
            >
              {conn.status === 'connecting' ? '…' : copy.test}
            </button>
          </div>
          <div class="hint-box">
            {copy.sameModeHint}
          </div>
        </div>
      </div>
    </details>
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
          autocomplete="new-password"
          data-1p-ignore="true"
          data-lpignore="true"
          data-bwignore="true"
          data-protonpass-ignore="true"
          bind:value={conn.config.apiKey}
          placeholder="sk-…"
        />
        <button class="icon-btn" onclick={() => showKey = !showKey} aria-label={showKey ? copy.hide : copy.show}>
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
        <Dropdown
          options={conn.directModels.map((model) => ({ value: model, label: model }))}
          value={conn.config.model ?? ''}
          onchange={(v) => (conn.config.model = v)}
        />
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

<style>
  .status-badge-container {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: 6px;
  }
  .status-badge {
    display: inline-flex;
    align-items: center;
    gap: 8px;
    padding: 6px 12px;
    border-radius: 20px;
    background: var(--bg);
    border: 1px solid var(--border-2);
    font-size: 12.5px;
    color: var(--text-2);
    word-break: break-all;
  }
  .status-dot {
    width: 8px; height: 8px;
    border-radius: 50%;
    background: var(--text-3);
    flex-shrink: 0;
    transition: all 0.2s;
  }
  .status-connected .status-dot {
    background: var(--green);
    box-shadow: 0 0 6px rgba(74,222,128,0.5);
  }
  .status-error .status-dot {
    background: var(--red);
    box-shadow: 0 0 6px rgba(248,113,113,0.5);
  }
  .status-connecting .status-dot {
    background: var(--yellow);
    box-shadow: 0 0 6px rgba(234,179,8,0.5);
  }
  .url-text {
    font-family: var(--font-mono, monospace);
    font-size: 11.5px;
    color: var(--text);
    background: var(--surface-2);
    padding: 2px 6px;
    border-radius: 4px;
    border: 1px solid var(--border);
  }
  
  /* Advanced details collapsible */
  .adv-details {
    margin-top: 16px;
    border-top: 1px dashed var(--border);
    padding-top: 12px;
  }
  .adv-summary {
    display: flex;
    align-items: center;
    gap: 6px;
    font-size: 11.5px;
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: 0.05em;
    color: var(--text-3);
    cursor: pointer;
    user-select: none;
    list-style: none;
    outline: none;
    transition: color 0.15s;
  }
  .adv-summary::-webkit-details-marker {
    display: none;
  }
  .adv-summary:hover {
    color: var(--text-2);
  }
  .summary-arrow {
    width: 10px;
    height: 10px;
    color: var(--text-3);
    transition: transform 0.2s;
    flex-shrink: 0;
  }
  .adv-details[open] .summary-arrow {
    transform: rotate(90deg);
  }
  .adv-content {
    margin-top: 12px;
  }

  .adv-summary > * { min-width: 0; }
</style>
