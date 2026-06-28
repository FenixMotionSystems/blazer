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
  import { effectiveServerUrl, conn } from '$lib/stores/connection.svelte';

  const es = $derived(app.locale !== 'en');

  let keys = $state<ApiKeyInfo[]>([]);
  let loading = $state(false);
  let error = $state('');
  let newLabel = $state('');
  let creating = $state(false);
  // The raw secret is shown ONCE, right after creation.
  let freshKey = $state<{ key: string; label: string } | null>(null);
  let copied = $state(false);

  let username = $state('');
  let role = $state('');
  let checkingAuth = $state(true);
  let authError = $state(false);

  async function loadMe() {
    checkingAuth = true;
    authError = false;
    try {
      const base = effectiveServerUrl();
      if (!base) {
        authError = true;
        return;
      }
      const token = conn.config.apiToken?.trim();
      if (!token) {
        authError = true;
        return;
      }
      const res = await fetch(`${base}/api/auth/me`, {
        headers: { authorization: `Bearer ${token}` },
        signal: AbortSignal.timeout(5000),
      });
      if (res.ok) {
        const data = await res.json() as { username?: string; role?: string };
        username = data.username ?? '';
        role = data.role ?? '';
        // Sync back to the global auth store
        auth.username = username;
        auth.role = role;
      } else {
        authError = true;
      }
    } catch {
      authError = true;
    } finally {
      checkingAuth = false;
    }
  }

  $effect(() => {
    void loadMe();
  });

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

  $effect(() => {
    if (!checkingAuth && !authError && username) {
      void refresh();
    }
  });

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

{#if checkingAuth}
  <section class="card">
    <div class="card-label">{es ? 'Cuenta' : 'Account'}</div>
    <div class="conn-status s-busy">{es ? 'Verificando sesión…' : 'Verifying session…'}</div>
  </section>
{:else if authError || !username}
  <section class="card">
    <div class="card-label">{es ? 'Cuenta' : 'Account'}</div>
    <div class="acct-row">
      <div>
        <div class="acct-name">{es ? 'No autenticado' : 'Not authenticated'}</div>
        <div class="acct-sub">{es ? 'Debes iniciar sesión para ver los detalles de tu cuenta y gestionar API keys.' : 'You must log in to view your account details and manage API keys.'}</div>
      </div>
      <button class="test-btn" type="button" onclick={logout}>
        {es ? 'Iniciar sesión' : 'Log in'}
      </button>
    </div>
  </section>
{:else}
  <section class="card">
    <div class="card-label">{es ? 'Cuenta' : 'Account'}</div>
    <div class="acct-row">
      <div>
        <div class="acct-name">
          {username}
          {#if role}
            <span class="role-badge role-{role.toLowerCase()}">{role}</span>
          {/if}
        </div>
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
{/if}

<style>
  .acct-row {
    display: flex; align-items: center; justify-content: space-between; gap: 12px; flex-wrap: wrap;
  }
  .acct-name { font-size: 13px; font-weight: 600; color: var(--text); display: flex; align-items: center; }
  .acct-sub { font-size: 11px; color: var(--text-3); margin-top: 2px; }

  .role-badge {
    display: inline-block;
    font-size: 10px;
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: 0.05em;
    padding: 2px 6px;
    border-radius: 4px;
    margin-left: 8px;
    vertical-align: middle;
  }
  .role-admin {
    background: rgba(155, 135, 255, 0.15);
    color: var(--accent);
    border: 1px solid rgba(155, 135, 255, 0.3);
  }
  .role-user {
    background: var(--surface-2);
    color: var(--text-2);
    border: 1px solid var(--border-2);
  }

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
