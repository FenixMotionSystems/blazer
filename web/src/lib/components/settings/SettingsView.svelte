<script lang="ts">
  import { app }                              from '$lib/stores/app.svelte';
  import { conn, probeServer, persistConfig } from '$lib/stores/connection.svelte';
  import type { ConnectionMode }              from '$lib/types';

  // Persist config to localStorage whenever any field changes
  $effect(() => {
    // Read all fields so Svelte tracks them as dependencies
    void conn.config.mode;
    void conn.config.serverUrl;
    void conn.config.providerKind;
    void conn.config.apiKey;
    void conn.config.model;
    persistConfig();
  });

  function back() {
    app.mode = app.prevMode ?? 'chat';
  }

  const MODES: { id: ConnectionMode; label: string; desc: string; icon: string }[] = [
    { id: 'local',   label: 'Local server',   desc: 'localhost',            icon: '⬡' },
    { id: 'remote',  label: 'Remote server',  desc: 'tunnel / VPN / LAN',   icon: '⬡' },
    { id: 'direct',  label: 'Direct API',     desc: 'no server needed',     icon: '⬡' },
    { id: 'offline', label: 'Offline',        desc: 'no LLM connection',    icon: '⬡' },
  ];

  const CAPS: { key: keyof import('$lib/types').ServerCapabilities; label: string }[] = [
    { key: 'chat',       label: 'Chat'          },
    { key: 'coder',      label: 'blazer-remote' },
    { key: 'fim',        label: 'Autocomplete'  },
    { key: 'vision',     label: 'Vision'        },
    { key: 'webSearch',  label: 'Web search'    },
    { key: 'oracleCall', label: 'OracleCall'    },
  ];

  const PROVIDERS = ['openrouter', 'anthropic', 'openai', 'llamacpp', 'ollama'];

  let showKey = $state(false);

  const isServerMode = $derived(
    conn.config.mode === 'local' || conn.config.mode === 'remote'
  );
</script>

