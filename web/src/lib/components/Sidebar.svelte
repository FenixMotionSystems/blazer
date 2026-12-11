<script lang="ts">
  import { copyFor } from '$lib/i18n';
  import { APP_HOST } from '$lib/runtime';
  import { tick } from 'svelte';
  import { canRenameSession, cleanSessionTitle, renameSessionOnServer } from '$lib/sessionRename';
  import { recentSessions } from '$lib/sessionTitle';
import { app, startNewChat, setPendingAgentSlug, toggleLocale, cycleTheme, removeChatSession, setChatSessionMetadata, fetchProjects, enterProject, leaveProject, confirmModal, openRemoteSession, openNewCoderJob, openCoderJob, openCoderHome, closeSidebarOnPick }  from '$lib/stores/app.svelte';
import { openConversation, openSettings as showSettings } from '$lib/navigate';
import { remoteList, startRemoteListSync, stopRemoteListSync, setRemoteCopyArchived, confirmDeleteRemoteCopy } from '$lib/stores/remote.svelte';
import { copyActionsFor } from '$lib/remote/copies';
import { remoteStateDotClass, remoteStateLabelKey } from '$lib/remote/sessions';
import { isProjectGenerating } from '$lib/projectGenerating';
import { shouldPromptForAgent } from '$lib/agentPicker';
import { formatModelLabel } from '$lib/modelLabel';
import { conn, isServerMode as isServerConnectionMode, effectiveServerUrl, serverFetch } from '$lib/stores/connection.svelte';
import { requestDeleteSession } from '$lib/stores/ws.svelte';
import { applyAgentModelForNewChat } from '$lib/stores/modelSelection.svelte';
import { shouldFocusSessionSearch } from '$lib/sessionSearchFocus';
import { pushToast } from '$lib/stores/toasts.svelte';
import MarqueeText from './ui/MarqueeText.svelte';

  let searchInput = $state<HTMLInputElement | null>(null);

  function jobStatusDotClass(status: import('$lib/types').CoderJobStatus): string {
    if (status === 'cloning' || status === 'running') return 'dot-accent';
    if (typeof status === 'object' && status.type === 'done') return 'dot-green';
    if (typeof status === 'object' && status.type === 'error') return 'dot-red';
    return 'dot-dim';
  }

  async function deleteCoderJob(id: string) {
    try {
      const baseUrl = effectiveServerUrl();
      const res = await serverFetch(`${baseUrl}/api/coder/jobs/${id}`, { method: 'DELETE' });
      if (res.ok) {
        app.coderJobs = app.coderJobs.filter(j => j.id !== id);
        // Deleting the job you are looking at leaves the form, not the next
        // job in the list: nothing opens itself.
        if (app.activeJobId === id) openNewCoderJob();
      }
    } catch { /* ignore */ }
  }

  // Coder available unless server explicitly reports it can't (only when connected)
  const copy = $derived(copyFor(app.locale));

  // The theme button shows the theme it is in and names it in the tooltip; the
  // click walks to the next one (dark → light → Fenix → dark).
  const themeLabel = $derived(
    app.theme === 'fenix' ? copy.themeFenix : app.theme === 'light' ? copy.themeLight : copy.themeDark
  );

  const coderAvailable = $derived(
    isServerConnectionMode(conn.config) &&
    (conn.status !== 'connected' || conn.caps.coder)
  );

  // Pantalla estrecha (<=768px): la barra es un cajón que se oculta; en escritorio
  // plegada se queda como columna de iconos (rail).
  let narrow = $state(typeof window !== 'undefined' && window.matchMedia('(max-width: 768px)').matches);
  $effect(() => {
    if (typeof window === 'undefined') return;
    const mq = window.matchMedia('(max-width: 768px)');
    const onChange = () => { narrow = mq.matches; };
    mq.addEventListener('change', onChange);
    return () => mq.removeEventListener('change', onChange);
  });
  const railMode = $derived(!app.sidebarOpen && !narrow);

  function openSettings() {
    showSettings();
  }

  // Connection status label for footer
  const connLabel = $derived(() => {
    if (!isServerConnectionMode(conn.config))  return conn.config.providerKind?.trim() || 'Direct API';
    if (conn.status === 'connected')    return conn.caps.agentModel !== '—' ? formatModelLabel(conn.caps.agentModel) : 'Connected';
    if (conn.status === 'error')        return 'Connection error';
    if (conn.status === 'connecting')   return 'Connecting…';
    return effectiveServerUrl().replace('http://', '').replace('https://', '');
  });

  // Projects view: show projects list or project sessions
  const activeProject = $derived(
    app.activeProjectSlug ? app.projects.find(p => p.slug === app.activeProjectSlug) ?? null : null
  );

  const showProjectsView = $derived(
    app.mode === 'chat' && isServerConnectionMode(conn.config) && conn.status === 'connected'
  );

  // Sessions filtered by project or search
  const filteredChatSessions = $derived.by(() => {
    const query = app.chatSearchQuery.trim();
    let sessions = app.chatSessions;

    // If inside a project, filter to only sessions in that project
    if (activeProject) {
      const projectSessionIds = new Set(activeProject.sessions.map(s => s.id));
      sessions = sessions.filter(s => projectSessionIds.has(s.id) || s.projectSlug === activeProject.slug);
    }

    if (query) {
      const regex = parseSessionRegex(query);
      sessions = sessions.filter((session) => {
        const haystack = `${session.title}\n${session.preview ?? ''}`.toLowerCase();
        return regex ? regex.test(haystack) : haystack.includes(query.toLowerCase());
      });
    }

    // Order by actual last-message time, not by which mutation last touched the
    // underlying array (selecting a session re-sorts its OWN summary to the
    // front on the way out, a server refresh keeps server order, ephemeral
    // sessions get spliced back in at whatever index they last had — none of
    // that tracks real recency). Invalid/missing lastAt sinks to the bottom
    // instead of sorting unpredictably.
    return [...sessions].sort((a, b) => {
      const at = Date.parse(a.lastAt) || 0;
      const bt = Date.parse(b.lastAt) || 0;
      return bt - at;
    });
  });

  // Loose/general sessions = top-level sessions not inside any project.
  // (At the top level there is no active project; `recentSessions` leaves out
  // any session that belongs to a project so it isn't duplicated under
  // "Recientes", and the ones nobody has written in yet — except the chat on
  // screen, which stays while you type.)
  const looseSessions = $derived.by(() => {
    const inProject = new Set(app.projects.flatMap((p) => p.sessions.map((s) => s.id)));
    return recentSessions(filteredChatSessions, {
      activeId: app.activeChatId,
      projectSessionIds: inProject,
    });
  });

  // Sessions running on the person's own computer are listed in the Coder tab,
  // beside the jobs this server runs. They are not server sessions: the pane
  // follows each one over its own socket.
  //
  // A server can lack the coder lane (`caps.coder === false`) and still have
  // these: the tab stays reachable for them, and only the coder part says it is
  // locked.
  const remotesAvailable = $derived(
    isServerConnectionMode(conn.config) && conn.status === 'connected'
  );
  const coderTabEnabled = $derived(coderAvailable || remotesAvailable);

  // The field takes the focus when it appears — the rail's search button, the
  // keyboard shortcut, the panel mounting — but not on a phone: there the
  // drawer opens to show sessions and the keyboard would land on top of them
  // (09-12). Read at the moment of focusing and never tracked, so resizing the
  // window does not move the cursor into a field nobody asked for.
  function searchMayTakeFocus(): boolean {
    if (typeof window === 'undefined' || typeof navigator === 'undefined') return false;
    return shouldFocusSessionSearch({
      narrow: window.matchMedia('(max-width: 768px)').matches,
      matches: (query) => window.matchMedia(query).matches,
      userAgentData: (navigator as Navigator & { userAgentData?: { mobile?: boolean } })
        .userAgentData,
      userAgent: navigator.userAgent,
    });
  }

  $effect(() => {
    void app.chatSearchFocusNonce;
    if (app.mode !== 'chat') return;
    if (!searchMayTakeFocus()) return;
    searchInput?.focus();
    searchInput?.select();
  });

  // Fetch projects on mount when in server mode
  $effect(() => {
    if (showProjectsView && app.projects.length === 0) {
      fetchProjects();
    }
  });

  function parseSessionRegex(query: string): RegExp | null {
    if (!query.startsWith('/')) return null;
    const lastSlash = query.lastIndexOf('/');
    if (lastSlash <= 0) return null;

    try {
      const pattern = query.slice(1, lastSlash);
      const flags = query.slice(lastSlash + 1) || 'i';
      return new RegExp(pattern, flags);
    } catch {
      return null;
    }
  }

  function openSession(id: string) {
    closeSidebarOnPick();
    // Opening a conversation is one thing wherever it comes from: the row here,
    // a notice, a link. The address follows (lote 157).
    openConversation(id);
  }

  /** A session on the person's computer: the pane follows it over its own
   *  socket, so it never goes through `load_session`. */
  function openRemote(id: string) {
    closeSidebarOnPick();
    openRemoteSession(id);
  }

  /** A job of this server: the pane shows it and the drawer gets out of the way. */
  function openJob(id: string) {
    closeSidebarOnPick();
    openCoderJob(id);
    app.coderState = 'running';
  }

  function newJob() {
    closeSidebarOnPick();
    openNewCoderJob();
  }

  // The copies put away are out of the list and folded under it: the count is
  // always there, the rows only once somebody opens the fold.
  let showArchived = $state(false);

  // The remote rows change without telling anybody, so the list is polled while
  // the sidebar is there. Stopped (and restarted) with the connection.
  $effect(() => {
    if (!isServerConnectionMode(conn.config) || conn.status !== 'connected') {
      stopRemoteListSync();
      return;
    }
    startRemoteListSync();
    return () => stopRemoteListSync();
  });

  let showAgentPicker = $state(false);
  let agentPickerOptions = $state<{ slug: string; name: string }[]>([]);

  async function newChat() {
    closeSidebarOnPick();
    if (activeProject && shouldPromptForAgent(activeProject.agentCount)) {
      try {
        const res = await serverFetch(`/api/projects/${activeProject.slug}/agents`);
        agentPickerOptions = res.ok ? await res.json() : [];
      } catch {
        agentPickerOptions = [];
      }
      if (agentPickerOptions.length >= 2) {
        showAgentPicker = true;
        return;
      }
    }
    startNewChat();
    // One agent and no picker: the conversation is with it, so it is recorded
    // as such and its model comes with it (DA3, tasks 2 and 3).
    const onlyAgent =
      activeProject?.agentCount === 1 ? activeProject.agents?.[0]?.slug ?? null : null;
    if (onlyAgent) {
      setPendingAgentSlug(onlyAgent);
      void applyAgentModelForNewChat(onlyAgent);
    }
  }

  function pickAgentAndStartChat(agentSlug: string) {
    showAgentPicker = false;
    startNewChat();
    setPendingAgentSlug(agentSlug);
    // The pill goes to the agent's model; changing it later rules for this
    // conversation (answer 1 of the design's §5).
    void applyAgentModelForNewChat(agentSlug);
  }

  function deleteSession(id: string, e: Event) {
    e.stopPropagation();
    confirmModal(copy.deleteChatForever, () => {
      if (APP_HOST === 'web' && isServerConnectionMode(conn.config)) {
        requestDeleteSession(id);
      }
      removeChatSession(id); // optimistic update
    });
  }

  // Renaming a row in place: the pencil puts the title in a field on the same
  // row, Enter saves it, Esc drops it. The title is what the server keeps in
  // the transcript (locked, so auto-naming does not overwrite it), which is
  // the same thing `/session rename` writes from the TUI.
  let renamingId = $state<string | null>(null);
  let renameText = $state('');
  let renameInput = $state<HTMLInputElement | null>(null);

  async function startRename(id: string, title: string, e: Event) {
    e.stopPropagation();
    renamingId = id;
    renameText = title;
    await tick();
    renameInput?.focus();
    renameInput?.select();
    // A long title would otherwise scroll to its end, hiding the words the
    // person knows the row by.
    if (renameInput) renameInput.scrollLeft = 0;
  }

  function cancelRename() {
    renamingId = null;
    renameText = '';
  }

  async function commitRename(e?: Event) {
    e?.stopPropagation();
    const id = renamingId;
    if (!id) return;
    const typed = renameText;
    cancelRename();
    if (!cleanSessionTitle(typed)) return;
    if (APP_HOST === 'web' && isServerConnectionMode(conn.config)) {
      const outcome = await renameSessionOnServer(
        effectiveServerUrl(),
        id,
        typed,
        serverFetch,
      );
      if (!outcome.ok) {
        // The row already stayed as it was (the title is only written when the
        // server took it). Saying nothing there reads as a save that worked,
        // and the person goes on believing the conversation has a name it does
        // not have.
        if (outcome.reason === 'server') {
          pushToast({
            kind: 'warning',
            title: copy.renameChat,
            body: copy.renameNotSaved,
            sticky: false,
          });
        }
        return;
      }
      setChatSessionMetadata(id, { title: outcome.title });
      return;
    }
    setChatSessionMetadata(id, { title: cleanSessionTitle(typed) });
  }

  function onRenameKey(e: KeyboardEvent) {
    if (e.key === 'Enter') {
      e.preventDefault();
      commitRename(e);
    } else if (e.key === 'Escape') {
      e.preventDefault();
      e.stopPropagation();
      cancelRename();
    }
  }

  function openMoveSessionPicker(id: string, e: Event) {
    e.stopPropagation();
    if (app.projects.length === 0) fetchProjects();
    app.modal = { type: 'moveSessionToProject', sessionId: id };
  }

  function openProject(slug: string) {
    enterProject(slug);
  }

  function goBackToProjects() {
    leaveProject();
  }

  let isResizing = $state(false);
  let startX = $state(0);
  let startW = $state(0);

  function onMouseDown(e: MouseEvent) {
    isResizing = true;
    startX = e.clientX;
    startW = app.sidebarWidth;
    window.addEventListener('mousemove', onMouseMove);
    window.addEventListener('mouseup', onMouseUp);
    document.body.style.userSelect = 'none';
  }

  function onMouseMove(e: MouseEvent) {
    if (!isResizing) return;
    const diff = e.clientX - startX;
    app.sidebarWidth = Math.max(160, Math.min(600, startW + diff));
  }

  function onMouseUp() {
    isResizing = false;
    window.removeEventListener('mousemove', onMouseMove);
    window.removeEventListener('mouseup', onMouseUp);
    document.body.style.userSelect = '';
  }
