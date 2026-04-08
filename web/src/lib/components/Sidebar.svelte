<script lang="ts">
  import { app }  from '$lib/stores/app.svelte';
  import { conn } from '$lib/stores/connection.svelte';

  const statusDot: Record<string, string> = {
    running: 'dot-accent',
    done:    'dot-green',
    failed:  'dot-red',
  };

  // Coder available unless server explicitly reports it can't (only when connected)
  const coderAvailable = $derived(
    conn.config.mode !== 'direct' &&
    conn.config.mode !== 'offline' &&
    (conn.status !== 'connected' || conn.caps.coder)
  );

  function openSettings() {
    app.prevMode = app.mode !== 'settings' ? app.mode : (app.prevMode ?? 'chat');
    app.mode = 'settings';
  }

  // Connection status label for footer
  const connLabel = $derived(() => {
    if (conn.config.mode === 'offline') return 'Offline';
    if (conn.config.mode === 'direct')  return conn.config.providerKind ?? 'Direct API';
    if (conn.status === 'connected')    return conn.caps.agentModel !== '—' ? conn.caps.agentModel : 'Connected';
    if (conn.status === 'error')        return 'Connection error';
    if (conn.status === 'connecting')   return 'Connecting…';
    return conn.config.serverUrl.replace('http://', '').replace('https://', '');
  });
</script>

