<script lang="ts">
  import { app, fetchGithubAccounts, fetchGithubRepos } from '$lib/stores/app.svelte';
  import { conn } from '$lib/stores/connection.svelte';
  import { sendSocketMessage } from '$lib/stores/ws.svelte';
  import { onMount } from 'svelte';

  let repo       = $state(app.githubRepos[0] ?? '');
  let branch     = $state('main');
  let prompt     = $state('');
  let providerId = $state<string | undefined>(undefined);
  let model      = $state('');

  // Auto-fill model when provider changes
  $effect(() => {
    if (!conn.backend) return;
    const preset = conn.backend.providers.find((p) => p.id === providerId);
    if (preset) model = preset.activeModel ?? '';
  });

  onMount(() => {
    fetchGithubAccounts();
  });

  function launch() {
    if (!prompt.trim()) return;
    app.pendingCoderForm = {
      repo,
      base_branch: branch,
      prompt,
      provider_id: providerId || undefined,
      model: model || undefined,
    };
    sendSocketMessage({
      type: 'launch_coder_job',
      session_id: app.activeChatId ?? crypto.randomUUID(),
      repo,
      base_branch: branch,
      prompt,
      provider_id: providerId || undefined,
      model: model || undefined,
    });
  }

  function connectGitHub() {
    sendSocketMessage({ type: 'github_connect' });
  }

  function pickAccount(login: string) {
    fetchGithubRepos(login);
  }

  $effect(() => {
    if (app.githubRepos.length > 0 && !repo) {
      repo = app.githubRepos[0];
    }
  });
</script>

