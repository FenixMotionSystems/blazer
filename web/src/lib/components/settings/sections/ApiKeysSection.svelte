<script lang="ts">
  import { copyFor } from '$lib/i18n';
  import { copyText } from '$lib/clipboard';
  import { app, fetchGithubAccounts, fetchGithubRepos } from '$lib/stores/app.svelte';
  import Dropdown from '$lib/components/ui/Dropdown.svelte';
  import { keyRepoOptions, lastUseOf } from '$lib/apiKeys';
  import {
    auth,
    createApiKey,
    listApiKeys,
    logout,
    revokeApiKey,
    type ApiKeyInfo,
  } from '$lib/stores/auth.svelte';
  import { effectiveServerUrl, conn } from '$lib/stores/connection.svelte';

  const copy = $derived(copyFor(app.locale));

  let keys = $state<ApiKeyInfo[]>([]);
  let usesSince = $state<string | undefined>(undefined);
  // What the new key opens. Said by the person, not guessed from an empty box.
  let scope = $state<'account' | 'coder'>('account');
  let newRepos = $state<string[]>([]);
  // Only for a server with no GitHub account to list repositories from.
  let typedRepos = $state('');
  const reposToSend = $derived(
    scope === 'account' ? [] : [...newRepos, ...typedRepos.split(/[\s,]+/).filter(Boolean)],
  );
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

  // The list is asked for once, when it is first needed.
  let askedAccounts = false;
  let askedRepos = false;
  $effect(() => {
    if (scope !== 'coder' || app.githubRepos.length > 0) return;
    const login = app.githubAccounts[0]?.login;
    if (login) {
      if (askedRepos) return;
      askedRepos = true;
      fetchGithubRepos(login);
    } else if (!askedAccounts) {
      askedAccounts = true;
      fetchGithubAccounts();
    }
  });

  function lastUse(key: ApiKeyInfo): string {
    const use = lastUseOf(key, usesSince);
    if (!use) return '';
    const text = use.used ? copy.apiKeyLastUsed : copy.apiKeyUnused;
    return text.replace('{date}', new Date(use.at).toLocaleString());
  }

  async function refresh() {
    loading = true;
    error = '';
    try {
      ({ keys, usesSince } = await listApiKeys());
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
    if (creating || (scope === 'coder' && reposToSend.length === 0)) return;
    creating = true;
    error = '';
    copied = false;
    try {
      freshKey = await createApiKey(newLabel, reposToSend);
      newLabel = '';
      newRepos = [];
      typedRepos = '';
      scope = 'account';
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
    copied = await copyText(freshKey.key);
  }
</script>

{#if checkingAuth}
  <section class="card">
    <div class="card-label">{copy.account}</div>
    <div class="conn-status s-busy">{copy.verifyingSession}</div>
  </section>
{:else if authError || !username}
  <section class="card">
    <div class="card-label">{copy.account}</div>
    <div class="acct-row">
      <div>
        <div class="acct-name">{copy.notAuthenticated}</div>
        <div class="acct-sub">{copy.mustLogin}</div>
      </div>
      <button class="test-btn" type="button" onclick={logout}>
        {copy.logIn}
      </button>
    </div>
  </section>
{:else}
  <section class="card">
    <div class="card-label">{copy.account}</div>
    <div class="acct-row">
      <div>
        <div class="acct-name">
          {username}
          {#if role}
            <span class="role-badge role-{role.toLowerCase()}">{role}</span>
          {/if}
        </div>
        <div class="acct-sub">{copy.authenticatedWithJwt}</div>
      </div>
      <button class="btn-danger" type="button" onclick={logout}>
        {copy.logOut}
      </button>
    </div>
  </section>

  <section class="card">
    <div class="card-label">{copy.apiKeys}</div>
    <div class="hint-box">
      {copy.longLivedTokens}
    </div>

    {#if freshKey}
      <div class="fresh">
        <div class="fresh-label">
          {copy.copyKeyNow}
        </div>
        <div class="fresh-row">
          <code class="fresh-key">{freshKey.key}</code>
          <button class="test-btn" type="button" onclick={copyFresh}>
            {copied ? copy.copied : copy.copy}
          </button>
        </div>
        <button class="dismiss" type="button" onclick={() => { freshKey = null; copied = false; }}>
          {copy.done}
        </button>
      </div>
    {/if}

    <div class="field">
      <label class="flabel" for="key-label">{copy.labelOptional}</label>
      <div class="input-row">
        <!-- A name for a key, not a login: it sits right under the account's
             username, which is close enough for every password manager to
             offer to save it. The `name` says what the field is, and the
             ignore attributes tell each manager to stay out (see
             passwordManagers.test.ts). -->
        <input
          id="key-label"
          name="api-key-label"
          class="finput"
          autocomplete="off"
          data-1p-ignore="true"
          data-lpignore="true"
          data-bwignore="true"
          data-protonpass-ignore="true"
          bind:value={newLabel}
          placeholder={copy.apiKeyLabelExample}
        />
        <button class="test-btn" type="button" onclick={create} disabled={creating || (scope === 'coder' && reposToSend.length === 0)}>
          {creating ? "…" : copy.createKey}
        </button>
      </div>
    </div>

    <div class="field">
      <span class="flabel">{copy.apiKeyScope}</span>
      <Dropdown
        options={[
          { value: 'account', label: copy.apiKeyScopeAccount },
          { value: 'coder', label: copy.apiKeyScopeCoder },
        ]}
        value={scope}
        onchange={(v) => (scope = v === 'coder' ? 'coder' : 'account')}
      />
      <div class="hint-box">{scope === 'coder' ? copy.apiKeyScopeCoderHint : copy.apiKeyScopeAccountHint}</div>
    </div>

    {#if scope === 'coder'}
      <div class="field">
        {#if newRepos.length > 0}
          <div class="picked">
            {#each newRepos as repo (repo)}
              <span class="repo">
                {repo.endsWith('/*') ? copy.apiKeyAllOf.replace('{owner}', repo.slice(0, -2)) : repo}
                <button
                  type="button"
                  aria-label={copy.apiKeyRemoveRepo.replace('{repo}', repo)}
                  onclick={() => (newRepos = newRepos.filter((other) => other !== repo))}
                >×</button>
              </span>
            {/each}
          </div>
        {/if}
        {#if app.githubRepos.length > 0}
          <Dropdown
            options={keyRepoOptions(app.githubRepos, newRepos, copy.apiKeyAllOf)}
            value=""
            placeholder={copy.apiKeyAddRepo}
            onchange={(repo) => (newRepos = [...newRepos, repo])}
          />
        {:else}
          <label class="flabel" for="key-repos">{copy.apiKeyRepos}</label>
          <input
            id="key-repos"
            name="api-key-repos"
            class="finput"
            autocomplete="off"
            data-1p-ignore="true"
            data-lpignore="true"
            data-bwignore="true"
            data-protonpass-ignore="true"
            bind:value={typedRepos}
            placeholder={copy.apiKeyReposExample}
          />
        {/if}
      </div>
    {/if}

    {#if error}
      <div class="conn-status s-err">{error}</div>
    {/if}

    {#if loading}
      <div class="conn-status s-busy">{copy.loading}</div>
    {:else if keys.length === 0}
      <div class="conn-status">{copy.noKeysYet}</div>
    {:else}
      <div class="provider-list">
        {#each keys as k (k.id)}
          <div class="provider-row">
            <div>
              <div class="prov-name">{k.label}</div>
              <div class="prov-endpoint">{copy.created}: {new Date(k.createdAt).toLocaleString()}</div>
              {#if lastUse(k)}
                <div class="prov-endpoint">{lastUse(k)}</div>
              {/if}
              {#if k.repos}
                <div class="prov-endpoint">{copy.apiKeyServiceOnly} {k.repos.join(', ')}</div>
              {/if}
            </div>
            <button class="btn-danger" type="button" onclick={() => revoke(k.id)}>
              {copy.revoke}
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
    background: color-mix(in srgb, var(--accent) 15%, transparent);
    color: var(--accent);
    border: 1px solid color-mix(in srgb, var(--accent) 30%, transparent);
  }
  .role-user {
    background: var(--surface-2);
    color: var(--text-2);
    border: 1px solid var(--border-2);
  }

  .picked { display: flex; flex-wrap: wrap; gap: 6px; }
  .repo {
    display: inline-flex; align-items: center; gap: 6px; max-width: 100%;
    padding: 4px 6px 4px 10px; font-size: 12px; color: var(--text);
    background: var(--surface-2); border: 1px solid var(--border-2); border-radius: var(--r-sm);
    overflow-wrap: anywhere;
  }
  .repo button {
    background: none; border: none; color: var(--text-3); cursor: pointer;
    font: inherit; line-height: 1; padding: 2px 4px;
  }
  .repo button:hover { color: var(--text); }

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

  /* `flex: 1` sets the basis to zero but leaves min-width at auto, so the key
     still refused to shrink below its own length — the button went off-screen
     anyway. Both are needed. */
  .acct-name, .fresh-row > * { min-width: 0; }
  .fresh-key { overflow-wrap: anywhere; }
</style>