</script>

{#if app.sidebarOpen}
<!-- svelte-ignore a11y_click_events_have_key_events -->
<!-- svelte-ignore a11y_no_static_element_interactions -->
<div class="sidebar-overlay" onclick={() => app.sidebarOpen = false}></div>
{/if}
{#if app.sidebarOpen || !narrow}
<aside class="sidebar" class:rail={railMode} style="--sidebar-w: {app.sidebarWidth}px">
  <!-- Rail (plegada en escritorio): solo iconos de acción -->
  <div class="sidebar-rail" aria-hidden={!railMode}>
    <button class="rail-btn" aria-label={copy.toggleSidebar} title={copy.toggleSidebar} onclick={() => app.sidebarOpen = true}>
      <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"><rect x="2" y="3" width="12" height="10" rx="2"/><path d="M6 3v10"/></svg>
    </button>
    <button class="rail-btn" aria-label={copy.newChat} title={copy.newChat} onclick={newChat}>
      <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"><path d="M8 3v10M3 8h10"/></svg>
    </button>
    <button class="rail-btn" aria-label={copy.searchChats} title={copy.searchChats} onclick={() => { app.sidebarOpen = true; app.chatSearchFocusNonce += 1; }}>
      <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"><circle cx="7" cy="7" r="4.5"/><path d="M10.5 10.5 14 14"/></svg>
    </button>
    <button class="rail-btn" aria-label={copy.projects} title={copy.projects} onclick={() => { goBackToProjects(); app.sidebarOpen = true; }}>
      <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linejoin="round"><path d="M2 4.5a1 1 0 0 1 1-1h3l1.5 1.5H13a1 1 0 0 1 1 1V12a1 1 0 0 1-1 1H3a1 1 0 0 1-1-1z"/></svg>
    </button>
    {#if coderTabEnabled}
      <button class="rail-btn" class:active={app.mode === 'coder'} aria-label={copy.coder} title={copy.coder} onclick={() => { app.mode = 'coder'; app.sidebarOpen = true; }}>
        <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M5.5 4 2 8l3.5 4M10.5 4 14 8l-3.5 4"/></svg>
      </button>
    {/if}
  </div>

  <!-- Brand -->
  <div class="sidebar-top">
    <div class="brand">
      <div class="brand-icon"><img src="/favicon.png" alt="B" style="width:100%;height:100%;object-fit:contain;" /></div>
      <div class="brand-name">Blazer<em>{app.mode === 'coder' ? ' Coder' : ''}</em></div>
      <button class="gear-btn sidebar-close" aria-label={copy.closeSidebar} title={copy.closeSidebar} onclick={() => app.sidebarOpen = false}>
        <svg viewBox="0 0 16 16" fill="currentColor">
          <path fill-rule="evenodd" d="M2 3.5a.5.5 0 0 1 .5-.5h11a.5.5 0 0 1 0 1h-11a.5.5 0 0 1-.5-.5zm0 4a.5.5 0 0 1 .5-.5h11a.5.5 0 0 1 0 1h-11a.5.5 0 0 1-.5-.5zm0 4a.5.5 0 0 1 .5-.5h11a.5.5 0 0 1 0 1h-11a.5.5 0 0 1-.5-.5z"/>
        </svg>
      </button>
    </div>

    <!-- Mode switcher -->
    <div class="mode-tabs">
      <button
        class="mode-tab"
        class:active={app.mode === 'chat'}
        onclick={() => { app.mode = 'chat'; closeSidebarOnPick(); }}
      >
        <svg viewBox="0 0 16 16" fill="currentColor">
          <path d="M2.678 11.894a1 1 0 0 1 .287.801 10.97 10.97 0 0 1-.398 2c1.395-.323 2.247-.697 2.634-.893a1 1 0 0 1 .71-.074A8.06 8.06 0 0 0 8 14c3.996 0 7-2.807 7-6 0-3.192-3.004-6-7-6S1 4.808 1 8c0 1.468.617 2.83 1.678 3.894z"/>
        </svg>
        {copy.chat}
      </button>
      <button
        class="mode-tab"
        class:active={app.mode === 'coder'}
        class:disabled={!coderTabEnabled}
        disabled={!coderTabEnabled}
        onclick={() => {
          if (coderTabEnabled) {
            // The tab is the Coder's home: the form, not the job or the
            // session that was open when you left.
            openCoderHome();
            closeSidebarOnPick();
          }
        }}
        title={!coderTabEnabled ? copy.coderUnavailable : (!coderAvailable ? copy.coderLockedTitle : '')}
      >
        <svg viewBox="0 0 16 16" fill="currentColor">
          <path d="M5.854 4.854a.5.5 0 1 0-.708-.708l-3.5 3.5a.5.5 0 0 0 0 .708l3.5 3.5a.5.5 0 0 0 .708-.708L2.707 8l3.147-3.146zm4.292 0a.5.5 0 0 1 .708-.708l3.5 3.5a.5.5 0 0 1 0 .708l-3.5 3.5a.5.5 0 0 1-.708-.708L13.293 8l-3.147-3.146z"/>
        </svg>
        {copy.coder}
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
          <!-- Project back button when inside a project -->
          {#if activeProject}
            <button class="back-btn" onclick={goBackToProjects}>
              <svg viewBox="0 0 16 16" fill="currentColor">
                <path fill-rule="evenodd" d="M11.354 1.646a.5.5 0 0 1 0 .708L5.707 8l5.647 5.646a.5.5 0 0 1-.708.708l-6-6a.5.5 0 0 1 0-.708l6-6a.5.5 0 0 1 .708 0z"/>
              </svg>
              {copy.projects ?? 'Proyectos'}
            </button>
            <div class="project-title">{activeProject.name}</div>
          {/if}

          {#if !activeProject}
          <div class="search-bar">
            <svg viewBox="0 0 16 16" fill="currentColor">
              <path d="M11.742 10.344a6.5 6.5 0 1 0-1.397 1.398h-.001q.044.06.098.115l3.85 3.85a1 1 0 0 0 1.415-1.414l-3.85-3.85a1 1 0 0 0-.115-.099zM12 6.5a5.5 5.5 0 1 1-11 0 5.5 5.5 0 0 1 11 0"/>
            </svg>
          <input
            bind:this={searchInput}
            bind:value={app.chatSearchQuery}
            type="text"
            placeholder={copy.searchChats}
            title={copy.sessionSearchHint}
          />
          </div>
          {/if}
        <button class="new-btn" onclick={newChat}>
          <svg viewBox="0 0 16 16" fill="currentColor">
            <path d="M8 4a.5.5 0 0 1 .5.5v3h3a.5.5 0 0 1 0 1h-3v3a.5.5 0 0 1-1 0v-3h-3a.5.5 0 0 1 0-1h3v-3A.5.5 0 0 1 8 4z"/>
          </svg>
          {copy.newChat}
        </button>
        {#if showProjectsView && !activeProject}
          <div class="creation-actions">
            <button class="secondary-btn" onclick={() => app.modal = { type: 'newProject' }}>
              <svg viewBox="0 0 16 16" fill="currentColor">
                <path d="M2 2a2 2 0 0 0-2 2v8a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V6a2 2 0 0 0-2-2h-5.5L6.5 2z"/>
                <path d="M8 7.5a.5.5 0 0 1 .5.5v1.5H10a.5.5 0 0 1 0 1H8.5V12a.5.5 0 0 1-1 0v-1.5H6a.5.5 0 0 1 0-1h1.5V8a.5.5 0 0 1 .5-.5z"/>
              </svg>
              {copy.newProject}
            </button>
            <button class="secondary-btn" onclick={() => app.modal = { type: 'newAgentUnbound' }}>
              <svg viewBox="0 0 16 16" fill="currentColor">
                <path d="M6 8a3 3 0 1 0 0-6 3 3 0 0 0 0 6Zm2-5a2 2 0 1 1-4 0 2 2 0 0 1 4 0Zm4 8c0 1-1 1-1 1H1s-1 0-1-1 1-4 6-4 6 3 6 4Zm-3-6a.5.5 0 0 1 .5-.5H12V5.5a.5.5 0 0 1 1 0V7h1.5a.5.5 0 0 1 0 1H13v1.5a.5.5 0 0 1-1 0V8h-1.5a.5.5 0 0 1-.5-.5Z"/>
              </svg>
              {copy.newAgent}
            </button>

          </div>
        {/if}
      </div>

      <div class="sessions-list">
        {#snippet sessionRow(sess: import('$lib/types').ChatSession)}
          <!-- svelte-ignore a11y_click_events_have_key_events -->
          <!-- svelte-ignore a11y_no_static_element_interactions -->
          <div
            class="sess-item marquee-host"
            class:active={app.activeChatId === sess.id}
            onclick={() => openSession(sess.id)}
          >
            <span class="sess-dot dot-dim"></span>
            {#if renamingId === sess.id}
              <input
                class="sess-rename"
                bind:value={renameText}
                bind:this={renameInput}
                onkeydown={onRenameKey}
                onblur={() => commitRename()}
                onclick={(e) => e.stopPropagation()}
                aria-label={copy.renameChat}
              />
            {:else}
              <span class="sess-title"><MarqueeText text={sess.title} typewriter /></span>
            {/if}
            {#if app.generatingSessions.has(sess.id)}
              <span class="generating-dot" title={copy.generating}>●</span>
            {/if}
            <span class="sess-time" title={sess.lastAt}>
              {(() => {
                if (!sess.lastAt) return '';
                const d = new Date(sess.lastAt);
                if (isNaN(d.getTime())) return '';
                const now = new Date();
                const todayStr = now.toDateString();
                const yesterday = new Date(now);
                yesterday.setDate(now.getDate() - 1);
                const dStr = d.toDateString();
                const locale = app.locale === 'en' ? 'en-US' : 'es-ES';
                const timePart = d.toLocaleTimeString(locale, { hour: '2-digit', minute: '2-digit' });
                if (dStr === todayStr) {
                  return timePart;
                } else if (dStr === yesterday.toDateString()) {
                  return copy.yesterday;
                } else {
                  const day = String(d.getDate()).padStart(2, '0');
                  const month = String(d.getMonth() + 1).padStart(2, '0');
                  return `${day}/${month} ${timePart}`;
                }
              })()}
            </span>
            {#if sess.preview}
              <span class="sess-preview">{sess.preview}</span>
            {/if}
            <button class="sess-move" onclick={(e) => openMoveSessionPicker(sess.id, e)} title={copy.moveToProject}>
              <svg viewBox="0 0 16 16" fill="currentColor">
                <path d="M1 3.5A1.5 1.5 0 0 1 2.5 2h2.764a1.5 1.5 0 0 1 1.342.83l.415.83A1.5 1.5 0 0 0 8.36 4.5H13.5A1.5 1.5 0 0 1 15 6v6a1.5 1.5 0 0 1-1.5 1.5h-11A1.5 1.5 0 0 1 1 12V3.5z"/>
              </svg>
            </button>
            {#if canRenameSession(sess)}
              <button class="sess-edit" onclick={(e) => startRename(sess.id, sess.title, e)} title={copy.renameChat} aria-label={copy.renameChat}>
                <svg viewBox="0 0 16 16" fill="currentColor">
                  <path d="M11.013 1.427a1.75 1.75 0 0 1 2.474 0l1.086 1.086a1.75 1.75 0 0 1 0 2.474l-8.61 8.61c-.21.21-.47.364-.756.445l-3.251.93a.75.75 0 0 1-.928-.928l.929-3.25c.081-.286.235-.547.445-.756l8.611-8.611zm1.414.884a.25.25 0 0 0-.354 0l-.47.47 1.086 1.086.47-.47a.25.25 0 0 0 0-.354l-1.086-1.086zM11.83 4.94 3.75 13.02l-.47 1.646 1.646-.47 8.08-8.08-1.086-1.086z"/>
                </svg>
              </button>
            {/if}
            <button class="sess-del" onclick={(e) => deleteSession(sess.id, e)} title={copy.deleteChat}>
              <svg viewBox="0 0 16 16" fill="currentColor">
                <path d="M5.5 5.5A.5.5 0 0 1 6 6v6a.5.5 0 0 1-1 0V6a.5.5 0 0 1 .5-.5zm2.5 0a.5.5 0 0 1 .5.5v6a.5.5 0 0 1-1 0V6a.5.5 0 0 1 .5-.5zm3 .5a.5.5 0 0 0-1 0v6a.5.5 0 0 0 1 0V6z"/>
                <path fill-rule="evenodd" d="M14.5 3a1 1 0 0 1-1 1H13v9a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V4h-.5a1 1 0 0 1-1-1V2a1 1 0 0 1 1-1H6a1 1 0 0 1 1-1h2a1 1 0 0 1 1 1h3.5a1 1 0 0 1 1 1v1zM4.118 4 4 4.059V13a1 1 0 0 0 1 1h6a1 1 0 0 0 1-1V4.059L11.882 4H4.118zM2.5 3V2h11v1h-11z"/>
              </svg>
            </button>
          </div>
        {/snippet}

        <!-- «Buscar a fondo»: the list filters by title and preview, and when
             that finds nothing the person can ask for the same words inside the
             conversations. Styled as one more session row, because that is the
             shape the list already teaches (09-12). -->
        {#snippet deepSearchCard()}
          {#if app.chatSearchQuery.trim()}
            <button
              class="sess-item deep-search-card"
              onclick={() => {
                app.modal = { type: 'deepSearch', query: app.chatSearchQuery.trim() };
                closeSidebarOnPick();
              }}
              title={copy.deepSearchHint}
            >
              <span class="sess-dot dot-accent"></span>
              <span class="sess-title">{copy.deepSearch}</span>
              <span class="sess-time">«{app.chatSearchQuery.trim()}»</span>
            </button>
          {/if}
        {/snippet}

        {#if activeProject}
          {#if showAgentPicker}
            <div class="agent-picker">
              <div class="agent-picker-title">{copy.agentPickerTitle}</div>
              {#each agentPickerOptions as agent}
                <button class="agent-picker-option" onclick={() => pickAgentAndStartChat(agent.slug)}>
                  {agent.name}
                </button>
              {/each}
              <button class="agent-picker-cancel" onclick={() => showAgentPicker = false}>{copy.cancel}</button>
            </div>
          {/if}
          <!-- Inside a project: show its sessions -->
          {#if filteredChatSessions.length > 0}
            <div class="list-label">{copy.recent}</div>
            {#each filteredChatSessions as sess (sess.id)}
              <!-- svelte-ignore a11y_click_events_have_key_events -->
              <!-- svelte-ignore a11y_no_static_element_interactions -->
              <div
                class="sess-item marquee-host"
                class:active={app.activeChatId === sess.id}
                onclick={() => openSession(sess.id)}
              >
                <span class="sess-dot dot-dim"></span>
                {#if renamingId === sess.id}
                  <input
                    class="sess-rename"
                    bind:value={renameText}
                    bind:this={renameInput}
                    onkeydown={onRenameKey}
                    onblur={() => commitRename()}
                    onclick={(e) => e.stopPropagation()}
                    aria-label={copy.renameChat}
                  />
                {:else}
                  <span class="sess-title"><MarqueeText text={sess.title} typewriter /></span>
                {/if}
                {#if app.generatingSessions.has(sess.id)}
                  <span class="generating-dot" title={copy.generating}>●</span>
                {/if}
                <span class="sess-time" title={sess.lastAt}>
                  {(() => {
                    if (!sess.lastAt) return '';
                    const d = new Date(sess.lastAt);
                    if (isNaN(d.getTime())) return '';
                    const now = new Date();
                    const todayStr = now.toDateString();
                    const yesterday = new Date(now);
                    yesterday.setDate(now.getDate() - 1);
                    const dStr = d.toDateString();
                    const locale = app.locale === 'en' ? 'en-US' : 'es-ES';
                    const timePart = d.toLocaleTimeString(locale, { hour: '2-digit', minute: '2-digit' });
                    if (dStr === todayStr) {
                      return timePart;
                    } else if (dStr === yesterday.toDateString()) {
                      return copy.yesterday;
                    } else {
                      const day = String(d.getDate()).padStart(2, '0');
                      const month = String(d.getMonth() + 1).padStart(2, '0');
                      return `${day}/${month} ${timePart}`;
                    }
                  })()}
                </span>
                {#if sess.preview}
                  <span class="sess-preview">{sess.preview}</span>
                {/if}
                <button class="sess-move" onclick={(e) => openMoveSessionPicker(sess.id, e)} title={copy.moveToProject}>
                  <svg viewBox="0 0 16 16" fill="currentColor">
                    <path d="M1 3.5A1.5 1.5 0 0 1 2.5 2h2.764a1.5 1.5 0 0 1 1.342.83l.415.83A1.5 1.5 0 0 0 8.36 4.5H13.5A1.5 1.5 0 0 1 15 6v6a1.5 1.5 0 0 1-1.5 1.5h-11A1.5 1.5 0 0 1 1 12V3.5z"/>
                  </svg>
                </button>
                {#if canRenameSession(sess)}
                  <button class="sess-edit" onclick={(e) => startRename(sess.id, sess.title, e)} title={copy.renameChat} aria-label={copy.renameChat}>
                    <svg viewBox="0 0 16 16" fill="currentColor">
                      <path d="M11.013 1.427a1.75 1.75 0 0 1 2.474 0l1.086 1.086a1.75 1.75 0 0 1 0 2.474l-8.61 8.61c-.21.21-.47.364-.756.445l-3.251.93a.75.75 0 0 1-.928-.928l.929-3.25c.081-.286.235-.547.445-.756l8.611-8.611zm1.414.884a.25.25 0 0 0-.354 0l-.47.47 1.086 1.086.47-.47a.25.25 0 0 0 0-.354l-1.086-1.086zM11.83 4.94 3.75 13.02l-.47 1.646 1.646-.47 8.08-8.08-1.086-1.086z"/>
                    </svg>
                  </button>
                {/if}
                <button class="sess-del" onclick={(e) => deleteSession(sess.id, e)} title={copy.deleteChat}>
                  <svg viewBox="0 0 16 16" fill="currentColor">
                    <path d="M5.5 5.5A.5.5 0 0 1 6 6v6a.5.5 0 0 1-1 0V6a.5.5 0 0 1 .5-.5zm2.5 0a.5.5 0 0 1 .5.5v6a.5.5 0 0 1-1 0V6a.5.5 0 0 1 .5-.5zm3 .5a.5.5 0 0 0-1 0v6a.5.5 0 0 0 1 0V6z"/>
                    <path fill-rule="evenodd" d="M14.5 3a1 1 0 0 1-1 1H13v9a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V4h-.5a1 1 0 0 1-1-1V2a1 1 0 0 1 1-1H6a1 1 0 0 1 1-1h2a1 1 0 0 1 1 1h3.5a1 1 0 0 1 1 1v1zM4.118 4 4 4.059V13a1 1 0 0 0 1 1h6a1 1 0 0 0 1-1V4.059L11.882 4H4.118zM2.5 3V2h11v1h-11z"/>
                  </svg>
                </button>
              </div>
            {/each}
          {:else}
            {@render deepSearchCard()}
            <div class="empty-state">
              <div class="empty-icon">
                <svg viewBox="0 0 16 16" fill="currentColor">
                  <path d="M2.678 11.894a1 1 0 0 1 .287.801 10.97 10.97 0 0 1-.398 2c1.395-.323 2.247-.697 2.634-.893a1 1 0 0 1 .71-.074A8.06 8.06 0 0 0 8 14c3.996 0 7-2.807 7-6 0-3.192-3.004-6-7-6S1 4.808 1 8c0 1.468.617 2.83 1.678 3.894z"/>
                </svg>
              </div>
              <span>{app.chatSearchQuery.trim() ? copy.noSearchMatches : (copy.noConversations ?? 'Sin conversaciones')}</span>
            </div>
          {/if}
        {:else}
          <!-- Projects list -->
          {#if showProjectsView && app.projects.length > 0}
            <div class="list-label">{copy.projects ?? 'Proyectos'}</div>
            {#each app.projects as project (project.slug)}
              <!-- svelte-ignore a11y_click_events_have_key_events -->
              <!-- svelte-ignore a11y_no_static_element_interactions -->
              <div
                class="sess-item project-item marquee-host"
                onclick={() => openProject(project.slug)}
              >
                <span class="sess-dot" class:dot-accent={isProjectGenerating(project, app.generatingSessions)} class:dot-dim={!isProjectGenerating(project, app.generatingSessions)}></span>
                <span class="sess-title"><MarqueeText text={project.name} /></span>
                <!-- No agent badge here: a lone `●` that only said "this
                     project has an agent" had no cell in the grid, so it fell
                     into an implicit row under the name, misaligned, and its
                     purple was read as the "generating" dot. The agent is one
                     click away inside the project. -->
                <span class="sess-time">{project.sessions.length}</span>
              </div>
            {/each}
          {/if}
          {#if looseSessions.length > 0}
            <div class="list-label">{copy.recent}</div>
            {#each looseSessions as sess (sess.id)}
              {@render sessionRow(sess)}
            {/each}
          {/if}
          {#if (!showProjectsView || app.projects.length === 0) && looseSessions.length === 0}
            {@render deepSearchCard()}
            <div class="empty-state">
              <div class="empty-icon">
                <svg viewBox="0 0 16 16" fill="currentColor">
                  <path d="M2.678 11.894a1 1 0 0 1 .287.801 10.97 10.97 0 0 1-.398 2c1.395-.323 2.247-.697 2.634-.893a1 1 0 0 1 .71-.074A8.06 8.06 0 0 0 8 14c3.996 0 7-2.807 7-6 0-3.192-3.004-6-7-6S1 4.808 1 8c0 1.468.617 2.83 1.678 3.894z"/>
                </svg>
              </div>
              <span>{app.chatSearchQuery.trim() ? copy.noSearchMatches : copy.noConversations}</span>
            </div>
          {/if}
        {/if}
      </div>
    </div>

  <!-- Coder: the jobs this server runs, and the sessions on the person's computer -->
  {:else}
    <div class="sessions-panel">
      {#if coderAvailable}
        <div class="panel-actions">
          <button class="new-btn" onclick={() => newJob()}>
            <svg viewBox="0 0 16 16" fill="currentColor">
              <path d="M8 4a.5.5 0 0 1 .5.5v3h3a.5.5 0 0 1 0 1h-3v3a.5.5 0 0 1-1 0v-3h-3a.5.5 0 0 1 0-1h3v-3A.5.5 0 0 1 8 4z"/>
            </svg>
            {copy.newJob}
          </button>
        </div>
      {/if}

      <div class="sessions-list">
        {#if remoteList.rows.length > 0}
          <div class="list-label">{copy.remoteListLabel}</div>
          {#each remoteList.rows as row (row.id)}
            {@const actions = copyActionsFor(row)}
            <!-- svelte-ignore a11y_click_events_have_key_events -->
            <!-- svelte-ignore a11y_no_static_element_interactions -->
            <div
              class="sess-item remote-item marquee-host"
              class:active={app.activeRemoteId === row.id}
              class:with-actions={actions.archive}
              onclick={() => openRemote(row.id)}
              title={`${row.machine || copy.remoteListLabel} · ${copy[remoteStateLabelKey(row)]}`}
            >
              <span class="sess-computer" aria-hidden="true">
                <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round">
                  <rect x="1.6" y="2.8" width="12.8" height="8.4" rx="1.4"/>
                  <path d="M5.6 13.6h4.8M8 11.2v2.4"/>
                </svg>
              </span>
              <span class="sess-title"><MarqueeText text={row.title} /></span>
              <span class="remote-meta">
                <span class="sess-dot {remoteStateDotClass(row)}"></span>
                <span class="remote-machine">{row.machine || copy.remoteListLabel}</span>
                <span class="remote-state">{copy[remoteStateLabelKey(row)]}</span>
              </span>
              {#if actions.archive}
                <!-- Only for a copy whose computer is not connected: a live
                     session is being worked on, and neither of these may pull
                     the floor from under it. -->
                <button
                  class="remote-action remote-archive"
                  title={copy.remoteArchiveHint}
                  aria-label={copy.remoteArchive}
                  onclick={(e) => { e.stopPropagation(); void setRemoteCopyArchived(row.id, true); }}
                >
                  <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round">
                    <path d="M2.2 5.6h11.6M3.1 3h9.8l1 2.6v7.9a.9.9 0 0 1-.9.9H3a.9.9 0 0 1-.9-.9V5.6z"/>
                    <path d="M6.2 8.2h3.6"/>
                  </svg>
                </button>
                <button
                  class="remote-action remote-del"
                  title={copy.remoteDelete}
                  aria-label={copy.remoteDelete}
                  onclick={(e) => { e.stopPropagation(); confirmDeleteRemoteCopy(row.id); }}
                >
                  <svg viewBox="0 0 16 16" fill="currentColor">
                    <path d="M5.5 5.5A.5.5 0 0 1 6 6v6a.5.5 0 0 1-1 0V6a.5.5 0 0 1 .5-.5zm2.5 0a.5.5 0 0 1 .5.5v6a.5.5 0 0 1-1 0V6a.5.5 0 0 1 .5-.5zm3 .5a.5.5 0 0 0-1 0v6a.5.5 0 0 0 1 0V6z"/>
                    <path fill-rule="evenodd" d="M14.5 3a1 1 0 0 1-1 1H13v9a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V4h-.5a1 1 0 0 1-1-1V2a1 1 0 0 1 1-1H6a1 1 0 0 1 1-1h2a1 1 0 0 1 1 1h3.5a1 1 0 0 1 1 1v1zM4.118 4 4 4.059V13a1 1 0 0 0 1 1h6a1 1 0 0 0 1-1V4.059L11.882 4H4.118zM2.5 3V2h11v1h-11z"/>
                  </svg>
                </button>
              {/if}
            </div>
          {/each}
        {/if}

        {#if remoteList.archived.length > 0}
          <!-- Copies put away on purpose: folded, counted, and one click from
               coming back. Nothing here is read-only by accident: an archived
               copy is out of the list, so it cannot be opened from it. -->
          <button
            class="archived-toggle"
            aria-expanded={showArchived}
            onclick={() => (showArchived = !showArchived)}
          >
            <svg class="archived-chevron" class:open={showArchived} viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round">
              <path d="M6 3.5 10.5 8 6 12.5"/>
            </svg>
            <span>{copy.remoteArchived.replace('{count}', String(remoteList.archived.length))}</span>
          </button>
          {#if showArchived}
            {#each remoteList.archived as row (row.id)}
              <div class="archived-row">
                <div class="archived-main">
                  <span class="sess-title"><MarqueeText text={row.title} /></span>
                  <span class="archived-machine">{row.machine || copy.remoteListLabel}</span>
                </div>
                <button
                  class="archived-recover"
                  title={copy.remoteRecover}
                  onclick={() => void setRemoteCopyArchived(row.id, false)}
                >{copy.remoteRecover}</button>
              </div>
            {/each}
          {/if}
        {/if}

        {#if app.coderJobs.length > 0}
          <div class="list-label">{copy.jobs}</div>
          {#each app.coderJobs as job (job.id)}
            <button
              class="coder-job"
              class:active={app.activeJobId === job.id}
              onclick={() => openJob(job.id)}
            >
              <div class="cj-top">
                <span class="cj-status {jobStatusDotClass(job.status)}"></span>
                <span class="cj-repo">{job.repo.split('/')[1] ?? job.repo}</span>
                <span class="cj-time">{job.created_at ? new Date(job.created_at).toLocaleTimeString(app.locale === 'en' ? 'en-US' : 'es-ES', { hour: '2-digit', minute: '2-digit' }) : ''}</span>
                {#if job.status !== 'running' && job.status !== 'cloning'}
                  <button
                    class="cj-delete"
                    title={copy.deleteJob}
                    aria-label={copy.deleteJob}
                    onclick={(e) => { e.stopPropagation(); deleteCoderJob(job.id); }}
                  >×</button>
                {/if}
              </div>
              <div class="cj-task">{job.task}</div>
              <div class="cj-branch">⎇ {job.agent_branch}</div>
            </button>
          {/each}
        {:else if !coderAvailable}
          <!-- The coder tab can be locked (a server without the runner) while
               the sessions on the person's computer still show and open. -->
          <div class="empty-state">
            <div class="empty-icon">
              <svg viewBox="0 0 16 16" fill="currentColor">
                <path d="M8 1a2 2 0 0 1 2 2v4H6V3a2 2 0 0 1 2-2m3 6V3a3 3 0 0 0-6 0v4a2 2 0 0 0-2 2v5a2 2 0 0 0 2 2h6a2 2 0 0 0 2-2V9a2 2 0 0 0-2-2"/>
              </svg>
            </div>
            <span>{copy.coderLocked}</span>
          </div>
        {:else if remoteList.rows.length === 0 && remoteList.archived.length === 0}
          <div class="empty-state">
            <div class="empty-icon">
              <svg viewBox="0 0 16 16" fill="currentColor">
                <path d="M5.854 4.854a.5.5 0 1 0-.708-.708l-3.5 3.5a.5.5 0 0 0 0 .708l3.5 3.5a.5.5 0 0 0 .708-.708L2.707 8l3.147-3.146zm4.292 0a.5.5 0 0 1 .708-.708l3.5 3.5a.5.5 0 0 1 0 .708l-3.5 3.5a.5.5 0 0 1-.708-.708L13.293 8l-3.147-3.146z"/>
              </svg>
            </div>
            <span>{copy.noAgentJobs}</span>
          </div>
        {/if}
      </div>
    </div>
  {/if}

  <!-- Footer -->
  <div class="sidebar-footer">
    <div class="user-ava">{app.githubAccounts[0]?.login?.[0]?.toUpperCase() ?? 'U'}</div>
    <div class="user-info full-only">
      <div class="user-name">{app.githubAccounts[0]?.login ?? copy.localUser}</div>
      <div class="user-sub">{connLabel()}</div>
    </div>
    <!-- Theme: the icon is the theme in use (moon, sun, phoenix flame) and the
         click walks to the next one. -->
    <button
      class="gear-btn full-only"
      aria-label={copy.toggleTheme}
      title={`${copy.toggleTheme} · ${themeLabel}`}
      onclick={cycleTheme}
    >
      {#if app.theme === 'fenix'}
        <svg viewBox="0 0 16 16" fill="currentColor">
          <path d="M8 16c3.314 0 5.5-2.16 5.5-5.06 0-2.07-1.24-3.83-2.4-5.2a.42.42 0 0 0-.72.19c-.13.77-.44 1.5-.93 1.99-.3-2.4-1.5-4.6-3.32-5.9a.44.44 0 0 0-.68.42c.07 1.53-.4 2.9-1.3 4.16C3.28 7.85 2.5 9.36 2.5 10.94 2.5 13.84 4.686 16 8 16m0-1a2.5 2.5 0 0 1-2.5-2.5c0-.94.4-1.7.94-2.4.34-.45.72-.86 1.08-1.34.32.9.95 1.66 1.5 2.2a2.5 2.5 0 0 1-1.02 4.04"/>
        </svg>
      {:else if app.theme === 'light'}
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
      class="gear-btn locale-btn full-only"
      aria-label={copy.toggleLocale}
      title={copy.toggleLocale}
      onclick={toggleLocale}
    >
      {app.locale.toUpperCase()}
    </button>
    <button
      class="gear-btn"
      class:active={app.mode === 'settings'}
      aria-label={copy.settings}
      onclick={() => { openSettings(); closeSidebarOnPick(); }}
    >
      <svg viewBox="0 0 16 16" fill="currentColor">
        <path d="M9.405 1.05c-.413-1.4-2.397-1.4-2.81 0l-.1.34a1.464 1.464 0 0 1-2.105.872l-.31-.17c-1.283-.698-2.686.705-1.987 1.987l.169.311c.446.82.023 1.841-.872 2.105l-.34.1c-1.4.413-1.4 2.397 0 2.81l.34.1a1.464 1.464 0 0 1 .872 2.105l-.17.31c-.698 1.283.705 2.686 1.987 1.987l.311-.169a1.464 1.464 0 0 1 2.105.872l.1.34c.413 1.4 2.397 1.4 2.81 0l.1-.34a1.464 1.464 0 0 1 2.105-.872l.31.17c1.283.698 2.686-.705 1.987-1.987l-.169-.311a1.464 1.464 0 0 1 .872-2.105l.34-.1c1.4-.413 1.4-2.397 0-2.81l-.34-.1a1.464 1.464 0 0 1-.872-2.105l.17-.31c.698-1.283-.705-2.686-1.987-1.987l-.311.169a1.464 1.464 0 0 1-2.105-.872l-.1-.34zM8 10.93a2.929 2.929 0 1 1 0-5.858 2.929 2.929 0 0 1 0 5.858z"/>
      </svg>
    </button>
  </div>
  
  <div class="resize-handle" onmousedown={onMouseDown} role="separator" aria-orientation="vertical" tabindex="-1"></div>
</aside>
{/if}

<style>
.sidebar {
  width: var(--sidebar-w);
  min-width: var(--sidebar-w);
  background: var(--surface);
  border-right: 1px solid var(--border);
  display: flex;
  flex-direction: column;
  overflow: hidden;
  position: relative;
  transition: width 0.2s ease, min-width 0.2s ease;
}

/* Rail: barra plegada en escritorio, columna estrecha de iconos */
.sidebar.rail {
  width: 56px;
  min-width: 56px;
}
.sidebar-rail {
  display: none;
}
.sidebar.rail .sidebar-rail {
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: 6px;
  padding: 12px 0 8px;
  flex-shrink: 0;
}
.sidebar.rail > .sidebar-top,
.sidebar.rail > .sessions-panel,
.sidebar.rail > .resize-handle,
.sidebar.rail .full-only {
  display: none;
}
.sidebar.rail .sidebar-footer {
  flex-direction: column;
  align-items: center;
  padding: 10px 0;
  margin-top: auto;
}
.rail-btn {
  width: 36px; height: 36px;
  display: flex; align-items: center; justify-content: center;
  background: transparent; border: none; border-radius: var(--r-sm);
  color: var(--text-3); cursor: pointer;
  transition: color 0.15s, background 0.15s;
}
.rail-btn:hover { color: var(--text-2); background: var(--surface-2); }
.rail-btn.active { color: var(--accent); }
.rail-btn svg { width: 18px; height: 18px; }
@media (prefers-reduced-motion: reduce) {
  .sidebar { transition: none; }
  .archived-chevron { transition: none; }
}

.resize-handle {
  position: absolute;
  top: 0; right: 0; bottom: 0;
  width: 5px; cursor: col-resize;
  background: transparent;
  z-index: 10;
  transition: background 0.15s;
}
.resize-handle:hover {
  background: color-mix(in srgb, var(--accent) 20%, transparent);
}

/* Brand */
.sidebar-top { padding: 13px 12px 10px; flex-shrink: 0; }
.brand { display: flex; align-items: center; gap: 8px; margin-bottom: 11px; padding: 0 2px; }
.sidebar-close { margin-left: auto; width: 24px; height: 24px; display: flex; justify-content: center; align-items: center; }
.brand-icon {
  width: 26px; height: 26px;
  border-radius: 7px;
  display: flex; align-items: center; justify-content: center;
  font-size: 12px; font-weight: 800; color: #fff;
  transition: transform 0.2s ease;
}
.brand-icon:hover {
  transform: scale(1.08);
  box-shadow: 0 4px 16px color-mix(in srgb, var(--accent) 50%, transparent);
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
  transition: all 0.18s ease; font-family: inherit;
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
  transition: border-color 0.2s, box-shadow 0.2s;
}
.search-bar:focus-within {
  border-color: color-mix(in srgb, var(--accent) 40%, transparent);
  box-shadow: 0 0 0 2px color-mix(in srgb, var(--accent) 6%, transparent);
}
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
  border: 1px solid color-mix(in srgb, var(--accent) 22%, transparent);
  color: var(--accent); border-radius: var(--r-sm);
  cursor: pointer; font-size: 12.5px; font-weight: 500;
  display: flex; align-items: center; gap: 6px;
  transition: all 0.18s ease; font-family: inherit;
}
.new-btn:hover {
  background: color-mix(in srgb, var(--accent) 20%, transparent);
  border-color: color-mix(in srgb, var(--accent) 40%, transparent);
  transform: translateY(-1px);
}
.new-btn svg { width: 12px; height: 12px; }

.creation-actions {
  display: flex;
  gap: 6px;
  margin-top: 6px;
}
.secondary-btn {
  flex: 1;
  padding: 6px 10px;
  background: var(--surface-2);
  border: 1px solid var(--border);
  color: var(--text-2);
  border-radius: var(--r-sm);
  cursor: pointer;
  font-size: 11.5px;
  font-weight: 500;
  display: flex;
  align-items: center;
  justify-content: center;
  gap: 5px;
  transition: all 0.18s ease;
  font-family: inherit;
}
.secondary-btn:hover {
  background: var(--surface-3);
  border-color: var(--border-2);
  color: var(--text);
  transform: translateY(-1px);
}
.secondary-btn svg {
  width: 12px;
  height: 12px;
}

/* Sessions list */
.sessions-list { flex: 1; overflow-y: auto; padding: 0 0 8px; }
.list-label {
  font-size: 10px; font-weight: 600; letter-spacing: 0.08em;
  color: var(--text-3); text-transform: uppercase;
  padding: 4px 8px 5px;
}

/* Chat session item */
.sess-item {
  position: relative;
  display: grid;
  grid-template-columns: auto minmax(0, 1fr) auto;
  grid-template-areas:
    "dot title time"
    ". preview preview";
  align-items: center; gap: 5px 7px;
  padding: 7px 8px 7px 10px; border-radius: var(--r-sm);
  cursor: pointer; transition: all 0.15s ease;
  width: 100%; background: transparent; text-align: left;
  border-left: 2px solid transparent;
}
.sess-item:hover { background: var(--surface-2); }
.sess-item.active {
  background: var(--surface-2);
  border-left-color: var(--accent);
}

/* Remote session item: a computer, its name and what it is doing. */
.remote-item {
  grid-template-areas:
    "dot title time"
    ". meta meta";
}
.sess-computer {
  grid-area: dot;
  display: flex; align-items: center; justify-content: center;
  width: 13px; height: 13px;
  color: var(--text-3);
}
.remote-item.active .sess-computer { color: var(--accent); }
.sess-computer svg { width: 13px; height: 13px; }
.remote-meta {
  grid-area: meta;
  display: flex; align-items: center; gap: 5px;
  min-width: 0;
  font-size: 10.5px;
  color: var(--text-3);
}
.remote-machine {
  color: var(--text-2);
  overflow: hidden; white-space: nowrap; text-overflow: ellipsis;
}
.remote-state { white-space: nowrap; }

/* A copy left behind by its computer carries its two actions on the meta line,
   in the same place and at the same size as the chat rows' pencil and bin. */
.remote-item.with-actions .remote-meta { padding-right: 46px; }
.remote-action {
  position: absolute; bottom: 6px;
  width: 20px; height: 20px;
  background: transparent; border: none; color: var(--text-3);
  border-radius: 4px; cursor: pointer; opacity: 0;
  display: flex; align-items: center; justify-content: center;
  transition: all 0.18s;
}
.remote-action svg { width: 11px; height: 11px; }
.remote-archive { right: 28px; }
.remote-del { right: 8px; }
.remote-item:hover .remote-action { opacity: 1; }
.remote-archive:hover { background: rgba(99,102,241,0.15); color: var(--accent); }
.remote-del:hover { background: rgba(248,113,113,0.15); color: var(--red); }
/* A touch screen has no hover: on a phone these are the only way to put a copy
   away or throw it out, so they are always visible there — like the pencil and
   the bin of the chat rows (`bde28dd5`, `0abcae8d`). */
@media (hover: none) {
  .remote-item .remote-action { opacity: 1; }
}

/* 「Archivadas (N)」: a label that opens the copies put away, right under the
   list they left. */
.archived-toggle {
  display: flex; align-items: center; gap: 4px;
  width: 100%; padding: 4px 8px 5px;
  background: transparent; border: none;
  font-size: 10px; font-weight: 600; letter-spacing: 0.08em;
  text-transform: uppercase; color: var(--text-3);
  text-align: left; cursor: pointer;
}
.archived-toggle:hover { color: var(--text-2); }
.archived-chevron {
  width: 10px; height: 10px; flex-shrink: 0;
  transition: transform 0.15s ease;
}
.archived-chevron.open { transform: rotate(90deg); }

.archived-row {
  display: flex; align-items: center; gap: 6px;
  padding: 5px 8px 5px 18px;
  border-radius: var(--r-sm);
}
.archived-row:hover { background: var(--surface-2); }
.archived-main {
  display: flex; flex-direction: column; gap: 1px;
  min-width: 0; flex: 1;
}
.archived-main .sess-title { font-size: 12px; color: var(--text-3); }
.archived-machine {
  font-size: 10px; color: var(--text-3);
  overflow: hidden; white-space: nowrap; text-overflow: ellipsis;
}
.archived-recover {
  flex-shrink: 0;
  font: inherit; font-size: 10.5px;
  color: var(--text-2);
  background: var(--surface-2);
  border: 1px solid var(--border);
  border-radius: 4px;
  padding: 2px 7px;
  cursor: pointer;
}
.archived-recover:hover { color: var(--accent); border-color: var(--accent); }

/* Project item */
.project-item {
  grid-template-columns: auto minmax(0, 1fr) auto;
  grid-template-areas: "dot title count";
}
.project-item .sess-time { grid-area: count; font-size: 11px; color: var(--text-3); }

/* Back button */
.back-btn {
  display: flex; align-items: center; gap: 5px;
  background: transparent; border: none;
  color: var(--accent); font-size: 12px; font-weight: 500;
  cursor: pointer; padding: 4px 6px; margin-bottom: 4px;
  border-radius: var(--r-sm); font-family: inherit;
  transition: background 0.15s;
}
.back-btn:hover { background: var(--surface-2); }
.back-btn svg { width: 12px; height: 12px; }

.memory-control {
  display: flex;
  align-items: center;
  gap: 6px;
  padding: 2px 6px 6px;
}
.memory-label {
  font-size: 11px;
  color: var(--text-3);
  font-weight: 500;
}
.memory-btn {
  font-size: 10.5px;
  background: transparent;
  border: 1px solid var(--border);
  color: var(--accent);
  border-radius: 4px;
  padding: 2px 7px;
  cursor: pointer;
  font-family: inherit;
  transition: all 0.15s;
}
.memory-btn:hover {
  background: var(--surface-2);
  border-color: var(--accent);
}
.memory-picker {
  padding: 0 6px 8px;
  display: flex;
  flex-direction: column;
  gap: 4px;
}
.memory-option {
  display: flex;
  align-items: center;
  gap: 6px;
  font-size: 11.5px;
  color: var(--text-2);
  cursor: pointer;
  padding: 3px 6px;
  border-radius: 4px;
  transition: background 0.15s;
}
.memory-option:hover {
  background: var(--surface-2);
}

.memory-confirm {
  margin-top: 4px;
  font-size: 11px;
  background: var(--accent);
  color: #fff;
  border: none;
  border-radius: 4px;
  padding: 4px 10px;
  cursor: pointer;
  font-family: inherit;
  align-self: flex-start;
  transition: all 0.15s;
}
.memory-confirm:hover {
  filter: brightness(1.1);
}
.memory-loading {
  font-size: 11px;
  color: var(--text-3);
}

.project-title {
  font-size: 13px; font-weight: 600; color: var(--text);
  padding: 2px 6px 6px;
}
.sess-dot {
  grid-area: dot;
  width: 5px; height: 5px; border-radius: 50%; flex-shrink: 0;
}
.dot-dim    { background: var(--text-3); }
.dot-accent { background: var(--accent); box-shadow: 0 0 6px color-mix(in srgb, var(--accent) 50%, transparent); animation: pulse 1.8s infinite; }
.dot-green  { background: var(--green); }
.dot-yellow { background: var(--yellow); }
.dot-red    { background: var(--red); }
.sess-title {
  grid-area: title;
  font-size: 12.5px; flex: 1; overflow: hidden; white-space: nowrap; text-overflow: ellipsis; color: var(--text-2);
}
.sess-item.active .sess-title { color: var(--text); font-weight: 500; }
.sess-time { grid-area: time; font-size: 10.5px; color: var(--text-3); flex-shrink: 0; transition: opacity 0.12s; }
.sess-preview {
  grid-area: preview;
  font-size: 11px;
  line-height: 1.35;
  color: var(--text-3);
  overflow: hidden;
  white-space: nowrap;
  text-overflow: ellipsis;
  padding-right: 70px; /* Room for the three actions: folder, pencil, trash */
}

/* Delete button */
.sess-del {
  position: absolute; right: 8px; bottom: 6px;
  width: 20px; height: 20px;
  background: transparent; border: none; color: var(--text-3);
  border-radius: 4px; cursor: pointer; opacity: 0;
  display: flex; align-items: center; justify-content: center;
  transition: all 0.18s;
}
.sess-del svg { width: 11px; height: 11px; }
.sess-item:hover .sess-del { opacity: 1; }
.sess-del:hover { background: rgba(248,113,113,0.15); color: var(--red); }

/* Rename button: next to delete, same size, so the row's actions read as one
   group. */
.sess-edit {
  position: absolute; right: 28px; bottom: 6px;
  width: 20px; height: 20px;
  background: transparent; border: none; color: var(--text-3);
  border-radius: 4px; cursor: pointer; opacity: 0;
  display: flex; align-items: center; justify-content: center;
  transition: all 0.18s;
}
.sess-edit svg { width: 11px; height: 11px; }
.sess-item:hover .sess-edit { opacity: 1; }
.sess-edit:hover { background: rgba(99,102,241,0.15); color: var(--accent); }

/* A touch screen has no hover: on a phone the three actions are the only way
   to rename, move or delete, so they are always visible there. */
@media (hover: none) {
  .sess-item .sess-edit,
  .sess-item .sess-del,
  .sess-item .sess-move { opacity: 1; }
  /* No hover to wait for: on a single-line row the clock steps aside for good
     (see the rule under this block) or the buttons would sit on top of it. */
  .sess-item:has(.sess-move):not(:has(.sess-preview)) .sess-time { opacity: 0; }
  .sess-item:has(.sess-move):not(:has(.sess-preview)) .sess-title,
  .sess-item:has(.sess-move):not(:has(.sess-preview)) .sess-rename { padding-right: 48px; }
}

/* The actions are pinned to the row's bottom right. A row WITH a preview is two
   lines tall, so they land on the preview, which already keeps them 70px of
   room. A row WITHOUT one is a single line, and "bottom right" is the clock's
   own cell: hovering painted the three icons over «20:58». There the clock
   fades out and the title stops short of the buttons; it keeps its cell, so
   nothing reflows and the row does not jump under the cursor. */
.sess-item:has(.sess-move):not(:has(.sess-preview)):hover .sess-time,
.sess-item:has(.sess-move):not(:has(.sess-preview)):focus-within .sess-time { opacity: 0; }
.sess-item:has(.sess-move):not(:has(.sess-preview)):hover .sess-title,
.sess-item:has(.sess-move):not(:has(.sess-preview)):hover .sess-rename,
.sess-item:has(.sess-move):not(:has(.sess-preview)):focus-within .sess-title,
.sess-item:has(.sess-move):not(:has(.sess-preview)):focus-within .sess-rename { padding-right: 48px; }

/* The title, while it is being typed: a field in the row, in the same place
   and at the same size as the title it replaces. */
.sess-rename {
  grid-area: title;
  min-width: 0; width: 100%;
  font: inherit; font-size: 12.5px;
  color: var(--text);
  background: var(--surface-1, var(--surface-2));
  border: 1px solid var(--accent);
  border-radius: 4px;
  padding: 1px 4px;
  outline: none;
}

/* Move button */
.sess-move {
  position: absolute; right: 48px; bottom: 6px;
  width: 20px; height: 20px;
  background: transparent; border: none; color: var(--text-3);
  border-radius: 4px; cursor: pointer; opacity: 0;
  display: flex; align-items: center; justify-content: center;
  transition: all 0.18s;
}
.sess-move svg { width: 11px; height: 11px; }
.sess-item:hover .sess-move { opacity: 1; }
.sess-move:hover { background: rgba(99,102,241,0.15); color: var(--accent); }

/* Coder job item */
.coder-job {
  display: flex; flex-direction: column; gap: 2px;
  padding: 7px 9px; border-radius: var(--r-sm);
  cursor: pointer; border: 1px solid transparent;
  transition: all 0.15s; margin-bottom: 1px;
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
.cj-delete {
  width: 18px; height: 18px; border-radius: 4px; border: none; background: transparent;
  color: var(--text-3); font-size: 14px; line-height: 1; cursor: pointer;
  display: flex; align-items: center; justify-content: center;
  opacity: 0; transition: opacity 0.15s, background 0.15s; flex-shrink: 0;
}
.coder-job:hover .cj-delete { opacity: 1; }
.cj-delete:hover { background: rgba(248,113,113,0.15); color: var(--red); }

/* Footer */
.sidebar-footer {
  padding: 10px 12px;
  border-top: 1px solid var(--border);
  display: flex; align-items: center; gap: 8px; flex-shrink: 0;
  background: var(--surface);
}
.user-ava {
  width: 26px; height: 26px; border-radius: 50%;
  background: linear-gradient(135deg, var(--accent-soft), color-mix(in srgb, var(--accent) 18%, transparent));
  border: 1px solid color-mix(in srgb, var(--accent) 30%, transparent);
  display: flex; align-items: center; justify-content: center;
  font-size: 11px; font-weight: 700; color: var(--accent); flex-shrink: 0;
  transition: transform 0.15s;
}
.user-ava:hover { transform: scale(1.08); }
.user-info { flex: 1; min-width: 0; }
.user-name { font-size: 12.5px; font-weight: 500; overflow: hidden; white-space: nowrap; text-overflow: ellipsis; }
.user-sub  { font-size: 10.5px; color: var(--text-3); overflow: hidden; white-space: nowrap; text-overflow: ellipsis; }
.gear-btn {
  background: transparent; border: none; color: var(--text-3);
  cursor: pointer; padding: 4px; border-radius: 5px;
  display: flex; transition: all 0.15s;
}
.gear-btn:hover { color: var(--text-2); background: var(--surface-2); }
.gear-btn.active { color: var(--accent); }
.gear-btn svg { width: 13px; height: 13px; }
.locale-btn {
  min-width: 30px;
  justify-content: center;
  font-size: 10px;
  font-weight: 700;
  letter-spacing: 0.04em;
}

/* Disabled coder tab */
.mode-tab.disabled { opacity: .38; cursor: not-allowed; }
.lock-icon { width: 9px; height: 9px; opacity: .7; }

/* «Buscar a fondo»: a row like any other session, saying what it does and the
   words it would look for. Its time cell carries the query, so the grid keeps
   the same three columns and the text truncates instead of pushing them. */
.deep-search-card {
  border: 1px dashed var(--border-2);
  margin-bottom: 4px;
}
.deep-search-card .sess-title { color: var(--text); font-weight: 500; }
.deep-search-card .sess-time {
  max-width: 96px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap;
  color: var(--text-3);
}

/* Empty states */
.empty-state {
  display: flex; flex-direction: column; align-items: center; gap: 8px;
  padding: 28px 12px; color: var(--text-3); font-size: 12px; text-align: center;
  animation: fade-in 0.3s ease;
}
.empty-icon {
  width: 32px; height: 32px;
  background: var(--surface-2); border: 1px solid var(--border);
  border-radius: 8px; display: flex; align-items: center; justify-content: center;
}
.empty-icon svg { width: 14px; height: 14px; opacity: .4; }

/* Mobile: sidebar becomes overlay drawer */
.sidebar-overlay {
  display: none;
}

@media (max-width: 768px) {
  .sidebar-overlay {
    display: block;
    position: fixed;
    inset: 0;
    background: rgba(0, 0, 0, 0.45);
    backdrop-filter: blur(4px);
    -webkit-backdrop-filter: blur(4px);
    z-index: 99;
    animation: fade-in 0.2s ease-out;
  }

  .sidebar {
    position: fixed;
    inset: 0;
    width: 280px !important;
    min-width: 280px !important;
    z-index: 100;
    box-shadow: 8px 0 32px rgba(0,0,0,0.45);
    padding-left: env(safe-area-inset-left, 0px);
  }
}

.generating-dot {
  animation: pulse 1s infinite;
  color: var(--accent, #4a9eff);
  font-size: 0.6em;
  margin-left: auto;
  padding-right: 4px;
}
@keyframes pulse { 0%, 100% { opacity: 1; } 50% { opacity: 0.3; } }

.agent-picker {
  padding: 10px 16px; border-top: 1px solid var(--border);
  display: flex; flex-direction: column; gap: 6px;
}
.agent-picker-title { font-size: 12px; font-weight: 600; color: var(--text-2); }
.agent-picker-option, .agent-picker-cancel {
  padding: 7px 12px; border-radius: var(--r-sm); border: 1px solid var(--border);
  background: var(--surface-2); color: var(--text); font-size: 13px;
  cursor: pointer; text-align: left; font-family: inherit;
}
.agent-picker-option:hover { border-color: var(--accent); }
</style>
