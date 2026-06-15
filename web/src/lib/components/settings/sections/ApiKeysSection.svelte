<script lang="ts">
  import { app } from '$lib/stores/app.svelte';
  import {
    auth,
    createApiKey,
    listApiKeys,
    logout,
    revokeApiKey,
    type ApiKeyInfo,
  } from '$lib/stores/auth.svelte';

  const es = $derived(app.locale !== 'en');

  let keys = $state<ApiKeyInfo[]>([]);
  let loading = $state(false);
  let error = $state('');
  let newLabel = $state('');
  let creating = $state(false);
  // The raw secret is shown ONCE, right after creation.
  let freshKey = $state<{ key: string; label: string } | null>(null);
  let copied = $state(false);

  async function refresh() {
    loading = true;
    error = '';
    try {
      keys = await listApiKeys();
    } catch (e) {
      error = (e as Error).message;
    } finally {
      loading = false;
    }
  }

  $effect(() => { void refresh(); });

  async function create() {
    if (creating) return;
    creating = true;
    error = '';
    copied = false;
    try {
      freshKey = await createApiKey(newLabel);
      newLabel = '';
      await refresh();
    } catch (e) {
      error = (e as Error).message;
    } finally {
      creating = false;
    }
  }

  async function revoke(id: string) {
    error = '';
    try {
      await revokeApiKey(id);
      await refresh();
    } catch (e) {
      error = (e as Error).message;
    }
  }

  async function copyFresh() {
    if (!freshKey) return;
    try {
      await navigator.clipboard.writeText(freshKey.key);
      copied = true;
    } catch {
      copied = false;
    }
  }
</script>

<section class="card">
  <div class="card-label">{es ? 'Cuenta' : 'Account'}</div>
  <div class="acct-row">
    <div>
      <div class="acct-name">{auth.username || (es ? 'Sesión activa' : 'Signed in')}</div>
      <div class="acct-sub">{es ? 'Sesión iniciada con JWT.' : 'Authenticated with a JWT.'}</div>
    </div>
    <button class="btn-danger" type="button" onclick={logout}>
      {es ? 'Cerrar sesión' : 'Log out'}
    </button>
  </div>
</section>

<section class="card">
  <div class="card-label">{es ? 'API keys' : 'API keys'}</div>
  <div class="hint-box">
    {es
      ? 'Tokens de larga duración para clientes (TUI, scripts). Pégalos en el campo "API token" del cliente. Se muestran una sola vez al crearlos.'
      : 'Long-lived tokens for clients (TUI, scripts). Paste one into the client’s "API token" field. The secret is shown only once, at creation.'}
  </div>

  {#if freshKey}
    <div class="fresh">
      <div class="fresh-label">
        {es ? 'Copia esta key ahora — no se volverá a mostrar:' : 'Copy this key now — it won’t be shown again:'}
      </div>
      <div class="fresh-row">
        <code class="fresh-key">{freshKey.key}</code>
        <button class="test-btn" type="button" onclick={copyFresh}>
          {copied ? (es ? 'Copiado' : 'Copied') : (es ? 'Copiar' : 'Copy')}
        </button>
      </div>
      <button class="dismiss" type="button" onclick={() => { freshKey = null; copied = false; }}>
        {es ? 'Hecho' : 'Done'}
      </button>
    </div>
  {/if}

  <div class="field">
    <label class="flabel" for="key-label">{es ? 'Etiqueta (opcional)' : 'Label (optional)'}</label>
    <div class="input-row">
      <input
        id="key-label"
        class="finput"
        bind:value={newLabel}
        placeholder={es ? 'p.ej. portátil-linux' : 'e.g. linux-laptop'}
      />
      <button class="test-btn" type="button" onclick={create} disabled={creating}>
        {creating ? '…' : (es ? 'Crear key' : 'Create key')}
      </button>
    </div>
  </div>

  {#if error}
    <div class="conn-status s-err">{error}</div>
  {/if}

  {#if loading}
    <div class="conn-status s-busy">{es ? 'Cargando…' : 'Loading…'}</div>
  {:else if keys.length === 0}
    <div class="conn-status">{es ? 'Sin keys todavía.' : 'No keys yet.'}</div>
  {:else}
    <div class="provider-list">
      {#each keys as k (k.id)}
        <div class="provider-row">
          <div>
            <div class="prov-name">{k.label}</div>
            <div class="prov-endpoint">{es ? 'Creada' : 'Created'}: {new Date(k.createdAt).toLocaleString()}</div>
          </div>
          <button class="btn-danger" type="button" onclick={() => revoke(k.id)}>
            {es ? 'Revocar' : 'Revoke'}
          </button>
        </div>
      {/each}
    </div>
  {/if}
</section>

<style>
  .acct-row {
    display: flex; align-items: center; justify-content: space-between; gap: 12px;
  }
  .acct-name { font-size: 13px; font-weight: 600; color: var(--text); }
  .acct-sub { font-size: 11px; color: var(--text-3); margin-top: 2px; }

  .fresh {
    display: flex; flex-direction: column; gap: 8px;
    background: var(--bg); border: 1px solid var(--accent);
    border-radius: 8px; padding: 12px;
  }
  .fresh-label { font-size: 11.5px; color: var(--text-2); }
  .fresh-row { display: flex; gap: 6px; align-items: center; }
  .fresh-key {
    flex: 1; font-family: var(--font-mono, monospace); font-size: 12px;
    color: var(--text); word-break: break-all;
    background: var(--surface); padding: 8px 10px; border-radius: 6px;
    border: 1px solid var(--border-2);
  }
  .dismiss {
    align-self: flex-start; background: transparent; border: none;
    color: var(--text-3); font-size: 11.5px; cursor: pointer; padding: 2px 0;
    font-family: inherit;
  }
  .dismiss:hover { color: var(--text-2); }
</style>
