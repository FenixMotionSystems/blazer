<script lang="ts">
  import Icon from '$lib/components/ui/Icon.svelte';
  import type { IconName } from '$lib/components/ui/Icon.svelte';
  import { modelName } from '$lib/settings/modelCards';
  import { modelsOfKind } from '$lib/modelCatalog';
  import { app, fetchGithubAccounts, fetchGithubBranches, fetchGithubRepos, fetchProjects, startCoderLaunch } from '$lib/stores/app.svelte';
  import { conn, serverFetch, effectiveServerUrl } from '$lib/stores/connection.svelte';
  import { sendSocketMessage } from '$lib/stores/ws.svelte';
  import { onMount } from 'svelte';
  import { copyFor } from '$lib/i18n';
  import type { AttachType, Attachment } from '$lib/types';
  import Dropdown from '$lib/components/ui/Dropdown.svelte';
  import { selectableProviders } from '$lib/providerEnabled';

  const copy = $derived(copyFor(app.locale));


  // A form opened from a job that cannot be continued (lote 193) arrives with
  // that job's repo, base branch and task. The draft is read once and dropped:
  // the next "new job" is the blank form it always was.
  const draft = app.coderFormDraft;

  let repo       = $state(draft?.repo || app.githubRepos[0] || '');
  let branch     = $state(draft?.base_branch || 'main');
  let prompt     = $state(draft?.prompt || '');
  let providerId = $state<string | undefined>(undefined);
  let model      = $state('');
  // DA5: the project this job belongs to, if any. It brings that project's
  // knowledge and memory to the working agent; without one the job is what it
  // was (the launch session's own scope).
  let project    = $state('');
  let attachments = $state<Attachment[]>([]);
  let uploading  = $state(false);
  const draftSessionId =
    globalThis.crypto?.randomUUID?.()
    ?? `coder-${Date.now()}-${Math.random().toString(36).slice(2)}`;

  // Only providers actually configured (or the active one) — same filter as
  // Settings' RoutingSection. The dropdown used to list ALL known providers,
  // most without a key, so picking one 401'd (live 2026-07-09).
  const backendProviders = $derived(
    selectableProviders(conn.backend?.providers).filter(
      (p) => p.configured !== false || p.id === conn.backend?.activeProviderId
    )
  );

  const activeBackendProvider = $derived(
    backendProviders.find(p => p.id === providerId) ?? null
  );

  // Only what can hold a coder job: a provider's image generator, ear or
  // embedding model is not a model that can take a job (08-12).
  const availableModels = $derived(
    activeBackendProvider
      ? modelsOfKind(activeBackendProvider, activeBackendProvider.models ?? [], 'chat')
      : []
  );

  // Auto-fill model when provider changes
  $effect(() => {
    if (activeBackendProvider) {
      const active = activeBackendProvider.activeModel;
      model = active && availableModels.includes(active) ? active : availableModels[0] || '';
    } else {
      model = '';
    }
  });

  // Fetch branches when repo changes
  $effect(() => {
    if (repo && app.githubAccounts.length > 0) {
      fetchGithubBranches(app.githubAccounts[0].login, repo);
    }
  });

  onMount(() => {
    // The draft arrived with this form and is spent: the next one opens blank.
    app.coderFormDraft = null;
    fetchGithubAccounts();
    fetchProjects();
  });

  // Once an account is linked, auto-load its repos so the form shows the repo
  // picker (not the free-text fallback). Without this, a connected user could land
  // on the raw "github.com/user/repo" input and have to click "Sync repos" by hand.
  let _autoReposFetched = false;
  $effect(() => {
    if (app.githubAccounts.length > 0 && app.githubRepos.length === 0 && !_autoReposFetched) {
      _autoReposFetched = true;
      fetchGithubRepos(app.githubAccounts[0].login);
    }
  });

  function launch() {
    if (!prompt.trim() || app.coderLaunching) return;
    startCoderLaunch({
      session_id: draftSessionId,
      repo,
      base_branch: branch,
      prompt,
      project: project || undefined,
      provider_id: providerId || undefined,
      model: model || undefined,
    });
    sendSocketMessage({
      type: 'launch_coder_job',
      session_id: draftSessionId,
      repo,
      base_branch: branch,
      prompt,
      project: project || undefined,
      attachment_ids: attachments.map(a => a.id).filter((id): id is string => Boolean(id)),
      provider_id: providerId || undefined,
      model: model || undefined,
    });
  }

  let _githubPollTimer: ReturnType<typeof setInterval> | null = null;

  async function connectGitHub() {
    const baseUrl = effectiveServerUrl();
    console.log('[blazer:github] connectGitHub via REST', baseUrl);

    // Show device code immediately if we already have one from a previous attempt
    // Otherwise, fire POST (which blocks while polling on server) but also
    // start polling GET /api/github/accounts in parallel so the UI updates
    // as soon as the user completes auth — regardless of whether the POST returns.
    const pollController = new AbortController();

    // Poll for accounts every 3s (non-blocking)
    if (_githubPollTimer) clearInterval(_githubPollTimer);
    _githubPollTimer = setInterval(async () => {
      try {
        const res = await serverFetch(`${baseUrl}/api/github/accounts`);
        const data = await res.json();
        if (data.accounts?.length > 0) {
          console.log('[blazer:github] accounts found via poll:', data.accounts);
          app.githubAccounts = data.accounts;
          app.githubDeviceCode = null;
          app.githubAuthError = null;
          if (_githubPollTimer) { clearInterval(_githubPollTimer); _githubPollTimer = null; }
          pollController.abort();
        }
      } catch { /* ignore */ }
    }, 3000);

    try {
      const res = await serverFetch(`${baseUrl}/api/github/connect`, {
        method: 'POST',
        signal: pollController.signal,
      });
      const data = await res.json();
      console.log('[blazer:github] REST response:', data);
      if (data.user_code) {
        app.githubDeviceCode = {
          user_code: data.user_code,
          verification_uri: data.verification_uri,
          expires_in: data.expires_in,
        };
      } else if (data.error) {
        app.githubAuthError = data.error;
        if (_githubPollTimer) { clearInterval(_githubPollTimer); _githubPollTimer = null; }
      }
    } catch (err: any) {
      if (err?.name === 'AbortError') {
        console.log('[blazer:github] POST aborted (accounts found via poll)');
      } else {
        console.error('[blazer:github] REST error:', err);
        app.githubAuthError = String(err);
        if (_githubPollTimer) { clearInterval(_githubPollTimer); _githubPollTimer = null; }
      }
    }
  }

  function pickAccount(login: string) {
    fetchGithubRepos(login);
  }

  $effect(() => {
    if (app.githubRepos.length > 0 && !repo) {
      repo = app.githubRepos[0];
    }
  });

  // Attachments logic
  function triggerFilePicker(accept: string) {
    const input = document.createElement('input');
    input.type = 'file';
    input.multiple = true;
    input.accept = accept;
    input.onchange = async (e) => {
      const files = (e.target as HTMLInputElement).files;
      if (!files || files.length === 0) return;

      uploading = true;
      const formData = new FormData();
      for (let i = 0; i < files.length; i++) {
        formData.append('file', files[i]);
      }

      try {
        const res = await serverFetch(`${effectiveServerUrl()}/api/files/upload/${draftSessionId}`, {
          method: 'POST',
          body: formData
        });
        if (!res.ok) throw new Error('Upload failed');
        const data = await res.json();
        for (const f of data.files) {
          attachments = [...attachments, {
            id: f.id,
            type: classifyToAttachType(f.kind),
            name: f.originalName ?? f.original_name ?? 'upload',
            size: formatBytes(f.sizeBytes ?? f.size_bytes ?? 0),
            mimeType: f.mimeType ?? f.mime_type,
            kind: f.kind,
            relativePath: f.relativePath ?? f.relative_path,
          }];
        }
      } catch (err) {
        console.error('File upload err:', err);
      } finally {
        uploading = false;
      }
    };
    input.click();
  }

  function classifyToAttachType(backendKind: string): AttachType {
    const k = (backendKind || '').toLowerCase();
    switch (k) {
      case 'image': return 'img';
      case 'audio': return 'aud';
      case 'pdf': return 'pdf';
      case 'docx': return 'doc';
      case 'spreadsheet': return 'xls';
      case 'presentation': return 'ppt';
      case 'markdown': return 'md';
      case 'code': return 'code';
      default: return 'code';
    }
  }

  function formatBytes(bytes: number) {
    if (bytes === 0) return '0 B';
    const k = 1024, sizes = ['B', 'KB', 'MB', 'GB'], i = Math.floor(Math.log(bytes) / Math.log(k));
    return parseFloat((bytes / Math.pow(k, i)).toFixed(1)) + ' ' + sizes[i];
  }

  function removeAttachment(index: number) {
    attachments = attachments.filter((_, idx) => idx !== index);
  }

  const CHIP_COLOR: Record<string, string> = {
    img: 'chip-green', pdf: 'chip-yellow', aud: 'chip-blue',
    doc: 'chip-blue',  xls: 'chip-green', ppt: 'chip-red',
    code: 'chip-accent', md: 'chip-dim',
  };
  const CHIP_ICON: Record<string, IconName> = {
    img: 'image', pdf: 'file', aud: 'mic', doc: 'note',
    xls: 'chart', ppt: 'slides', code: 'code', md: 'file',
  };