<div class="job-form">
  <div class="form-title">New agent job</div>
  <div class="form-sub">The agent clones, edits, and opens a PR autonomously on a parallel branch.</div>

  <!-- GitHub banner -->
  <div class="gh-banner">
    <div class="gh-icon">
      <svg viewBox="0 0 16 16" fill="currentColor">
        <path d="M8 0C3.58 0 0 3.58 0 8c0 3.54 2.29 6.53 5.47 7.59.4.07.55-.17.55-.38 0-.19-.01-.82-.01-1.49-2.01.37-2.53-.49-2.69-.94-.09-.23-.48-.94-.82-1.13-.28-.15-.68-.52-.01-.53.63-.01 1.08.58 1.23.82.72 1.21 1.87.87 2.33.66.07-.52.28-.87.51-1.07-1.78-.2-3.64-.89-3.64-3.95 0-.87.31-1.59.82-2.15-.08-.2-.36-1.02.08-2.12 0 0 .67-.21 2.2.82.64-.18 1.32-.27 2-.27.68 0 1.36.09 2 .27 1.53-1.04 2.2-.82 2.2-.82.44 1.1.16 1.92.08 2.12.51.56.82 1.27.82 2.15 0 3.07-1.87 3.75-3.65 3.95.29.25.54.73.54 1.48 0 1.07-.01 1.93-.01 2.2 0 .21.15.46.55.38A8.012 8.012 0 0 0 16 8c0-4.42-3.58-8-8-8z"/>
      </svg>
    </div>
    <div class="gh-info">
      {#if app.githubAccounts.length > 0}
        <b>@{app.githubAccounts[0].login}</b>
        <span>GitHub linked · {app.githubRepos.length} repos available</span>
      {:else}
        <b>GitHub account</b>
        <span>Link to browse repos and push on your behalf</span>
      {/if}
    </div>
    {#if app.githubAccounts.length > 0}
      {#if app.githubRepos.length === 0}
        <button class="gh-badge connect" onclick={() => pickAccount(app.githubAccounts[0].login)}>Sync repos</button>
      {:else}
        <span class="gh-badge linked">✓ Linked</span>
      {/if}
    {:else}
      <button class="gh-badge connect" onclick={connectGitHub}>Connect GitHub</button>
    {/if}
  </div>

  <!-- Repo + branch -->
  <div class="row-grid">
    <div class="field">
      <label class="flabel">Repository</label>
      {#if app.githubRepos.length > 0}
        <select class="finput" bind:value={repo}>
          {#each app.githubRepos as r}
            <option value={r}>{r}</option>
          {/each}
        </select>
      {:else}
        <input class="finput" bind:value={repo} placeholder="github.com/user/repo" />
      {/if}
    </div>
    <div class="field">
      <label class="flabel">
        Base branch
        <span class="flabel-hint">→ agent creates {branch}-coder</span>
      </label>
      <input class="finput" bind:value={branch} placeholder="main" />
    </div>
  </div>

  <!-- Provider / model -->
  {#if conn.backend && conn.backend.providers.length > 0}
  <div class="row-grid" style="margin-top: 10px">
    <div class="field">
      <label class="flabel">Provider <span class="flabel-hint">(optional — uses server default)</span></label>
      <select class="finput" bind:value={providerId}>
        <option value={undefined}>Server default</option>
        {#each conn.backend.providers as p}
          <option value={p.id}>{p.label}</option>
        {/each}
      </select>
    </div>
    <div class="field">
      <label class="flabel">Model</label>
      <input class="finput" bind:value={model} placeholder="e.g. gpt-4o, qwen3:35b" />
    </div>
  </div>
  {/if}

  <!-- Prompt -->
  <div class="field" style="margin-top: 10px">
    <label class="flabel">Describe what you want the agent to do</label>
    <div class="prompt-card" class:focused={prompt.length > 0}>
      <textarea
        class="prompt-ta"
        bind:value={prompt}
        placeholder="e.g. Add rate limiting middleware to all API routes. Use tower-governor. Limit: 100 req/min per IP. Exclude WebSocket routes."
      ></textarea>
      <div class="prompt-footer">
        <button class="att-btn">
          <svg viewBox="0 0 16 16" fill="currentColor">
            <path d="M4.5 3a2.5 2.5 0 0 1 5 0v9a1.5 1.5 0 0 1-3 0V5a.5.5 0 0 1 1 0v7a.5.5 0 0 0 1 0V3a1.5 1.5 0 1 0-3 0v9a2.5 2.5 0 0 0 5 0V5a.5.5 0 0 1 1 0v7a3.5 3.5 0 1 1-7 0z"/>
          </svg>
          Attach context
        </button>
        <button class="att-btn">
          <svg viewBox="0 0 16 16" fill="currentColor">
            <path d="M14 14V4.5L9.5 0H4a2 2 0 0 0-2 2v12a2 2 0 0 0 2 2h8a2 2 0 0 0 2-2M9.5 3A1.5 1.5 0 0 0 11 4.5h2V14a1 1 0 0 1-1 1H4a1 1 0 0 1-1-1V2a1 1 0 0 1 1-1h5.5z"/>
          </svg>
          Add PDF spec
        </button>
      </div>
    </div>
  </div>

  <button class="launch-btn" onclick={launch} disabled={!prompt.trim()}>
    <svg viewBox="0 0 16 16" fill="currentColor">
      <path d="M11.596 8.697l-6.363 3.692c-.54.313-1.233-.066-1.233-.697V4.308c0-.63.692-1.01 1.233-.696l6.363 3.692a.802.802 0 0 1 0 1.393"/>
    </svg>
    Launch agent
  </button>
</div>

<style>
.job-form {
  width: 100%; max-width: 620px;
}

.form-title { font-size: 18px; font-weight: 700; margin-bottom: 4px; letter-spacing: -0.02em; }
.form-sub   { font-size: 13px; color: var(--text-3); margin-bottom: 20px; }

/* GitHub banner */
.gh-banner {
  display: flex; align-items: center; gap: 10px;
  background: var(--surface); border: 1px solid var(--border);
  border-radius: var(--r); padding: 12px 14px; margin-bottom: 16px;
}
.gh-icon {
  width: 32px; height: 32px; background: var(--surface-2);
  border: 1px solid var(--border-2); border-radius: 8px;
  display: flex; align-items: center; justify-content: center; flex-shrink: 0;
}
.gh-icon svg { width: 17px; height: 17px; fill: var(--text-2); }
.gh-info { flex: 1; }
.gh-info b { font-size: 13px; display: block; margin-bottom: 1px; }
.gh-info span { font-size: 12px; color: var(--text-3); }
.gh-badge {
  padding: 5px 12px; border-radius: var(--r-sm);
  font-size: 12.5px; font-weight: 500; white-space: nowrap; cursor: pointer;
  font-family: inherit;
}
.gh-badge.linked  { background: var(--green-soft); border: 1px solid rgba(74,222,128,0.3); color: var(--green); cursor: default; }
.gh-badge.connect { background: var(--surface-2); border: 1px solid var(--border-2); color: var(--text); transition: all 0.1s; }
.gh-badge.connect:hover { border-color: var(--border-2); background: var(--surface-3); }

/* Fields */
.row-grid { display: grid; grid-template-columns: 1fr 1fr; gap: 10px; }
.field { display: flex; flex-direction: column; gap: 3px; }
.flabel { font-size: 11.5px; color: var(--text-2); font-weight: 500; }
.flabel-hint { color: var(--text-3); font-weight: 400; font-family: var(--font-mono); font-size: 11px; }
.finput {
  background: var(--surface); border: 1px solid var(--border-2);
  color: var(--text); padding: 8px 11px; border-radius: var(--r-sm);
  font-size: 13px; font-family: inherit; outline: none; transition: border-color 0.15s;
  appearance: none;
}
.finput:focus { border-color: rgba(124,106,247,0.5); }
.finput::placeholder { color: var(--text-3); }

/* Prompt card */
.prompt-card {
  background: var(--surface); border: 1px solid var(--border-2);
  border-radius: var(--r); overflow: hidden; transition: border-color 0.15s;
}
.prompt-card:focus-within, .prompt-card.focused { border-color: rgba(124,106,247,0.4); }
.prompt-ta {
  width: 100%; background: transparent; border: none; outline: none;
  color: var(--text); padding: 11px 13px 6px; font-size: 13.5px;
  font-family: inherit; resize: none; line-height: 1.6;
  min-height: 88px; max-height: 200px;
}
.prompt-ta::placeholder { color: var(--text-3); }
.prompt-footer {
  display: flex; align-items: center; gap: 3px;
  padding: 5px 9px 8px; border-top: 1px solid var(--border);
}
.att-btn {
  display: flex; align-items: center; gap: 4px;
  padding: 4px 9px; border-radius: 5px;
  background: transparent; border: none;
  color: var(--text-3); font-size: 12px; cursor: pointer;
  font-family: inherit; transition: all 0.1s;
}
.att-btn svg { width: 12px; height: 12px; }
.att-btn:hover { background: var(--surface-2); color: var(--text-2); }

/* Launch */
.launch-btn {
  width: 100%; padding: 10px; margin-top: 10px;
  background: var(--accent); border: none; color: #fff;
  border-radius: var(--r-sm); cursor: pointer;
  font-size: 13.5px; font-weight: 600; font-family: inherit;
  display: flex; align-items: center; justify-content: center; gap: 8px;
  transition: opacity 0.15s;
}
.launch-btn:not(:disabled):hover { opacity: 0.88; }
.launch-btn:disabled { opacity: .35; cursor: default; }
.launch-btn svg { width: 14px; height: 14px; }
</style>