<aside class="sidebar">
  <!-- Brand -->
  <div class="sidebar-top">
    <div class="brand">
      <div class="brand-icon">B</div>
      <div class="brand-name">blazer<em>coder</em></div>
    </div>

    <!-- Mode switcher -->
    <div class="mode-tabs">
      <button
        class="mode-tab"
        class:active={app.mode === 'chat'}
        onclick={() => app.mode = 'chat'}
      >
        <svg viewBox="0 0 16 16" fill="currentColor">
          <path d="M2.678 11.894a1 1 0 0 1 .287.801 10.97 10.97 0 0 1-.398 2c1.395-.323 2.247-.697 2.634-.893a1 1 0 0 1 .71-.074A8.06 8.06 0 0 0 8 14c3.996 0 7-2.807 7-6 0-3.192-3.004-6-7-6S1 4.808 1 8c0 1.468.617 2.83 1.678 3.894z"/>
        </svg>
        Chat
      </button>
      <button
        class="mode-tab"
        class:active={app.mode === 'coder'}
        class:disabled={!coderAvailable}
        disabled={!coderAvailable}
        onclick={() => { if (coderAvailable) app.mode = 'coder'; }}
        title={!coderAvailable ? 'blazer-remote unavailable in current connection mode' : ''}
      >
        <svg viewBox="0 0 16 16" fill="currentColor">
          <path d="M5.854 4.854a.5.5 0 1 0-.708-.708l-3.5 3.5a.5.5 0 0 0 0 .708l3.5 3.5a.5.5 0 0 0 .708-.708L2.707 8l3.147-3.146zm4.292 0a.5.5 0 0 1 .708-.708l3.5 3.5a.5.5 0 0 1 0 .708l-3.5 3.5a.5.5 0 0 1-.708-.708L13.293 8l-3.147-3.146z"/>
        </svg>
        Coder
        {#if !coderAvailable}
          <svg class="lock-icon" viewBox="0 0 16 16" fill="currentColor">
            <path d="M8 1a2 2 0 0 1 2 2v4H6V3a2 2 0 0 1 2-2m3 6V3a3 3 0 0 0-6 0v4a2 2 0 0 0-2 2v5a2 2 0 0 0 2 2h6a2 2 0 0 0 2-2V9a2 2 0 0 0-2-2"/>
          </svg>
        {/if}
      </button>
    </div>
  </div>

  <!-- Chat sessions -->
  {#if app.mode === 'chat'}
    <div class="sessions-panel">
      <div class="panel-actions">
        <div class="search-bar">
          <svg viewBox="0 0 16 16" fill="currentColor">
            <path d="M11.742 10.344a6.5 6.5 0 1 0-1.397 1.398h-.001q.044.06.098.115l3.85 3.85a1 1 0 0 0 1.415-1.414l-3.85-3.85a1 1 0 0 0-.115-.099zM12 6.5a5.5 5.5 0 1 1-11 0 5.5 5.5 0 0 1 11 0"/>
          </svg>
          <input type="text" placeholder="Search chats…" />
        </div>
        <button class="new-btn" onclick={() => {
          app.messages = [];
          app.activeChatId = null;
          app.isGenerating = false;
        }}>
          <svg viewBox="0 0 16 16" fill="currentColor">
            <path d="M8 4a.5.5 0 0 1 .5.5v3h3a.5.5 0 0 1 0 1h-3v3a.5.5 0 0 1-1 0v-3h-3a.5.5 0 0 1 0-1h3v-3A.5.5 0 0 1 8 4z"/>
          </svg>
          New chat
        </button>
      </div>

      <div class="sessions-list">
        {#if app.chatSessions.length > 0}
          <div class="list-label">Recent</div>
          {#each app.chatSessions as sess (sess.id)}
            <button
              class="sess-item"
              class:active={app.activeChatId === sess.id}
              onclick={() => app.activeChatId = sess.id}
            >
              <span class="sess-dot dot-dim"></span>
              <span class="sess-title">{sess.title}</span>
              <span class="sess-time">{sess.lastAt}</span>
            </button>
          {/each}
        {:else}
          <div class="empty-state">
            <div class="empty-icon">
              <svg viewBox="0 0 16 16" fill="currentColor">
                <path d="M2.678 11.894a1 1 0 0 1 .287.801 10.97 10.97 0 0 1-.398 2c1.395-.323 2.247-.697 2.634-.893a1 1 0 0 1 .71-.074A8.06 8.06 0 0 0 8 14c3.996 0 7-2.807 7-6 0-3.192-3.004-6-7-6S1 4.808 1 8c0 1.468.617 2.83 1.678 3.894z"/>
              </svg>
            </div>
            <span>No conversations yet</span>
          </div>
        {/if}
      </div>
    </div>

  <!-- Coder jobs -->
  {:else}
    <div class="sessions-panel">
      <div class="panel-actions">
        <button class="new-btn" onclick={() => { app.coderState = 'idle'; app.activeJobId = null; }}>
          <svg viewBox="0 0 16 16" fill="currentColor">
            <path d="M8 4a.5.5 0 0 1 .5.5v3h3a.5.5 0 0 1 0 1h-3v3a.5.5 0 0 1-1 0v-3h-3a.5.5 0 0 1 0-1h3v-3A.5.5 0 0 1 8 4z"/>
          </svg>
          New job
        </button>
      </div>

      <div class="sessions-list">
        {#if app.coderJobs.length > 0}
          <div class="list-label">Jobs</div>
          {#each app.coderJobs as job (job.id)}
            <button
              class="coder-job"
              class:active={app.activeJobId === job.id}
              onclick={() => { app.activeJobId = job.id; app.coderState = 'running'; }}
            >
              <div class="cj-top">
                <span class="cj-status {statusDot[job.status]}"></span>
                <span class="cj-repo">{job.repo.split('/')[1]}</span>
                <span class="cj-time">{job.createdAt}</span>
              </div>
              <div class="cj-task">{job.task}</div>
              <div class="cj-branch">⎇ {job.coderBranch}</div>
            </button>
          {/each}
        {:else}
          <div class="empty-state">
            <div class="empty-icon">
              <svg viewBox="0 0 16 16" fill="currentColor">
                <path d="M5.854 4.854a.5.5 0 1 0-.708-.708l-3.5 3.5a.5.5 0 0 0 0 .708l3.5 3.5a.5.5 0 0 0 .708-.708L2.707 8l3.147-3.146zm4.292 0a.5.5 0 0 1 .708-.708l3.5 3.5a.5.5 0 0 1 0 .708l-3.5 3.5a.5.5 0 0 1-.708-.708L13.293 8l-3.147-3.146z"/>
              </svg>
            </div>
            <span>No agent jobs yet</span>
          </div>
        {/if}
      </div>
    </div>
  {/if}

  <!-- Footer -->
  <div class="sidebar-footer">
    <div class="user-ava">{app.githubUser?.[0]?.toUpperCase() ?? 'U'}</div>
    <div class="user-info">
      <div class="user-name">{app.githubUser ?? 'Local user'}</div>
      <div class="user-sub">{connLabel()}</div>
    </div>
    <!-- Theme toggle (sun / moon) -->
    <button
      class="gear-btn"
      aria-label="Toggle theme"
      title={app.theme === 'dark' ? 'Light mode' : 'Dark mode'}
      onclick={() => app.theme = app.theme === 'dark' ? 'light' : 'dark'}
    >
      {#if app.theme === 'dark'}
        <svg viewBox="0 0 16 16" fill="currentColor">
          <path d="M8 11a3 3 0 1 1 0-6 3 3 0 0 1 0 6m0 1a4 4 0 1 0 0-8 4 4 0 0 0 0 8M8 0a.5.5 0 0 1 .5.5v2a.5.5 0 0 1-1 0v-2A.5.5 0 0 1 8 0m0 13a.5.5 0 0 1 .5.5v2a.5.5 0 0 1-1 0v-2A.5.5 0 0 1 8 13m8-5a.5.5 0 0 1-.5.5h-2a.5.5 0 0 1 0-1h2a.5.5 0 0 1 .5.5M3 8a.5.5 0 0 1-.5.5h-2a.5.5 0 0 1 0-1h2A.5.5 0 0 1 3 8m10.657-5.657a.5.5 0 0 1 0 .707l-1.414 1.415a.5.5 0 1 1-.707-.708l1.414-1.414a.5.5 0 0 1 .707 0m-9.193 9.193a.5.5 0 0 1 0 .707L3.05 13.657a.5.5 0 0 1-.707-.707l1.414-1.414a.5.5 0 0 1 .707 0m9.193 2.121a.5.5 0 0 1-.707 0l-1.414-1.414a.5.5 0 0 1 .707-.707l1.414 1.414a.5.5 0 0 1 0 .707M4.464 4.465a.5.5 0 0 1-.707 0L2.343 3.05a.5.5 0 1 1 .707-.707l1.414 1.414a.5.5 0 0 1 0 .708"/>
        </svg>
      {:else}
        <svg viewBox="0 0 16 16" fill="currentColor">
          <path d="M6 .278a.77.77 0 0 1 .08.858 7.2 7.2 0 0 0-.878 3.46c0 4.021 3.278 7.277 7.318 7.277q.792-.001 1.533-.16a.79.79 0 0 1 .81.316.73.73 0 0 1-.031.893A8.35 8.35 0 0 1 8.344 16C3.734 16 0 12.286 0 7.71 0 4.266 2.114 1.312 5.124.06A.75.75 0 0 1 6 .278"/>
        </svg>
      {/if}
    </button>
    <button
      class="gear-btn"
      class:active={app.mode === 'settings'}
      aria-label="Settings"
      onclick={openSettings}
    >
      <svg viewBox="0 0 16 16" fill="currentColor">
        <path d="M9.405 1.05c-.413-1.4-2.397-1.4-2.81 0l-.1.34a1.464 1.464 0 0 1-2.105.872l-.31-.17c-1.283-.698-2.686.705-1.987 1.987l.169.311c.446.82.023 1.841-.872 2.105l-.34.1c-1.4.413-1.4 2.397 0 2.81l.34.1a1.464 1.464 0 0 1 .872 2.105l-.17.31c-.698 1.283.705 2.686 1.987 1.987l.311-.169a1.464 1.464 0 0 1 2.105.872l.1.34c.413 1.4 2.397 1.4 2.81 0l.1-.34a1.464 1.464 0 0 1 2.105-.872l.31.17c1.283.698 2.686-.705 1.987-1.987l-.169-.311a1.464 1.464 0 0 1 .872-2.105l.34-.1c1.4-.413 1.4-2.397 0-2.81l-.34-.1a1.464 1.464 0 0 1-.872-2.105l.17-.31c.698-1.283-.705-2.686-1.987-1.987l-.311.169a1.464 1.464 0 0 1-2.105-.872l-.1-.34zM8 10.93a2.929 2.929 0 1 1 0-5.858 2.929 2.929 0 0 1 0 5.858z"/>
      </svg>
    </button>
  </div>
</aside>

<style>
.sidebar {
  width: var(--sidebar-w);
  min-width: var(--sidebar-w);
  background: var(--surface);
  border-right: 1px solid var(--border);
  display: flex;
  flex-direction: column;
  overflow: hidden;
}

/* Brand */
.sidebar-top { padding: 13px 12px 10px; flex-shrink: 0; }
.brand { display: flex; align-items: center; gap: 8px; margin-bottom: 11px; padding: 0 2px; }
.brand-icon {
  width: 25px; height: 25px;
  background: linear-gradient(135deg, var(--accent), #c4b5fd);
  border-radius: 6px;
  display: flex; align-items: center; justify-content: center;
  font-size: 12px; font-weight: 800; color: #fff;
  box-shadow: 0 2px 10px rgba(124,106,247,0.4);
}
.brand-name { font-size: 13.5px; font-weight: 700; letter-spacing: -0.01em; }
.brand-name em { color: var(--accent); font-style: normal; }

/* Mode tabs */
.mode-tabs {
  display: flex;
  background: var(--bg);
  border: 1px solid var(--border);
  border-radius: var(--r-sm);
  padding: 3px; gap: 2px;
}
.mode-tab {
  flex: 1; padding: 5px 8px;
  background: transparent; border: none;
  color: var(--text-3); border-radius: 5px;
  cursor: pointer; font-size: 12px; font-weight: 500;
  display: flex; align-items: center; justify-content: center; gap: 4px;
  transition: all 0.15s; font-family: inherit;
}
.mode-tab svg { width: 11px; height: 11px; }
.mode-tab:hover { color: var(--text-2); background: var(--surface); }
.mode-tab.active {
  background: var(--surface-2);
  color: var(--text);
  box-shadow: 0 1px 4px rgba(0,0,0,0.3);
}
.mode-tab.active svg { color: var(--accent); }

/* Panel */
.sessions-panel {
  flex: 1; display: flex; flex-direction: column; overflow: hidden; padding: 0 6px;
}
.panel-actions { padding: 0 6px 6px; }

/* Search */
.search-bar {
  display: flex; align-items: center; gap: 7px;
  background: var(--bg); border: 1px solid var(--border);
  border-radius: var(--r-sm); padding: 7px 10px; margin-bottom: 6px;
  transition: border-color 0.15s;
}
.search-bar:focus-within { border-color: rgba(124,106,247,0.4); }
.search-bar svg { width: 12px; height: 12px; color: var(--text-3); flex-shrink: 0; }
.search-bar input {
  background: transparent; border: none; outline: none;
  color: var(--text); font-size: 12.5px; width: 100%; font-family: inherit;
}
.search-bar input::placeholder { color: var(--text-3); }

/* New button */
.new-btn {
  width: 100%; padding: 7px 11px;
  background: var(--accent-soft);
  border: 1px solid rgba(124,106,247,0.22);
  color: var(--accent); border-radius: var(--r-sm);
  cursor: pointer; font-size: 12.5px; font-weight: 500;
  display: flex; align-items: center; gap: 6px;
  transition: all 0.15s; font-family: inherit;
}
.new-btn:hover { background: rgba(124,106,247,0.2); border-color: rgba(124,106,247,0.4); }
.new-btn svg { width: 12px; height: 12px; }

/* Sessions list */
.sessions-list { flex: 1; overflow-y: auto; padding: 0 0 8px; }
.list-label {
  font-size: 10.5px; font-weight: 600; letter-spacing: 0.06em;
  color: var(--text-3); text-transform: uppercase;
  padding: 4px 8px 5px;
}

/* Chat session item */
.sess-item {
  display: flex; align-items: center; gap: 7px;
  padding: 6px 8px; border-radius: var(--r-sm);
  cursor: pointer; transition: background 0.1s;
  width: 100%; background: transparent; border: none; text-align: left;
}
.sess-item:hover { background: var(--surface-2); }
.sess-item.active { background: var(--surface-2); }
.sess-dot {
  width: 5px; height: 5px; border-radius: 50%; flex-shrink: 0;
}
.dot-dim    { background: var(--text-3); }
.dot-accent { background: var(--accent); box-shadow: 0 0 5px rgba(124,106,247,0.5); animation: pulse 1.8s infinite; }
.dot-green  { background: var(--green); }
.dot-red    { background: var(--red); }
.sess-title { font-size: 12.5px; flex: 1; overflow: hidden; white-space: nowrap; text-overflow: ellipsis; color: var(--text-2); }
.sess-item.active .sess-title { color: var(--text); }
.sess-time { font-size: 10.5px; color: var(--text-3); flex-shrink: 0; }

/* Coder job item */
.coder-job {
  display: flex; flex-direction: column; gap: 2px;
  padding: 7px 9px; border-radius: var(--r-sm);
  cursor: pointer; border: 1px solid transparent;
  transition: all 0.1s; margin-bottom: 1px;
  width: 100%; background: transparent; text-align: left;
}
.coder-job:hover { background: var(--surface-2); border-color: var(--border); }
.coder-job.active { background: var(--surface-2); border-color: var(--border); }
.cj-top { display: flex; align-items: center; gap: 6px; }
.cj-status { width: 6px; height: 6px; border-radius: 50%; flex-shrink: 0; }
.cj-repo { font-size: 12px; font-weight: 500; color: var(--text); flex: 1; overflow: hidden; white-space: nowrap; text-overflow: ellipsis; }
.cj-time { font-size: 10.5px; color: var(--text-3); }
.cj-task { font-size: 11.5px; color: var(--text-3); overflow: hidden; white-space: nowrap; text-overflow: ellipsis; padding-left: 12px; }
.cj-branch { font-size: 10.5px; font-family: var(--font-mono); color: var(--accent); padding-left: 12px; }

/* Footer */
.sidebar-footer {
  padding: 10px 12px;
  border-top: 1px solid var(--border);
  display: flex; align-items: center; gap: 8px; flex-shrink: 0;
}
.user-ava {
  width: 25px; height: 25px; border-radius: 50%;
  background: var(--accent-soft);
  border: 1px solid rgba(124,106,247,0.3);
  display: flex; align-items: center; justify-content: center;
  font-size: 11px; font-weight: 700; color: var(--accent); flex-shrink: 0;
}
.user-info { flex: 1; min-width: 0; }
.user-name { font-size: 12.5px; font-weight: 500; overflow: hidden; white-space: nowrap; text-overflow: ellipsis; }
.user-sub  { font-size: 11px; color: var(--text-3); }
.gear-btn {
  background: transparent; border: none; color: var(--text-3);
  cursor: pointer; padding: 4px; border-radius: 5px;
  display: flex; transition: all 0.1s;
}
.gear-btn:hover { color: var(--text-2); }
.gear-btn.active { color: var(--accent); }
.gear-btn svg { width: 13px; height: 13px; }

/* Disabled coder tab */
.mode-tab.disabled { opacity: .38; cursor: not-allowed; }
.lock-icon { width: 9px; height: 9px; opacity: .7; }

@keyframes pulse { 0%,100%{opacity:1} 50%{opacity:.4} }

/* Empty states */
.empty-state {
  display: flex; flex-direction: column; align-items: center; gap: 8px;
  padding: 28px 12px; color: var(--text-3); font-size: 12px; text-align: center;
}
.empty-icon {
  width: 32px; height: 32px;
  background: var(--surface-2); border: 1px solid var(--border);
  border-radius: 8px; display: flex; align-items: center; justify-content: center;
}
.empty-icon svg { width: 14px; height: 14px; opacity: .4; }
</style>