</script>

<div class="job-form">
  <div class="form-title">{copy.newAgentJob}</div>
  <div class="form-sub">{copy.agentJobDesc}</div>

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
        <span>{copy.githubLinked.replace('{count}', String(app.githubRepos.length))}</span>
      {:else}
        <b>{copy.githubAccount}</b>
        <span>{copy.linkToBrowse}</span>
      {/if}
    </div>
    {#if app.githubAccounts.length > 0}
      {#if app.githubRepos.length === 0}
        <button class="gh-badge connect" onclick={() => pickAccount(app.githubAccounts[0].login)}>{copy.syncRepos}</button>
      {:else}
        <span class="gh-badge linked">{copy.linked}</span>
      {/if}
    {:else}
      <button class="gh-badge connect" onclick={connectGitHub}>{copy.connectGithub}</button>
    {/if}
  </div>

  <!-- Repo + branch -->
  <div class="row-grid">
    <div class="field">
      <label class="flabel">{copy.repository}</label>
      {#if app.githubRepos.length > 0}
        <Dropdown
          options={app.githubRepos.map(r => ({ value: r, label: r }))}
          value={repo}
          onchange={(v) => repo = v}
        />
      {:else}
        <input class="finput" bind:value={repo} placeholder={copy.repoPlaceholder} />
      {/if}
    </div>
    <div class="field">
      <label class="flabel">{copy.baseBranch}</label>
      {#if app.githubBranches.length > 0}
        <Dropdown
          options={app.githubBranches.map(b => ({ value: b, label: b }))}
          value={branch}
          onchange={(v) => branch = v}
        />
      {:else}
        <input class="finput" bind:value={branch} placeholder="main" />
      {/if}
      <!-- Under the field: beside the label it wraps, and pushes this field
           below the one next to it. -->
      <span class="flabel-hint">{copy.baseBranchHint}</span>
    </div>
  </div>

  <!-- Project (optional, DA5) -->
  <div class="field" style="margin-top: 10px">
    <label class="flabel">
      {copy.jobProject}
      <span class="flabel-hint">{copy.jobProjectHint}</span>
    </label>
    <Dropdown
      options={[
        { value: '', label: copy.noProject },
        ...(app.projects ?? []).map((p) => ({ value: p.slug, label: p.name })),
      ]}
      value={project}
      onchange={(v) => project = v}
    />
  </div>

  <!-- Provider / model -->
  {#if backendProviders.length > 0}
  <div class="row-grid" style="margin-top: 10px">
    <div class="field">
      <label class="flabel">{copy.providerOptional}</label>
      <Dropdown
        options={[
          { value: '', label: copy.serverDefault },
          ...backendProviders.map(p => ({ value: p.id, label: p.label }))
        ]}
        value={providerId ?? ''}
        onchange={(v) => providerId = v || undefined}
      />
    </div>
    <div class="field">
      <label class="flabel">{copy.model}</label>
      {#if availableModels.length > 0}
        <Dropdown
          options={availableModels.map(m => ({ value: m, label: modelName(conn.backend?.providers, providerId, m) }))}
          value={model}
          onchange={(v) => model = v}
        />
      {:else}
        <input class="finput" bind:value={model} placeholder={copy.modelPlaceholder} />
      {/if}
    </div>
  </div>
  {/if}

  <!-- Prompt -->
  <div class="field" style="margin-top: 10px">
    <label class="flabel">{copy.describeWhatYouWant}</label>
    <div class="prompt-card" class:focused={prompt.length > 0}>
      <textarea
        class="prompt-ta"
        bind:value={prompt}
        placeholder={copy.promptPlaceholder}
      ></textarea>

      <!-- Pending attachments display -->
      {#if attachments.length > 0}
        <div class="pending-attachments">
          {#each attachments as att, idx}
            <span class="att-chip {CHIP_COLOR[att.type] ?? 'chip-accent'}">
              <Icon name={CHIP_ICON[att.type] ?? 'paperclip'} size={13} /> {att.name} ({att.size})
              <button type="button" class="chip-rm" onclick={() => removeAttachment(idx)}>×</button>
            </span>
          {/each}
        </div>
      {/if}

      <div class="prompt-footer">
        <button type="button" class="att-btn" onclick={() => triggerFilePicker('*/*')} disabled={uploading}>
          <svg viewBox="0 0 16 16" fill="currentColor">
            <path d="M4.5 3a2.5 2.5 0 0 1 5 0v9a1.5 1.5 0 0 1-3 0V5a.5.5 0 0 1 1 0v7a.5.5 0 0 0 1 0V3a1.5 1.5 0 1 0-3 0v9a2.5 2.5 0 0 0 5 0V5a.5.5 0 0 1 1 0v7a3.5 3.5 0 1 1-7 0z"/>
          </svg>
          {uploading ? '...' : copy.attachContext}
        </button>
        <button type="button" class="att-btn" onclick={() => triggerFilePicker('.md')} disabled={uploading}>
          <svg viewBox="0 0 16 16" fill="currentColor">
            <path d="M14 14V4.5L9.5 0H4a2 2 0 0 0-2 2v12a2 2 0 0 0 2 2h8a2 2 0 0 0 2-2M9.5 3A1.5 1.5 0 0 0 11 4.5h2V14a1 1 0 0 1-1 1H4a1 1 0 0 1-1-1V2a1 1 0 0 1 1-1h5.5z"/>
          </svg>
          {uploading ? '...' : copy.addSpecFile}
        </button>
      </div>
    </div>
  </div>

  {#if app.coderLaunchError}
    <p class="launch-error" role="alert">{app.coderLaunchError}</p>
  {/if}

  <button
    class="launch-btn"
    onclick={launch}
    disabled={!prompt.trim() || uploading || app.coderLaunching}
  >
    <svg viewBox="0 0 16 16" fill="currentColor">
      <path d="M11.596 8.697l-6.363 3.692c-.54.313-1.233-.066-1.233-.697V4.308c0-.63.692-1.01 1.233-.696l6.363 3.692a.802.802 0 0 1 0 1.393"/>
    </svg>
    {app.coderLaunching ? copy.launching : copy.launchAgent}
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
  min-height: var(--ctl-h); background: var(--bg); border: 1px solid var(--border-2);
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
  padding-bottom: 4px;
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
  margin-top: 6px;
}
.att-btn {
  display: flex; align-items: center; gap: 4px;
  padding: 4px 9px; border-radius: 5px;
  background: transparent; border: none;
  color: var(--text-3); font-size: 12px; cursor: pointer;
  font-family: inherit; transition: all 0.1s;
}
.att-btn svg { width: 12px; height: 12px; }
.att-btn:hover:not(:disabled) { background: var(--surface-2); color: var(--text-2); }
.att-btn:disabled { opacity: 0.5; cursor: not-allowed; }

/* Launch */
.launch-error {
  margin-top: 10px;
  padding: 8px 11px;
  border: 1px solid rgba(248,113,113,0.35);
  border-radius: var(--r-sm);
  background: rgba(248,113,113,0.08);
  color: var(--red);
  font-size: 12.5px;
  line-height: 1.5;
  white-space: pre-wrap;
}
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

/* Pending attachments display inside JobForm */
.pending-attachments {
  display: flex;
  flex-wrap: wrap;
  gap: 5px;
  padding: 6px 12px;
}

.att-chip {
  display: inline-flex; align-items: center; gap: 4px;
  padding: 3px 8px; border-radius: 20px;
  font-size: 11px; font-weight: 500;
  border: 1px solid transparent;
  animation: scale-pop 0.2s ease-out;
}
.chip-rm {
  background: transparent; border: none; cursor: pointer;
  color: inherit; opacity: .5; font-size: 14px; line-height: 1;
  padding: 0 0 0 2px; font-family: inherit;
  transition: opacity 0.15s;
}
.chip-rm:hover { opacity: 1; }

.chip-green  { background: rgba(74,222,128,0.08);  border-color: rgba(74,222,128,0.25);  color: var(--green);  }
.chip-yellow { background: rgba(251,191,36,0.08);  border-color: rgba(251,191,36,0.25);  color: var(--yellow); }
.chip-blue   { background: rgba(96,165,250,0.08);  border-color: rgba(96,165,250,0.25);  color: var(--blue);   }
.chip-red    { background: rgba(248,113,113,0.08); border-color: rgba(248,113,113,0.25); color: var(--red);    }
.chip-accent { background: color-mix(in srgb, var(--accent) 8%, transparent); border-color: color-mix(in srgb, var(--accent) 25%, transparent); color: var(--accent); }
.chip-dim    { background: rgba(255,255,255,0.04); border-color: rgba(255,255,255,0.1);  color: var(--text-2); }

@keyframes scale-pop {
  0% { transform: scale(0.9); opacity: 0; }
  100% { transform: scale(1); opacity: 1; }
}

@media (max-width: 580px) {
  .row-grid {
    grid-template-columns: 1fr;
  }
}

@media (max-width: 480px) {
  .gh-banner {
    flex-direction: column;
    align-items: stretch;
    text-align: center;
    gap: 8px;
    padding: 12px;
  }
  .gh-icon {
    align-self: center;
  }
  .gh-badge {
    align-self: center;
  }
}
</style>
