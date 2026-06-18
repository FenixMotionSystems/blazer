<script lang="ts">
  import { copyFor } from '$lib/i18n';
  import { app } from '$lib/stores/app.svelte';
  import { conn, isServerMode as isServerConnectionMode, serverFetch, effectiveServerUrl } from '$lib/stores/connection.svelte';
  import type { ServerCapabilities } from '$lib/types';

  const copy = $derived(copyFor(app.locale));
  const isServerMode = $derived(isServerConnectionMode(conn.config));

  const CAPS: { key: keyof ServerCapabilities; label: string }[] = [
    { key: 'chat',       label: 'Chat'          },
    { key: 'fim',        label: 'Autocomplete'  },
    { key: 'vision',     label: 'Vision'        },
    { key: 'webSearch',  label: 'Web search'    },
    { key: 'oracleCall', label: 'OracleCall'    },
  ];

  let exaKey = $state('');
  let exaConfigured = $state(false);
  let exaSaving = $state(false);

  async function loadExaStatus() {
    const base = effectiveServerUrl();
    if (!base) return;
    try {
      const res = await serverFetch(`${base}/api/tools/exa-key`);
      if (res.ok) exaConfigured = (await res.json()).configured ?? false;
    } catch { /* ignore */ }
  }

  async function saveExaKey() {
    if (!exaKey.trim()) return;
    const base = effectiveServerUrl();
    if (!base) return;
    exaSaving = true;
    try {
      const res = await serverFetch(`${base}/api/tools/exa-key`, {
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
    const base = effectiveServerUrl();
    if (!base) return;
    try {
      const res = await serverFetch(`${base}/api/tools/exa-key`, { method: 'DELETE' });
      if (res.ok) exaConfigured = (await res.json()).configured ?? false;
    } catch { /* ignore */ }
  }

  $effect(() => {
    if (isServerMode) loadExaStatus();
  });
</script>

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
  {#if conn.caps.titleModel}
    <div class="model-row">
      <span class="model-k">Title</span>
      <span class="model-v">{conn.caps.titleModel}</span>
    </div>
  {/if}
  {#if conn.caps.ocrModel}
    <div class="model-row">
      <span class="model-k">OCR</span>
      <span class="model-v">{conn.caps.ocrModel}</span>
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
