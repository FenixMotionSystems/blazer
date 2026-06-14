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
  } from '$lib/stores/connection.svelte';
  import type { ConnectionMode } from '$lib/types';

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
    <div class="field">
      <label class="flabel" for="api-token">API token</label>
      <div class="input-row">
        <input
          id="api-token"
          class="finput"
          type={showApiToken ? 'text' : 'password'}
          bind:value={conn.config.apiToken}
          placeholder="BLAZER_API_TOKEN"
        />
        <button class="icon-btn" onclick={() => showApiToken = !showApiToken} aria-label="Toggle API token visibility">
          {showApiToken ? 'Hide' : 'Show'}
        </button>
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