<div class="settings-view">
  <div class="s-header">
    <button class="back-btn" onclick={back}>
      <svg viewBox="0 0 16 16" fill="currentColor">
        <path fill-rule="evenodd" d="M15 8a.5.5 0 0 0-.5-.5H2.707l3.147-3.146a.5.5 0 1 0-.708-.708l-4 4a.5.5 0 0 0 0 .708l4 4a.5.5 0 0 0 .708-.708L2.707 8.5H14.5A.5.5 0 0 0 15 8"/>
      </svg>
      Back
    </button>
    <h1 class="s-title">Settings</h1>
  </div>

  <div class="s-body">

    <!-- ── Connection ── -->
    <section class="card">
      <div class="card-label">Connection</div>

      <div class="mode-grid">
        {#each MODES as m}
          <button
            class="mode-card"
            class:active={conn.config.mode === m.id}
            onclick={() => { conn.config.mode = m.id; }}
          >
            <div class="mc-label">{m.label}</div>
            <div class="mc-desc">{m.desc}</div>
          </button>
        {/each}
      </div>

      {#if isServerMode}
        <div class="field">
          <label class="flabel" for="srv-url">Server URL</label>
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
              {conn.status === 'connecting' ? '…' : 'Test'}
            </button>
          </div>
          <div
            class="conn-status"
            class:s-ok={conn.status === 'connected'}
            class:s-err={conn.status === 'error'}
            class:s-busy={conn.status === 'connecting'}
          >
            {#if conn.status === 'idle'}        —
            {:else if conn.status === 'connecting'} Connecting…
            {:else if conn.status === 'connected'} Connected
            {:else if conn.status === 'error'}     {conn.statusMsg}
            {/if}
          </div>
        </div>
      {/if}

      {#if conn.config.mode === 'direct'}
        <div class="field">
          <label class="flabel" for="provider-sel">Provider</label>
          <select id="provider-sel" class="finput" bind:value={conn.config.providerKind}>
            {#each PROVIDERS as p}
              <option value={p}>{p}</option>
            {/each}
          </select>
        </div>
        <div class="field">
          <label class="flabel" for="api-key">API Key</label>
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
          <label class="flabel" for="model-input">Model</label>
          <input
            id="model-input"
            class="finput"
            bind:value={conn.config.model}
            placeholder="e.g. anthropic/claude-sonnet-4-6"
          />
        </div>
      {/if}
    </section>

    <!-- ── Capabilities ── -->
    {#if isServerMode}
      <section class="card">
        <div class="card-label">Server capabilities</div>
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
      </section>
    {/if}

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
  transition: all 0.1s;
}
.back-btn:hover { background: var(--surface-2); color: var(--text-2); }
.back-btn svg { width: 13px; height: 13px; }
.s-title { font-size: 14px; font-weight: 600; }

/* Scrollable body */
.s-body {
  flex: 1; overflow-y: auto;
  padding: 24px; display: flex; flex-direction: column; gap: 16px;
  max-width: 540px; width: 100%;
}

/* Cards */
.card {
  background: var(--surface); border: 1px solid var(--border);
  border-radius: var(--r); padding: 16px 18px;
  display: flex; flex-direction: column; gap: 14px;
}
.card-label {
  font-size: 10.5px; font-weight: 600; letter-spacing: 0.07em;
  text-transform: uppercase; color: var(--text-3);
}

/* Connection mode grid */
.mode-grid {
  display: grid; grid-template-columns: 1fr 1fr; gap: 6px;
}
.mode-card {
  background: var(--bg); border: 1px solid var(--border-2);
  border-radius: var(--r-sm); padding: 10px 12px;
  text-align: left; cursor: pointer; transition: all 0.12s;
  font-family: inherit;
}
.mode-card:hover { border-color: rgba(124,106,247,0.35); }
.mode-card.active {
  border-color: var(--accent); background: var(--accent-soft);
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
  transition: border-color 0.15s; appearance: none; flex: 1;
  /* force text color on <select> in all browsers */
  color-scheme: dark;
}
:root.light .finput { color-scheme: light; }
.finput:focus { border-color: rgba(124,106,247,0.5); }
.finput::placeholder { color: var(--text-3); }
.input-row { display: flex; gap: 6px; }
.test-btn {
  padding: 0 14px; background: var(--surface-2);
  border: 1px solid var(--border-2); color: var(--text-2);
  border-radius: var(--r-sm); cursor: pointer; font-size: 12.5px;
  font-family: inherit; white-space: nowrap; flex-shrink: 0;
  transition: all 0.1s;
}
.test-btn:hover:not(:disabled) { border-color: var(--accent); color: var(--accent); }
.test-btn:disabled { opacity: .4; cursor: default; }
.icon-btn {
  width: 36px; background: var(--surface-2); border: 1px solid var(--border-2);
  border-radius: var(--r-sm); cursor: pointer; color: var(--text-3);
  display: flex; align-items: center; justify-content: center;
  flex-shrink: 0; transition: all 0.1s;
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

/* Capabilities */
.caps-grid {
  display: grid; grid-template-columns: 1fr 1fr 1fr; gap: 6px;
}
.cap-item {
  display: flex; align-items: center; gap: 6px;
  font-size: 12px; padding: 6px 8px;
  background: var(--bg); border-radius: var(--r-sm);
  border: 1px solid var(--border);
}
.cap-dot {
  width: 6px; height: 6px; border-radius: 50%; flex-shrink: 0;
}
.cap-on  .cap-dot { background: var(--green); box-shadow: 0 0 5px rgba(74,222,128,0.5); }
.cap-off .cap-dot { background: var(--text-3); }
.cap-on  { color: var(--text-2); }
.cap-off { color: var(--text-3); }

/* Model info */
.model-row {
  display: flex; gap: 8px; align-items: center;
  padding-top: 4px; font-size: 12px;
}
.model-k { color: var(--text-3); min-width: 48px; }
.model-v { color: var(--text-2); font-family: var(--font-mono); }
</style>
