<script lang="ts">
  import { tick } from 'svelte';
  import { slide } from 'svelte/transition';
  import { copyFor } from '$lib/i18n';
  import { app, ensureCanvasState, requestChatSearchFocus } from '$lib/stores/app.svelte';
  import { ws, connectWs, disconnectWs, approveTool, rejectTool, sendRuntimeContext, stopGeneration, toggleIncognitoSessionPersistence } from '$lib/stores/ws.svelte';
  import { conn, isServerMode as isServerConnectionMode, probeServer, serverAssetUrl, effectiveServerUrl } from '$lib/stores/connection.svelte';
  import 'katex/dist/katex.min.css';
  import { renderMarkdown as renderContent, escHtml } from '$lib/markdown';
  import ChatInput           from './ChatInput.svelte';
  import ModelSelector       from '$lib/components/ModelSelector.svelte';
  import CanvasPanel         from '$lib/components/canvas/CanvasPanel.svelte';
  import type { Attachment, CanvasSnapshot, CanvasType } from '$lib/types';

  // Auto-connect WebSocket when entering chat (server modes only)
  $effect(() => {
    if (isServerConnectionMode(conn.config) && ws.status === 'idle') {
      connectWs();
    } else if (!isServerConnectionMode(conn.config)) {
      disconnectWs();
    }
  });

  let msgsContainer = $state<HTMLElement | null>(null);

  $effect(() => {
    if (!msgsContainer) return;
    
    let autoScroll = true;

    function onScroll() {
      if (!msgsContainer) return;
      const { scrollTop, scrollHeight, clientHeight } = msgsContainer;
      autoScroll = scrollHeight - scrollTop - clientHeight < 25;
    }

    msgsContainer.addEventListener('scroll', onScroll);

    const observer = new MutationObserver(() => {
      if (autoScroll && msgsContainer) {
        msgsContainer.scrollTop = msgsContainer.scrollHeight;
      }
    });

    observer.observe(msgsContainer, { childList: true, subtree: true, characterData: true });

    return () => {
      msgsContainer?.removeEventListener('scroll', onScroll);
      observer.disconnect();
    };
  });

  // Auto-probe server for capabilities once WS connects (populates model pill)
  $effect(() => {
    if (ws.status === 'connected' && conn.caps.agentModel === '—') {
      probeServer();
    }
  });

  const CHIP_COLOR: Record<string, string> = {
    img:  'chip-green', pdf:  'chip-yellow',
    aud:  'chip-blue',  doc:  'chip-blue',
    xls:  'chip-green', ppt:  'chip-red',
    code: 'chip-accent', md: 'chip-dim',
  };
  const CHIP_ICON: Record<string, string> = {
    img: '🖼', pdf: '📄', aud: '🎤', doc: '📝',
    xls: '📊', ppt: '📋', code: '💻', md: '📋',
  };

  // ThinkingChunk — track which messages have thinking expanded (default: collapsed)
  let expandedThinking = $state(new Set<string>());
  function toggleThinking(id: string) {
    const s = new Set(expandedThinking);
    s.has(id) ? s.delete(id) : s.add(id);
    expandedThinking = s;
  }

  function serverBaseUrl() {
    return effectiveServerUrl();
  }

  function getAttachmentUrl(att: Attachment) {
    if (att.previewUrl) return serverAssetUrl(att.previewUrl);
    if (isServerConnectionMode(conn.config)) {
      if (!app.activeChatId || !att.id) return '#';
      // Only assistant-produced artifacts live under /artifacts/. A user upload
      // (image/pdf/audio) is a file even when relativePath is missing — defaulting
      // those to the artifacts endpoint returned 404 and broke the PDF preview.
      const isArtifact = !!att.relativePath && att.relativePath.includes('/artifacts/');
      if (isArtifact) {
        return serverAssetUrl(`${serverBaseUrl()}/api/artifacts/download/${app.activeChatId}/${att.id}`);
      } else {
        return serverAssetUrl(`${serverBaseUrl()}/api/files/download/${app.activeChatId}/${att.id}`);
      }
    }
    // Local mode or fallback
    return '#';
  }

  function clickAtt(att: Attachment) {
    if (att.type === 'img' || att.type === 'pdf' || att.type === 'aud') {
      const url = getAttachmentUrl(att);
      app.modal = { type: att.type, name: att.name, url: url !== '#' ? url : undefined };
    } else {
      // For artifacts or unknown types, trigger a download
      const url = getAttachmentUrl(att);
      if (url !== '#') {
        const a = document.createElement('a');
        a.href = url;
        a.download = att.name;
        a.click();
      }
    }
  }

  // File history for header
  const allAttachments = $derived.by(() => {
    const list: Attachment[] = [];
    const seenIds = new Set<string>();
    for (const msg of app.messages) {
      if (!msg.attachments) continue;
      for (const att of msg.attachments) {
        if (!att.id || seenIds.has(att.id)) continue;
        seenIds.add(att.id);
        list.push(att);
      }
    }
    return list;
  });

  let showFilesHistory = $state(false);

  // Code blocks are injected via {@html}, so their copy buttons can't use Svelte
  // handlers — delegate the click from the messages container instead.
  function handleMsgsClick(e: MouseEvent) {
    const btn = (e.target as HTMLElement)?.closest?.('.code-copy') as HTMLElement | null;
    if (!btn) return;
    const pre = btn.closest('.pre-lang')?.nextElementSibling as HTMLElement | null;
    const text = pre?.innerText ?? '';
    if (!text) return;
    navigator.clipboard?.writeText(text).then(() => {
      const label = btn.querySelector('.code-copy-label');
      const prev = label?.textContent ?? '';
      if (label) label.textContent = app.locale === 'en' ? 'Copied' : 'Copiado';
      btn.classList.add('copied');
      setTimeout(() => {
        if (label) label.textContent = prev;
        btn.classList.remove('copied');
      }, 1200);
    }).catch(() => {});
  }

  const copy = $derived(copyFor(app.locale));
  const isActiveCompacting = $derived(
    !!app.activeChatId && app.compactingSessions.has(app.activeChatId)
  );
  const emptyCapabilitiesCopy = $derived.by(() => {
    if (!isServerConnectionMode(conn.config)) {
      return app.locale === 'en'
        ? 'Direct provider ready. Ask a question or describe a task.'
        : 'Provider directo listo. Pregunta algo o describe una tarea.';
    }

    const capabilities: string[] = [];
    if (conn.caps.coder) capabilities.push(app.locale === 'en' ? 'autonomous coding' : 'coding autónomo');
    if (conn.caps.fim) capabilities.push('FIM');
    if (conn.caps.vision) capabilities.push(app.locale === 'en' ? 'vision' : 'visión');
    if (conn.caps.webSearch) capabilities.push(app.locale === 'en' ? 'web search' : 'búsqueda web');
    if (conn.caps.oracleCall) capabilities.push('oracle');

    if (capabilities.length === 0) {
      return app.locale === 'en'
        ? 'This web UI controls the server-side model and backend capabilities.'
        : 'Esta UI web controla el modelo del server y las capacidades expuestas por el backend.';
    }

    return app.locale === 'en'
      ? `Active server capabilities: ${capabilities.join(', ')}.`
      : `Capacidades activas del server: ${capabilities.join(', ')}.`;
  });

  const activeSessionTitle = $derived(
    app.incognito
      ? (app.locale === 'en' ? 'Temporary conversation' : 'Conversación temporal')
      : (app.chatSessions.find(s => s.id === app.activeChatId)?.title ||
        (app.locale === 'en' ? 'New conversation' : 'Nueva conversación'))
  );

  // Active project (agentes)
  const activeProject = $derived(
    app.activeProjectSlug ? app.projects.find(p => p.slug === app.activeProjectSlug) ?? null : null
  );
  const hasAgentProject = $derived(Boolean(activeProject?.hasAgent));

  const incognitoAvailable = $derived(!app.activeChatId && app.messages.length === 0 && !app.isGenerating);

  // Canvas
  let canvasEditTimer: ReturnType<typeof setTimeout> | null = null;
  let pendingCanvasEditReminder = '';

  // Sync mobile canvas view state
  $effect(() => {
    if (app.canvas?.active) {
      app.mobileCanvasView = 'canvas';
    }
  });

  function toggleCanvasView() {
    const canvas = ensureCanvasState();
    canvas.viewMode = canvas.viewMode === 'code' ? 'preview' : 'code';
  }

  function closeCanvas() {
    // Don't clear content — keep last canvas for reopening
    const canvas = ensureCanvasState();
    canvas.active = false;
    canvas.userClosed = true;
  }

  function selectCanvas(id: string) {
    const canvas = ensureCanvasState();
    canvas.activeCanvasId = id;
    canvas.active = true;
    canvas.userClosed = false;
  }

  type CanvasCardInfo = {
    title: string;
    type: CanvasType;
    language?: string;
    content: string;
  };

  function parseCanvasAttrs(raw: string): Record<string, string> {
    const attrs: Record<string, string> = {};
    const re = /([a-zA-Z0-9_-]+)=(?:"([^"]*)"|'([^']*)'|([^\s]+))/g;
    let match: RegExpExecArray | null;
    while ((match = re.exec(raw)) !== null) {
      attrs[match[1]] = match[2] ?? match[3] ?? match[4] ?? '';
    }
    return attrs;
  }

  function normalizeCanvasType(value?: string): CanvasType {
    if (value === 'markdown' || value === 'code' || value === 'slides') return value;
    return 'html';
  }

  function canvasIdentity(title: string, type: CanvasType): string {
    return `${type}:${title.trim().toLowerCase().replace(/\s+/g, ' ') || 'canvas'}`;
  }

  function canvasCardInfo(msg: { role: string; content: string }): CanvasCardInfo | null {
    if (msg.role !== 'assistant') return null;
    const match = msg.content.match(/:::canvas([^\n]*)\n([\s\S]*?):::end/);
    if (!match) return null;
    const attrs = parseCanvasAttrs(match[1] ?? '');
    const type = normalizeCanvasType(attrs.type);
    const language = attrs.language || attrs.lang || (type === 'html' ? 'html' : type);
    return {
      title: attrs.title || (type === 'html' ? 'HTML Canvas' : 'Canvas'),
      type,
      language,
      content: (match[2] ?? '').trim(),
    };
  }

  function openCanvasFromMessage(card: CanvasCardInfo) {
    const canvas = ensureCanvasState();
    const key = canvasIdentity(card.title, card.type);
    const existing = canvas.canvases.find(c => canvasIdentity(c.title, c.type) === key);
    const snapshot = existing ?? {
      id: crypto.randomUUID(),
      title: card.title,
      type: card.type,
      language: card.language,
      content: card.content,
      createdAt: Date.now(),
    };
    if (existing) {
      existing.content = card.content;
      existing.language = card.language;
    }
    if (!existing) canvas.canvases.push(snapshot);
    canvas.activeCanvasId = snapshot.id;
    canvas.viewMode = card.type === 'code' ? 'code' : 'preview';
    canvas.active = true;
    canvas.userClosed = false;
  }

  function openCanvasFromChatMessage(msg: { role: string; content: string }) {
    const card = canvasCardInfo(msg);
    if (card) openCanvasFromMessage(card);
  }

  function handleCanvasEdited(canvas: CanvasSnapshot, diff: string) {
    pendingCanvasEditReminder =
      `Canvas edit in "${canvas.title || 'Canvas'}" (${canvas.language || canvas.type}).\n${diff}`;
    if (canvasEditTimer) clearTimeout(canvasEditTimer);
    canvasEditTimer = setTimeout(() => {
      sendRuntimeContext(pendingCanvasEditReminder);
      pendingCanvasEditReminder = '';
      canvasEditTimer = null;
    }, 650);
  }

  /** Strip canvas artifacts from message content for chat display */
  function displayContent(msg: { role: string; content: string }): string {
    let c = msg.content;
    // Strip canvas context hint from user messages
    if (msg.role === 'user') {
      c = c.replace(/^\[CANVAS_ACTIVE\]\s*/, '');
    }
    // Strip canvas blocks from assistant messages (markers + HTML content between them, both complete and incomplete)
    c = c.replace(/:::(?:canvas|canvasedit)[^\n]*\n[\s\S]*?(?::::end|$)/g, '');
    return c.trim();
  }
  function onKeydown(e: KeyboardEvent) {
    if (e.key === 'Escape' && app.isGenerating) {
      e.preventDefault();
      stopGeneration();
    }
  }
</script>

<svelte:window on:keydown={onKeydown} />

<div class="chat-view" class:is-incognito={app.incognito}>
  <div class="chat-main"
    class:with-canvas={app.canvas?.active ?? false}
    class:show-canvas={app.canvas?.active && app.mobileCanvasView === 'canvas'}
    class:show-chat={app.canvas?.active && app.mobileCanvasView === 'chat'}
  >
    <div class="chat-column">
  <!-- Topbar -->
  <div class="topbar">
    {#if !app.sidebarOpen}
      <button class="icon-btn sidebar-toggle" aria-label="Toggle Sidebar" title="Toggle Sidebar" onclick={() => app.sidebarOpen = true}>
        <svg viewBox="0 0 16 16" fill="currentColor">
          <path fill-rule="evenodd" d="M2 3.5a.5.5 0 0 1 .5-.5h11a.5.5 0 0 1 0 1h-11a.5.5 0 0 1-.5-.5zm0 4a.5.5 0 0 1 .5-.5h11a.5.5 0 0 1 0 1h-11a.5.5 0 0 1-.5-.5zm0 4a.5.5 0 0 1 .5-.5h11a.5.5 0 0 1 0 1h-11a.5.5 0 0 1-.5-.5z"/>
        </svg>
      </button>
    {/if}
    <div class="topbar-copy" class:shifted={!app.sidebarOpen}>
      {#if hasAgentProject && activeProject}
        <div class="topbar-kicker">
          <span class="agent-name-badge">{activeProject.agentName ?? activeProject.name}</span>
          <span class="topbar-sep">·</span>
          {activeSessionTitle}
        </div>
        <div class="topbar-title">{activeProject.name}</div>
      {:else}
        <div class="topbar-kicker">{app.locale === 'en' ? 'conversation surface' : 'superficie conversacional'}</div>
        <div class="topbar-title">{activeSessionTitle}</div>
      {/if}
    </div>
    <ModelSelector tone="chat" />
    <div class="topbar-actions">
      {#if hasAgentProject}
        <button class="icon-btn agent-edit-btn" title={app.locale === 'en' ? 'Adjust agent' : 'Ajustar agente'} onclick={() => app.mode = 'agent'}>
          <svg viewBox="0 0 16 16" fill="currentColor">
            <path d="M9.405 1.05c-.413-1.4-2.397-1.4-2.81 0l-.1.34a1.464 1.464 0 0 1-2.105.872l-.31-.17c-1.283-.698-2.686.705-1.987 1.987l.169.311c.446.82.023 1.841-.872 2.105l-.34.1c-1.4.413-1.4 2.397 0 2.81l.34.1a1.464 1.464 0 0 1 .872 2.105l-.17.31c-.698 1.283.705 2.686 1.987 1.987l.311-.169a1.464 1.464 0 0 1 2.105.872l.1.34c.413 1.4 2.397 1.4 2.81 0l.1-.34a1.464 1.464 0 0 1 2.105-.872l.31.17c1.283.698 2.686-.705 1.987-1.987l-.169-.311a1.464 1.464 0 0 1 .872-2.105l.34-.1c1.4-.413 1.4-2.397 0-2.81l-.34-.1a1.464 1.464 0 0 1-.872-2.105l.17-.31c.698-1.283-.705-2.686-1.987-1.987l-.311.169a1.464 1.464 0 0 1-2.105-.872l-.1-.34zM8 10.93a2.929 2.929 0 1 1 0-5.858 2.929 2.929 0 0 1 0 5.858z"/>
          </svg>
          <span class="btn-text">{app.locale === 'en' ? 'Adjust' : 'Ajustar'}</span>
        </button>
      {/if}
      {#if app.canvas?.active && app.mobileCanvasView === 'chat'}
        <button class="icon-btn mobile-canvas-toggle" onclick={() => app.mobileCanvasView = 'canvas'} title="Ver Canvas">
          <svg viewBox="0 0 16 16" fill="currentColor" style="width:12px;height:12px;">
            <rect x="2" y="2" width="5" height="5" rx="1" />
            <rect x="9" y="2" width="5" height="5" rx="1" />
            <rect x="2" y="9" width="5" height="5" rx="1" />
            <rect x="9" y="9" width="5" height="5" rx="1" />
          </svg>
          <span class="btn-text">Ver Canvas</span>
        </button>
      {/if}
      {#if allAttachments.length > 0}
        <div class="history-wrap">
          <button 
            class="icon-btn history-trigger" 
            class:active={showFilesHistory}
            title="Session Files"
            onclick={() => showFilesHistory = !showFilesHistory}
          >
            <svg viewBox="0 0 16 16" fill="currentColor">
              <path d="M4.5 3a2.5 2.5 0 0 1 5 0v9a1.5 1.5 0 0 1-3 0V5a.5.5 0 0 1 1 0v7a.5.5 0 0 0 1 0V3a1.5 1.5 0 1 0-3 0v9a2.5 2.5 0 0 0 5 0V5a.5.5 0 0 1 1 0v7a3.5 3.5 0 1 1-7 0V3z"/>
            </svg>
            <span class="hist-badge">{allAttachments.length}</span>
          </button>
          
          {#if showFilesHistory}
            <!-- svelte-ignore a11y_click_events_have_key_events -->
            <!-- svelte-ignore a11y_no_static_element_interactions -->
            <div class="history-dropdown" onclick={() => showFilesHistory = false}>
              <div class="hist-header">Session Files</div>
              <div class="hist-list">
                {#each allAttachments as att}
                  <button class="hist-item" onclick={() => clickAtt(att)}>
                    <span class="hist-icon">{CHIP_ICON[att.type] ?? '📎'}</span>
                    <span class="hist-name">{att.name}</span>
                  </button>
                {/each}
              </div>
            </div>
          {/if}
        </div>
      {/if}
      {#if incognitoAvailable || app.incognito}
        <button
          class="icon-btn incognito-btn"
          class:active={app.incognito}
          aria-label={copy.incognito}
          title={app.incognito && !incognitoAvailable ? (app.locale === 'en' ? 'Save conversation (disable incognito)' : 'Guardar conversación (desactivar modo efímero)') : copy.incognito}
          disabled={!incognitoAvailable && !app.incognito}
          onclick={() => {
            if (app.incognito && !incognitoAvailable) {
              if (app.activeChatId) {
                app.incognito = false;
                const activeSession = app.chatSessions.find(s => s.id === app.activeChatId);
                if (activeSession) {
                  activeSession.ephemeral = false;
                }
                toggleIncognitoSessionPersistence(app.activeChatId);
              }
            } else {
              app.incognito = !app.incognito;
            }
          }}
        >
          <svg viewBox="0 0 16 16" fill="currentColor">
            <path d="M7.5 1A5.5 5.5 0 0 0 2 6.5C2 9.5 4.5 12 7.5 12s5.5-2.5 5.5-5.5A5.5 5.5 0 0 0 7.5 1zm3.7.8a4.5 4.5 0 1 1-7.4 0 4.5 4.5 0 0 1 7.4 0zM8 8.5a.5.5 0 0 1-1 0V4a.5.5 0 0 1 1 0v4.5zM7.5 10a.5.5 0 1 1 0-1 .5.5 0 0 1 0 1z"/>
          </svg>
        </button>
      {/if}
    </div>
  </div>

  {#if app.incognito && app.messages.length === 0}
    <div class="incognito-banner" transition:slide>
      <svg viewBox="0 0 16 16" fill="currentColor">
        <path d="M7.5 1A5.5 5.5 0 0 0 2 6.5C2 9.5 4.5 12 7.5 12s5.5-2.5 5.5-5.5A5.5 5.5 0 0 0 7.5 1zm3.7.8a4.5 4.5 0 1 1-7.4 0 4.5 4.5 0 0 1 7.4 0zM8 8.5a.5.5 0 0 1-1 0V4a.5.5 0 0 1 1 0v4.5zM7.5 10a.5.5 0 1 1 0-1 .5.5 0 0 1 0 1z"/>
      </svg>
      <span>{app.locale === 'en' ? "Incognito Mode: Your session history won't be saved." : "Modo Incógnito: Tu historial de sesión no se guardará."}</span>
    </div>
  {/if}

  <!-- Messages -->
  <!-- svelte-ignore a11y_click_events_have_key_events -->
  <!-- svelte-ignore a11y_no_static_element_interactions -->
  <div class="msgs" bind:this={msgsContainer} onclick={handleMsgsClick}>
    {#if app.messages.length === 0}
      <div class="empty-chat">
        {#if app.incognito}
          <div class="incognito-watermark">
            <svg viewBox="0 0 16 16" fill="currentColor" width="160" height="160">
              <path d="M7.5 1A5.5 5.5 0 0 0 2 6.5C2 9.5 4.5 12 7.5 12s5.5-2.5 5.5-5.5A5.5 5.5 0 0 0 7.5 1zm3.7.8a4.5 4.5 0 1 1-7.4 0 4.5 4.5 0 0 1 7.4 0zM8 8.5a.5.5 0 0 1-1 0V4a.5.5 0 0 1 1 0v4.5zM7.5 10a.5.5 0 1 1 0-1 .5.5 0 0 1 0 1z"/>
            </svg>
          </div>
        {/if}
        <div class="empty-glow"></div>
        <div class="empty-logo"><img src="/favicon.png" alt="Blazer" style="width:100%;height:100%;object-fit:contain;" /></div>
        <h2 class="empty-h">blazer</h2>
        <p class="empty-sub">
          {#if app.locale === 'en'}
            Ask anything or describe a task.
          {:else}
            Pregunta cualquier cosa o describe una tarea.
          {/if}
          <br />
          {emptyCapabilitiesCopy}
        </p>
        <div class="suggestion-chips">
          <button class="suggestion-chip" onclick={() => { const el = document.querySelector('.input-zone textarea'); if (el) { el.focus(); } }}>
            {app.locale === 'en' ? '💡 Brainstorm ideas' : '💡 Lluvia de ideas'}
          </button>
          <button class="suggestion-chip" onclick={() => { const el = document.querySelector('.input-zone textarea'); if (el) { el.focus(); } }}>
            {app.locale === 'en' ? '📝 Summarize a document' : '📝 Resume un documento'}
          </button>
          <button class="suggestion-chip" onclick={() => { const el = document.querySelector('.input-zone textarea'); if (el) { el.focus(); } }}>
            {app.locale === 'en' ? '🔍 Research a topic' : '🔍 Investiga un tema'}
          </button>
        </div>
      </div>
    {/if}
    {#each app.messages as msg (msg.id)}
      {#if msg.kind === 'compaction'}
        <!-- Distinct, non-bubble marker overlaid on the background. -->
        <div class="compaction-marker">
          <span class="compaction-rule"></span>
          <span class="compaction-text">⟲ {msg.content}</span>
          <span class="compaction-rule"></span>
        </div>
      {:else}
      <div class="msg-wrap" class:user={msg.role === 'user'}>
        <div class="msg-ava" class:ai={msg.role === 'assistant'} class:hu={msg.role === 'user'}>
          {#if msg.role === 'assistant'}<img src="/favicon.png" alt="AI" style="width:100%;height:100%;object-fit:contain;" />{:else}J{/if}
        </div>

        <div class="msg-body">
          <div class="msg-meta">{msg.role === 'user' ? 'You' : 'Blazer'} · {msg.timestamp}</div>

          {#if msg.role === 'user' && msg.attachments?.length}
            <div class="att-row">
              {#each msg.attachments as att}
                <button
                  class="att-chip {CHIP_COLOR[att.type] ?? 'chip-accent'}"
                  onclick={() => clickAtt(att)}
                  title={att.name}
                >
                  {CHIP_ICON[att.type] ?? '📎'}
                  <span class="att-name-txt">{att.name}</span>
                  {#if att.type !== 'img' && att.type !== 'pdf' && att.type !== 'aud'}
                    <svg class="dl-icon" viewBox="0 0 16 16" fill="currentColor"><path d="M.5 9.9a.5.5 0 0 1 .5.5v2.5a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1v-2.5a.5.5 0 0 1 1 0v2.5a2 2 0 0 1-2 2H2a2 2 0 0 1-2-2v-2.5a.5.5 0 0 1 .5-.5z"/><path d="M7.646 11.854a.5.5 0 0 0 .708 0l3-3a.5.5 0 0 0-.708-.708L8.5 10.293V1.5a.5.5 0 0 0-1 0v8.793L5.354 8.146a.5.5 0 1 0-.708.708l3 3z"/></svg>
                  {/if}
                </button>
              {/each}
            </div>
          {/if}

          {#if msg.isThinking && msg.thinkingContent}
            <div class="think-block" class:pulse={!msg.done && !msg.isThinkingDone}>
              <button
                class="think-toggle"
                onclick={() => toggleThinking(msg.id)}
              >
                <span class="think-icon">✦</span>
                <span class="think-lbl">{expandedThinking.has(msg.id) ? 'Hide' : 'Thinking'}</span>
                {#if !msg.done && !msg.isThinkingDone}
                  <span class="think-spinner"></span>
                {/if}
                <svg class="think-arr" class:open={expandedThinking.has(msg.id)} viewBox="0 0 16 16" fill="currentColor">
                  <path d="M7.247 11.14 2.451 5.658C1.885 5.013 2.345 4 3.204 4h9.592a1 1 0 0 1 .753 1.659l-4.796 5.48a1 1 0 0 1-1.506 0z"/>
                </svg>
              </button>
              {#if expandedThinking.has(msg.id)}
                <div class="think-content" transition:slide={{axis: 'y', duration: 250}}>
                  <!-- eslint-disable-next-line svelte/no-at-html-tags -->
                  {@html renderContent(msg.thinkingContent)}
                </div>
              {/if}
            </div>
          {/if}

          {#if msg.role === 'assistant' && msg.attachments?.length}
            <div class="att-row side-artifacts">
              {#each msg.attachments as att}
                <button
                  class="artifact-card {CHIP_COLOR[att.type] ?? 'card-accent'}"
                  onclick={() => clickAtt(att)}
                >
                  <div class="art-icon">{CHIP_ICON[att.type] ?? '📦'}</div>
                  <div class="art-body">
                    <div class="art-name">{att.name}</div>
                    <div class="art-meta">{att.type.toUpperCase()} • Click to view</div>
                  </div>
                  <div class="art-dl">
                    <svg viewBox="0 0 16 16" fill="currentColor"><path d="M.5 9.9a.5.5 0 0 1 .5.5v2.5a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1v-2.5a.5.5 0 0 1 1 0v2.5a2 2 0 0 1-2 2H2a2 2 0 0 1-2-2v-2.5a.5.5 0 0 1 .5-.5z"/><path d="M7.646 11.854a.5.5 0 0 0 .708 0l3-3a.5.5 0 0 0-.708-.708L8.5 10.293V1.5a.5.5 0 0 0-1 0v8.793L5.354 8.146a.5.5 0 1 0-.708.708l3 3z"/></svg>
                  </div>
                </button>
              {/each}
            </div>
          {/if}

          {#if displayContent(msg)}
            <div class="bubble">
              <!-- eslint-disable-next-line svelte/no-at-html-tags -->
              {@html renderContent(displayContent(msg))}
            </div>
          {/if}

          {#if msg.errorText}
            <div class="error-bubble">
              <div class="error-bubble-head">
                <svg viewBox="0 0 16 16" fill="currentColor" aria-hidden="true">
                  <path d="M8 1.5a6.5 6.5 0 1 0 0 13 6.5 6.5 0 0 0 0-13zM7.25 4.5a.75.75 0 0 1 1.5 0v4a.75.75 0 0 1-1.5 0v-4zM8 11.75a.9.9 0 1 1 0-1.8.9.9 0 0 1 0 1.8z"/>
                </svg>
                <span>{app.locale === 'en' ? 'Provider error' : 'Error del provider'}</span>
              </div>
              <div class="error-bubble-body">{msg.errorText}</div>
            </div>
          {/if}

          {#if canvasCardInfo(msg)}
            <button class="canvas-artifact-card" onclick={() => openCanvasFromChatMessage(msg)}>
              <span class="canvas-art-icon" aria-hidden="true">
                <svg viewBox="0 0 16 16" fill="currentColor">
                  <rect x="2" y="2" width="5" height="5" rx="1" />
                  <rect x="9" y="2" width="5" height="5" rx="1" />
                  <rect x="2" y="9" width="5" height="5" rx="1" />
                  <rect x="9" y="9" width="5" height="5" rx="1" />
                </svg>
              </span>
              <span class="canvas-art-body">
                <span class="canvas-art-name">{canvasCardInfo(msg)?.title}</span>
                <span class="canvas-art-meta">{(canvasCardInfo(msg)?.language || canvasCardInfo(msg)?.type || 'html').toUpperCase()} · Canvas</span>
              </span>
              <span class="canvas-art-open">Abrir</span>
            </button>
          {/if}

          {#if msg.toolCalls?.length}
            {#each msg.toolCalls as tc}
              <div class="tool-row" class:awaiting={tc.requires_approval && tc.status === 'running'}>
                <span class="tool-name">{tc.name}</span>
                <span class="tool-args">{tc.args}</span>
                {#if tc.requires_approval && tc.status === 'running'}
                  <div class="tool-approval">
                    {#if tc.risk_warning}
                      <div class="risk-warning">{tc.risk_warning}</div>
                    {/if}
                    <button class="btn-allow" onclick={() => approveTool(tc.id ?? '')}>✓ Allow</button>
                    <button class="btn-deny"  onclick={() => rejectTool(tc.id ?? '')}>✕ Deny</button>
                  </div>
                {:else}
                  <span class="tool-ok">
                    {tc.status === 'done' ? '✓ done' : tc.status === 'error' ? '✕ error' : '…'}
                  </span>
                {/if}
              </div>
            {/each}
          {/if}
        </div>
      </div>
      {/if}
    {/each}

    {#if app.isGenerating || isActiveCompacting}
      <div class="msg-wrap typing-indicator-wrap">
        <div class="msg-ava ai"><img src="/favicon.png" alt="AI" style="width:100%;height:100%;object-fit:contain;padding:4px" /></div>
        <div class="msg-body">
          {#if isActiveCompacting}
            <div class="compacting-note">
              <span class="compacting-spinner"></span>
              <span>{copy.compactingNote}</span>
            </div>
          {:else}
            <div class="typing-indicator">
              <span class="typing-dot"></span>
              <span class="typing-dot"></span>
              <span class="typing-dot"></span>
            </div>
          {/if}
        </div>
      </div>
    {/if}
  </div>

  <ChatInput />
    </div><!-- .chat-column -->

    {#if app.canvas?.active}
      <div class="canvas-scrim" aria-hidden="true"></div>
      <div class="canvas-column">
        <CanvasPanel
          canvas={app.canvas}
          isStreaming={app.isGenerating}
          onToggleView={toggleCanvasView}
          onClose={closeCanvas}
          onSelectCanvas={selectCanvas}
          onCanvasEdited={handleCanvasEdited}
        />
      </div>
    {/if}
  </div><!-- .chat-main -->
</div>

<style>
.chat-view {
  display: flex; flex-direction: column;
  height: 100%; overflow: hidden;
  background: var(--bg);
  transition: background 0.3s ease;
}

.error-bubble {
  margin-top: 8px;
  max-width: min(640px, 100%);
  border: 1px solid rgba(248, 113, 113, 0.32);
  border-radius: 10px;
  background: rgba(248, 113, 113, 0.07);
  overflow: hidden;
}
.error-bubble-head {
  display: flex;
  align-items: center;
  gap: 7px;
  padding: 8px 12px;
  font-size: 12px;
  font-weight: 600;
  color: var(--red, #f87171);
  background: rgba(248, 113, 113, 0.1);
  border-bottom: 1px solid rgba(248, 113, 113, 0.2);
}
.error-bubble-head svg { width: 14px; height: 14px; flex-shrink: 0; }
.error-bubble-body {
  padding: 10px 12px;
  font-family: var(--mono, ui-monospace, monospace);
  font-size: 11.5px;
  line-height: 1.5;
  color: var(--text-2);
  white-space: pre-wrap;
  word-break: break-word;
  max-height: 200px;
  overflow: auto;
}

/* Canvas floating workspace */
.chat-main {
  position: relative;
  display: flex;
  flex: 1;
  min-height: 0;
  overflow: hidden;
}
.chat-main.with-canvas {
  padding: 0 clamp(14px, 1.2vw, 22px) clamp(14px, 1.2vw, 22px) 0;
}
.chat-column {
  display: flex;
  flex-direction: column;
  flex: 1;
  min-width: 0;
  height: 100%;
  overflow: hidden;
}
.chat-main.with-canvas .chat-column {
  padding-right: clamp(660px, 56vw, 1220px);
  transition: padding-right 0.24s ease, opacity 0.24s ease;
}
/* With the canvas open the chat sits over a darker backdrop, so the topbar
   fades into var(--bg) instead of var(--surface) and gets a light blur.
   The message fade itself is the shared base mask on .msgs (kept short). */
.chat-main.with-canvas .topbar {
  border-bottom-color: transparent;
  background: linear-gradient(
    to bottom,
    var(--bg) 0%,
    color-mix(in srgb, var(--bg) 60%, transparent) 66%,
    transparent 100%
  );
  backdrop-filter: blur(3px);
}
.canvas-scrim {
  display: none;
  position: absolute;
  inset: 0;
  pointer-events: none;
  z-index: 10;
  background: color-mix(in srgb, var(--bg) 60%, transparent);
  animation: canvas-scrim-in 0.28s ease-out both;
}
.canvas-column {
  position: absolute;
  z-index: 20;
  top: clamp(12px, 1.3vw, 24px);
  right: clamp(12px, 1.2vw, 22px);
  bottom: clamp(12px, 1.2vw, 22px);
  width: clamp(620px, 54vw, 1180px);
  max-width: calc(100% - 400px);
  min-width: 0;
  height: auto;
  animation: canvas-pop-in 0.34s cubic-bezier(0.16, 1, 0.3, 1) both;
  transform-origin: top right;
}
@keyframes canvas-pop-in {
  from { opacity: 0; transform: translate3d(24px, -10px, 0) scale(0.975); }
  to   { opacity: 1; transform: translate3d(0, 0, 0) scale(1); }
}
@keyframes canvas-scrim-in {
  from { opacity: 0; }
  to   { opacity: 1; }
}
@media (min-width: 1680px) {
  .chat-main.with-canvas .chat-column {
    padding-right: clamp(800px, 58vw, 1380px);
  }
  .canvas-column {
    width: clamp(760px, 58vw, 1360px);
  }
}
@media (max-width: 1500px) {
  .chat-main.with-canvas .chat-column {
    padding-right: clamp(560px, 58vw, 920px);
  }
  .canvas-column {
    width: min(760px, 58vw);
    max-width: calc(100% - 340px);
  }
}
@media (max-width: 1180px) {
  .chat-main.with-canvas {
    padding: 0 12px 12px;
  }
  .chat-main.with-canvas::before {
    background: color-mix(in srgb, var(--bg) 66%, transparent);
  }
  .chat-main.with-canvas .chat-column {
    padding-right: 0;
    min-width: 0;
  }
  .canvas-scrim {
    display: block;
    pointer-events: none;
    background: color-mix(in srgb, var(--bg) 68%, transparent);
  }
  .canvas-column {
    position: absolute;
    inset: 54px 12px 12px;
    width: auto;
    max-width: none;
    min-width: 0;
    min-height: 0;
    height: auto;
    margin-top: 0;
  }
}
@media (max-width: 768px) {
  .chat-main.with-canvas {
    padding: 0;
  }
  
  /* Toggle visibility of chat/canvas column based on mobileCanvasView */
  .chat-main.with-canvas.show-canvas .chat-column {
    display: none !important;
  }
  .chat-main.with-canvas.show-chat .canvas-column {
    display: none !important;
  }
  
  .canvas-scrim {
    display: none !important;
  }
  
  .canvas-column {
    position: absolute;
    inset: 0 !important;
    width: 100% !important;
    max-width: none !important;
    min-width: 0 !important;
    height: 100% !important;
    margin: 0 !important;
    border-radius: 0 !important;
    animation: fade-in 0.2s ease-out both !important;
  }
}

.mobile-canvas-toggle {
  display: none;
}
@media (max-width: 768px) {
  .mobile-canvas-toggle {
    display: flex;
    align-items: center;
    gap: 5px;
    padding: 0 10px;
    height: 32px;
    width: auto;
    font-size: 11px;
    font-weight: 600;
    color: var(--accent);
    border-color: rgba(155, 135, 255, 0.35);
    white-space: nowrap;
    border-radius: var(--r-sm);
    flex-shrink: 0;
  }
  .mobile-canvas-toggle:hover {
    background: var(--accent-soft);
  }
  .mobile-canvas-toggle .btn-text {
    display: inline;
  }
}

/* Incognito Global State */
.chat-view.is-incognito {
  background: 
    radial-gradient(circle at top, rgba(155, 135, 255, 0.08) 0%, transparent 60%),
    color-mix(in srgb, var(--surface-2) 20%, #08080a 80%);
}
:root.light .chat-view.is-incognito {
  background: color-mix(in srgb, var(--bg) 95%, rgba(155, 135, 255, 0.5) 5%);
}

/* Keep the soft bottom fade in incognito too — just tint it purple. A solid
   background here would bring back the hard header divider we removed. */
.chat-view.is-incognito .topbar {
  background: linear-gradient(
    to bottom,
    color-mix(in srgb, var(--surface) 82%, rgba(155,135,255,0.16)) 0%,
    color-mix(in srgb, var(--surface) 50%, transparent) 68%,
    transparent 100%
  );
}
:root.light .chat-view.is-incognito .topbar {
  background: linear-gradient(
    to bottom,
    color-mix(in srgb, var(--bg) 88%, rgba(155,135,255,0.18)) 0%,
    color-mix(in srgb, var(--bg) 52%, transparent) 68%,
    transparent 100%
  );
}

.incognito-banner {
  display: flex;
  align-items: center;
  justify-content: center;
  gap: 8px;
  background: color-mix(in srgb, var(--bg) 20%, rgba(155,135,255,0.12));
  color: var(--accent);
  padding: 8px 16px;
  font-size: 11.5px;
  font-weight: 600;
  letter-spacing: 0.02em;
  border-bottom: 1px solid rgba(155,135,255,0.25);
  box-shadow: inset 0 2px 10px rgba(155,135,255,0.05);
  flex-shrink: 0;
}
.incognito-banner svg { width: 13px; height: 13px; }

/* Topbar — soft bottom fade instead of a hard divider line, in every mode.
   The chat dissolves upward into the header rather than being cut by a border. */
.topbar {
  display: flex; align-items: center; gap: 10px;
  padding: 11px calc(20px + env(safe-area-inset-right, 0px)) 11px calc(20px + env(safe-area-inset-left, 0px));
  border-bottom: 1px solid transparent;
  background: linear-gradient(
    to bottom,
    var(--surface) 0%,
    color-mix(in srgb, var(--surface) 58%, transparent) 68%,
    transparent 100%
  );
  flex-shrink: 0;
}
.sidebar-toggle {
  margin-right: 4px;
}
.topbar-copy {
  display: flex;
  flex-direction: column;
  gap: 2px;
}
.topbar-kicker {
  font-size: 10px;
  text-transform: uppercase;
  letter-spacing: 0.1em;
  color: var(--text-3);
}
.topbar-title {
  font-size: 14px;
  font-weight: 600;
  color: var(--text);
}
.topbar-actions { margin-left: auto; display: flex; gap: 6px; align-items: center; flex-shrink: 0; }

/* Agent project header */
.agent-name-badge {
  color: var(--accent);
  font-weight: 600;
}
.topbar-sep { margin: 0 4px; color: var(--text-3); }
.agent-edit-btn {
  display: flex; align-items: center; gap: 4px;
  background: var(--accent-soft);
  border: 1px solid rgba(155,135,255,0.22);
  color: var(--accent);
  padding: 4px 10px;
  border-radius: var(--r-sm);
  font-size: 12px; font-weight: 500;
  cursor: pointer; font-family: inherit;
  transition: all 0.15s;
}
.agent-edit-btn:hover {
  background: rgba(155,135,255,0.2);
  border-color: rgba(155,135,255,0.4);
}
.agent-edit-btn svg { width: 12px; height: 12px; }

/* Ensure the ModelSelector pill in the topbar can shrink on mobile */
.topbar :global(.selector-shell) {
  min-width: 0;
  flex-shrink: 1;
}
@media (max-width: 768px) {
  .topbar :global(.model-pill) {
    max-width: min(160px, 36vw);
  }
  .topbar :global(.pill-model) {
    max-width: 100%;
  }
}
.icon-btn {
  width: 32px; height: 32px; background: transparent;
  border: 1px solid var(--border); color: var(--text-3);
  border-radius: var(--r-sm); cursor: pointer;
  display: flex; align-items: center; justify-content: center;
  transition: all 0.18s ease;
}
.icon-btn:hover {
  background: var(--surface-2); color: var(--text);
  border-color: rgba(155,135,255,0.3);
  transform: translateY(-1px);
}
.icon-btn svg { width: 14px; height: 14px; }

.incognito-btn {
  position: relative;
  overflow: hidden;
}

.incognito-btn.active {
  background: rgba(155,135,255,0.15);
  border-color: rgba(155,135,255,0.4);
  color: var(--accent);
  animation: glow-pulse 2s infinite;
}
.incognito-btn.active svg {
  filter: drop-shadow(0 0 6px rgba(155,135,255,0.6));
}

/* Incognito watermark in empty state */
.incognito-watermark {
  position: absolute;
  top: 50%; left: 50%;
  transform: translate(-50%, -50%);
  font-size: 160px;
  color: var(--text-3);
  opacity: 0.03;
  pointer-events: none;
  z-index: 0;
}
:root.light .incognito-watermark { opacity: 0.05; }

@media (max-width: 720px) {
  .topbar-copy { display: none; }
  .msg-wrap { padding: 8px 16px; gap: 10px; }
  .msgs { padding: 20px 0; }
}

@media (max-width: 480px) {
  .topbar { padding: 9px 12px; }
}

/* Messages */
.msgs {
  flex: 1; overflow-y: auto;
  padding: 32px 0;
  display: flex; flex-direction: column;
  /* Gentle top fade so messages dissolve into the header (both modes).
     Short on purpose — just enough to kill the hard seam. */
  -webkit-mask-image: linear-gradient(
    to bottom,
    transparent 0,
    color-mix(in srgb, #000 35%, transparent) 14px,
    #000 46px
  );
  mask-image: linear-gradient(
    to bottom,
    transparent 0,
    color-mix(in srgb, #000 35%, transparent) 14px,
    #000 46px
  );
}

.msg-wrap {
  display: flex; gap: 16px;
  padding: 8px 40px;
  max-width: 920px; width: 100%; align-self: center;
  animation: msg-enter 0.35s ease-out both;
}
.msg-wrap.user { flex-direction: row-reverse; }

.msg-ava {
  width: 28px; height: 28px; border-radius: 50%;
  flex-shrink: 0; margin-top: 2px;
  display: flex; align-items: center; justify-content: center;
  font-size: 12px;
  transition: transform 0.2s ease;
}
.msg-wrap:hover .msg-ava { transform: scale(1.05); }
.msg-ava.ai {
  background: linear-gradient(135deg, rgba(155,135,255,0.28), rgba(167,139,250,0.15));
  border: 1px solid rgba(155,135,255,0.35); color: var(--accent);
  box-shadow: 0 2px 8px rgba(155,135,255,0.12);
}
.msg-ava.hu {
  background: var(--surface-3); border: 1px solid var(--border-2);
  color: var(--text-2); font-weight: 600;
}

.msg-body { flex: 1; min-width: 0; }
.msg-meta {
  font-size: 11px; color: var(--text-3); margin-bottom: 6px;
  letter-spacing: 0.01em;
}
.msg-wrap.user .msg-meta { text-align: right; }

/* Typing indicator */
.typing-indicator-wrap {
  animation: fade-in 0.3s ease;
}
.typing-indicator {
  display: inline-flex; align-items: center; gap: 4px;
  padding: 10px 16px; border-radius: 12px;
  background: var(--surface-2); border: 1px solid var(--border);
}
.typing-dot {
  width: 7px; height: 7px; border-radius: 50%;
  background: var(--accent);
  animation: typing-bounce 1.4s ease-in-out infinite;
}
.typing-dot:nth-child(2) { animation-delay: 0.16s; }
.typing-dot:nth-child(3) { animation-delay: 0.32s; }

/* Compaction — transient "compacting…" affordance (replaces the dots). */
.compacting-note {
  display: inline-flex; align-items: center; gap: 9px;
  padding: 9px 15px; border-radius: 12px;
  background: var(--surface-2); border: 1px solid var(--border);
  font-size: 12.5px; color: var(--text-2); font-style: italic;
}
.compacting-spinner {
  width: 12px; height: 12px; border-radius: 50%; flex-shrink: 0;
  border: 2px solid var(--border); border-top-color: var(--accent);
  animation: compacting-spin 0.7s linear infinite;
}
@keyframes compacting-spin { to { transform: rotate(360deg); } }

/* Compaction marker — distinct, overlaid on the background (NOT a chat bubble). */
.compaction-marker {
  display: flex; align-items: center; gap: 10px;
  margin: 16px 6px; user-select: none;
}
.compaction-rule {
  flex: 1; height: 1px;
  background: linear-gradient(to right, transparent, var(--border) 40%, var(--border) 60%, transparent);
}
.compaction-text {
  font-size: 11px; font-weight: 600; letter-spacing: 0.05em;
  text-transform: uppercase; white-space: nowrap;
  color: var(--text-3);
}

/* Attachment chips */
.att-row { display: flex; flex-wrap: wrap; gap: 5px; margin-bottom: 6px; }
.msg-wrap.user .att-row { justify-content: flex-end; }

.att-chip {
  display: inline-flex; align-items: center; gap: 6px;
  padding: 5px 12px; border-radius: 20px;
  font-size: 12.5px; font-weight: 500; cursor: pointer;
  background: transparent; font-family: inherit;
  transition: all 0.2s cubic-bezier(0.4, 0, 0.2, 1);
  border: 1.5px solid transparent;
  box-shadow: 0 2px 8px rgba(0,0,0,0.15);
}
.att-chip:hover { filter: brightness(1.15); transform: translateY(-2px); }
.chip-green  { background: rgba(74,222,128,0.08);  border-color: rgba(74,222,128,0.25);  color: var(--green);  }
.chip-yellow { background: rgba(251,191,36,0.08);  border-color: rgba(251,191,36,0.25);  color: var(--yellow); }
.chip-blue   { background: rgba(96,165,250,0.08);  border-color: rgba(96,165,250,0.25);  color: var(--blue);   }
.chip-red    { background: rgba(248,113,113,0.08); border-color: rgba(248,113,113,0.25); color: var(--red);    }
.chip-accent { background: rgba(155,135,255,0.08); border-color: rgba(155,135,255,0.25); color: var(--accent); }
.chip-dim    { background: rgba(255,255,255,0.04); border-color: rgba(255,255,255,0.1);  color: var(--text-2); }

.att-name-txt {
  max-width: 140px;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.dl-icon {
  width: 10px; height: 10px;
  margin-left: 2px;
  opacity: 0.6;
  transition: opacity 0.2s;
}
.att-chip:hover .dl-icon { opacity: 1; }

/* Artifact Cards (Model Outputs) */
.side-artifacts {
  margin-top: 10px;
  display: grid;
  grid-template-columns: repeat(auto-fill, minmax(220px, 1fr));
  gap: 12px;
}

.canvas-artifact-card {
  width: min(420px, 100%);
  margin-top: 10px;
  display: flex;
  align-items: center;
  gap: 12px;
  padding: 12px 13px;
  border: 1px solid rgba(155, 135, 255, 0.28);
  border-radius: 8px;
  background:
    linear-gradient(135deg, rgba(41, 51, 118, 0.92), rgba(72, 51, 132, 0.78)),
    var(--surface-2);
  color: #f4f2ff;
  cursor: pointer;
  font: inherit;
  text-align: left;
  box-shadow: 0 10px 28px rgba(0, 0, 0, 0.24);
  transition: transform 0.18s ease, border-color 0.18s ease, box-shadow 0.18s ease;
}
.canvas-artifact-card:hover {
  transform: translateY(-2px);
  border-color: rgba(185, 172, 255, 0.56);
  box-shadow: 0 14px 34px rgba(0, 0, 0, 0.32), 0 0 22px rgba(155, 135, 255, 0.13);
}
.canvas-art-icon {
  width: 30px;
  height: 30px;
  display: grid;
  place-items: center;
  border-radius: 7px;
  background: rgba(255, 255, 255, 0.12);
  color: #d9d2ff;
  flex-shrink: 0;
}
.canvas-art-icon svg {
  width: 15px;
  height: 15px;
}
.canvas-art-body {
  display: flex;
  flex-direction: column;
  min-width: 0;
  flex: 1;
}
.canvas-art-name {
  font-size: 13px;
  font-weight: 700;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.canvas-art-meta {
  margin-top: 3px;
  font-size: 10px;
  color: rgba(244, 242, 255, 0.68);
  letter-spacing: 0.05em;
}
.canvas-art-open {
  padding: 5px 9px;
  border-radius: 999px;
  background: rgba(255, 255, 255, 0.16);
  color: #fff;
  font-size: 11px;
  font-weight: 700;
  flex-shrink: 0;
}

.artifact-card {
  display: flex;
  align-items: center;
  gap: 12px;
  padding: 12px;
  background: var(--surface-2);
  border: 1px solid var(--border);
  border-radius: 12px;
  cursor: pointer;
  transition: all 0.25s cubic-bezier(0.4, 0, 0.2, 1);
  text-align: left;
  font-family: inherit;
  position: relative;
  overflow: hidden;
}

.artifact-card::before {
  content: '';
  position: absolute;
  inset: 0;
  background: radial-gradient(circle at top right, rgba(155,135,255,0.08), transparent 70%);
  opacity: 0;
  transition: opacity 0.3s;
}

.artifact-card:hover {
  border-color: rgba(155,135,255,0.4);
  transform: translateY(-3px) scale(1.01);
  box-shadow: 0 8px 24px rgba(0,0,0,0.25), 0 0 20px rgba(155,135,255,0.1);
  background: var(--surface-3);
}

.artifact-card:hover::before {
  opacity: 1;
}

.art-icon {
  width: 40px;
  height: 40px;
  background: rgba(155,135,255,0.12);
  border-radius: 10px;
  display: flex;
  align-items: center;
  justify-content: center;
  font-size: 20px;
  flex-shrink: 0;
  border: 1px solid rgba(155,135,255,0.2);
  transition: transform 0.3s;
}

.artifact-card:hover .art-icon {
  transform: scale(1.1) rotate(5deg);
  background: rgba(155,135,255,0.2);
}

.art-body { flex: 1; min-width: 0; }

.art-name {
  font-size: 13.5px;
  font-weight: 600;
  color: var(--text);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  margin-bottom: 2px;
}

.art-meta {
  font-size: 10px;
  text-transform: uppercase;
  letter-spacing: 0.05em;
  color: var(--text-3);
  font-weight: 700;
}

.art-dl {
  width: 32px;
  height: 32px;
  display: flex;
  align-items: center;
  justify-content: center;
  color: var(--text-3);
  opacity: 0.4;
  transition: all 0.2s;
}
.art-dl svg { width: 14px; height: 14px; }
.artifact-card:hover .art-dl { opacity: 1; color: var(--accent); transform: scale(1.1); }

/* History Header */
.history-wrap { position: relative; }
.history-trigger { position: relative; }
.hist-badge {
  position: absolute;
  top: -4px; right: -4px;
  background: var(--accent);
  color: #fff;
  font-size: 9px;
  font-weight: 800;
  padding: 1px 4px;
  border-radius: 6px;
  box-shadow: 0 0 10px rgba(155,135,255,0.5);
  border: 1px solid var(--surface);
}

.history-dropdown {
  position: absolute;
  top: recalc(100% + 8px); right: 0;
  width: 280px;
  background: var(--surface);
  border: 1px solid var(--border);
  border-radius: var(--r-sm);
  box-shadow: 0 12px 40px rgba(0,0,0,0.5);
  z-index: 1000;
  display: flex; flex-direction: column;
  animation: slide-up 0.2s ease-out;
}

.hist-header {
  padding: 10px 12px;
  font-size: 11px;
  text-transform: uppercase;
  font-weight: 800;
  color: var(--text-3);
  border-bottom: 1px solid var(--border);
  letter-spacing: 0.08em;
}

.hist-list {
  max-height: 300px;
  overflow-y: auto;
  padding: 6px;
}

.hist-item {
  width: 100%;
  display: flex;
  align-items: center;
  gap: 10px;
  padding: 8px 10px;
  background: transparent;
  border: none;
  border-radius: 8px;
  cursor: pointer;
  transition: all 0.15s;
  text-align: left;
  font-family: inherit;
}

.hist-item:hover {
  background: var(--surface-2);
}

.hist-icon { font-size: 16px; opacity: 0.8; }
.hist-name {
  font-size: 12.5px;
  color: var(--text-2);
  flex: 1;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

@keyframes slide-up {
  from { opacity: 0; transform: translateY(10px); }
  to { opacity: 1; transform: translateY(0); }
}

/* Tool calls */
.tool-row {
  display: flex; align-items: center; gap: 8px;
  background: var(--bg); border: 1px solid var(--border);
  border-radius: var(--r-sm); padding: 7px 12px; margin: 3px 0;
  font-size: 12px; font-family: var(--font-mono);
  transition: all 0.2s ease;
  animation: scale-pop 0.25s ease-out;
}
.tool-row:hover {
  border-color: var(--border-2);
  background: var(--surface);
}
.tool-row.awaiting {
  border-color: rgba(155,135,255,0.45);
  background: rgba(155,135,255,0.04);
  animation: glow-pulse 2s ease-in-out infinite;
}

.tool-approval { display: flex; gap: 5px; margin-left: auto; flex-shrink: 0; flex-wrap: wrap; }
.risk-warning { width: 100%; color: #ef4444; font-weight: bold; font-size: 0.85em; padding: 2px 0; }
.btn-allow, .btn-deny {
  padding: 4px 12px; border-radius: 6px;
  font-size: 11px; font-weight: 600; cursor: pointer;
  font-family: inherit; border: 1px solid; transition: all 0.15s;
}
.btn-allow {
  background: rgba(74,222,128,0.1); border-color: rgba(74,222,128,0.35);
  color: var(--green);
}
.btn-allow:hover { background: rgba(74,222,128,0.2); transform: translateY(-1px); }
.btn-deny {
  background: rgba(248,113,113,0.1); border-color: rgba(248,113,113,0.3);
  color: var(--red);
}
.btn-deny:hover { background: rgba(248,113,113,0.2); transform: translateY(-1px); }
.tool-name { color: #a78bfa; font-weight: 600; }
.tool-args { color: var(--text-3); flex: 1; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.tool-ok   { color: var(--green); font-size: 11px; margin-left: auto; white-space: nowrap; }
:global(.md-hr) {
  border: none;
  border-top: 1px solid var(--border-2);
  margin: 16px 0;
}
/* Thinking block */
.think-block {
  margin-bottom: 5px;
  border: 1px solid rgba(155,135,255,0.2);
  border-radius: var(--r-sm);
  background: rgba(155,135,255,0.03);
  transition: all 0.3s;
}
.think-block.pulse {
  border-color: rgba(155,135,255,0.4);
  box-shadow: 0 0 12px rgba(155,135,255,0.1);
}
.think-toggle {
  display: flex; align-items: center; gap: 6px;
  width: 100%; padding: 7px 10px;
  background: transparent; border: none; cursor: pointer;
  color: var(--text-3); font-size: 11.5px; font-family: inherit;
  text-align: left; transition: color 0.15s;
}
.think-toggle:hover { color: var(--accent); }
.think-icon { color: var(--accent); font-size: 10px; }
.think-lbl { flex-shrink: 0; }
.think-spinner {
  width: 12px; height: 12px; border-radius: 50%;
  border: 2px solid rgba(155,135,255,0.2);
  border-top-color: var(--accent);
  animation: spin 0.8s linear infinite;
  margin-left: 4px;
}
.think-arr {
  width: 9px; height: 9px; margin-left: auto; flex-shrink: 0;
  transition: transform 0.2s ease;
  transform: rotate(-90deg);
}
.think-arr.open { transform: rotate(0deg); }
.think-content {
  padding: 8px 12px 10px;
  font-size: 12px; color: var(--text-3); line-height: 1.55;
  border-top: 1px solid rgba(155,135,255,0.12);
  font-style: italic;
  overflow: hidden;
}

/* Bubble */
.bubble {
  padding: 12px 16px; border-radius: 14px;
  line-height: 1.6; font-size: 14.5px;
  background: var(--surface-2); border: 1px solid var(--border);
  transition: border-color 0.2s;
  word-break: break-word;
  overflow-wrap: anywhere;
}
.msg-wrap:hover .bubble {
  border-color: var(--border-2);
}
.msg-wrap.user .bubble {
  background: linear-gradient(135deg, rgba(155,135,255,0.14), rgba(155,135,255,0.08));
  border-color: rgba(155,135,255,0.28);
}

/* Empty state */
.empty-chat {
  flex: 1; display: flex; flex-direction: column; align-items: center;
  justify-content: center; padding: 40px 24px; gap: 14px; text-align: center;
  position: relative;
}
.empty-glow {
  position: absolute;
  width: 200px; height: 200px;
  background: radial-gradient(circle, rgba(155,135,255,0.12) 0%, transparent 70%);
  border-radius: 50%;
  animation: breathe 4s ease-in-out infinite;
  pointer-events: none;
}
.empty-logo {
  width: 56px; height: 56px; border-radius: 16px;
  background: linear-gradient(135deg, var(--accent), #c4b5fd, #818cf8);
  display: flex; align-items: center; justify-content: center;
  font-size: 24px;
  box-shadow: 0 6px 32px rgba(155,135,255,0.3);
  margin-bottom: 6px;
  animation: breathe 3s ease-in-out infinite;
  position: relative;
  z-index: 1;
}
.empty-h {
  font-size: 22px; font-weight: 800; letter-spacing: -0.03em;
  position: relative; z-index: 1;
}
.empty-sub {
  font-size: 13px; color: var(--text-3); max-width: 340px; line-height: 1.65;
  position: relative; z-index: 1;
}
.suggestion-chips {
  display: flex; flex-wrap: wrap; gap: 8px; margin-top: 8px;
  justify-content: center;
  pointer-events: all;
  position: relative; z-index: 1;
}
.suggestion-chip {
  padding: 8px 16px;
  border-radius: 20px;
  border: 1px solid var(--border-2);
  background: var(--surface);
  color: var(--text-2);
  font-size: 12.5px;
  font-weight: 500;
  cursor: pointer;
  font-family: inherit;
  transition: all 0.2s ease;
}
.suggestion-chip:hover {
  border-color: rgba(155,135,255,0.4);
  color: var(--accent);
  background: var(--accent-soft);
  transform: translateY(-2px);
  box-shadow: 0 4px 12px rgba(155,135,255,0.1);
}

/* Inside bubble: code blocks rendered via @html */
:global(.bubble code) {
  font-family: var(--font-mono); font-size: 12.5px;
  background: rgba(255,255,255,0.06); padding: 1px 5px; border-radius: 4px;
}
:global(.bubble pre) {
  font-family: var(--font-mono); font-size: 12px; line-height: 1.6;
  background: var(--bg); border: 1px solid var(--border);
  border-radius: var(--r-sm); padding: 10px 13px; margin-top: 8px;
  overflow-x: auto; white-space: pre;
}
.msg-wrap :global(pre) {
  background: var(--bg); border: 1px solid var(--border);
  border-radius: 0 0 var(--r-sm) var(--r-sm);
  padding: 12px; font-family: var(--font-mono); font-size: 12.5px;
  overflow-x: auto; margin-top: 0; line-height: 1.5;
}
.msg-wrap :global(.pre-lang) {
  background: var(--surface); border: 1px solid var(--border); border-bottom: none;
  border-radius: var(--r-sm) var(--r-sm) 0 0;
  padding: 4px 8px 4px 12px; font-size: 11px; font-family: var(--font-mono); color: var(--text-3);
  text-transform: uppercase; font-weight: 600; letter-spacing: 0.05em;
  margin-top: 10px;
  width: 100%; border-bottom: 1px solid var(--border);
  display: flex; align-items: center; justify-content: space-between; gap: 8px;
}
.msg-wrap :global(.code-copy) {
  display: inline-flex; align-items: center; gap: 5px;
  background: transparent; border: 1px solid var(--border); border-radius: 6px;
  padding: 2px 8px; cursor: pointer; color: var(--text-3);
  font-family: var(--font-mono); font-size: 10px; font-weight: 600;
  text-transform: none; letter-spacing: 0; line-height: 1.4;
  transition: color .12s ease, border-color .12s ease, background .12s ease;
}
.msg-wrap :global(.code-copy:hover) {
  color: var(--text); border-color: var(--accent); background: rgba(155,135,255,0.08);
}
.msg-wrap :global(.code-copy.copied) {
  color: var(--accent); border-color: var(--accent);
}
.msg-wrap :global(.code-copy svg) { flex-shrink: 0; }
.msg-wrap :global(code) {
  background: rgba(155,135,255,0.1); color: var(--accent);
  padding: 2px 5px; border-radius: 4px; font-family: var(--font-mono); font-size: 0.88em;
}
.msg-wrap :global(pre code) {
  background: transparent; color: var(--text-2); padding: 0; border-radius: 0;
}
.msg-wrap :global(ul), .msg-wrap :global(ol) {
  padding-left: 24px; margin: 4px 0;
}
.msg-wrap :global(li) {
  margin-bottom: 3px; line-height: 1.55;
}
.msg-wrap :global(blockquote) {
  border-left: 3px solid rgba(155,135,255,0.4);
  padding-left: 12px; margin: 6px 0;
  color: var(--text-3); font-style: italic;
}
.msg-wrap :global(h1), .msg-wrap :global(h2), .msg-wrap :global(h3) {
  margin: 10px 0 5px; color: var(--text); font-weight: 600;
}
.msg-wrap :global(h1) { font-size: 1.25em; }
.msg-wrap :global(h2) { font-size: 1.15em; }
.msg-wrap :global(h3) { font-size: 1.05em; }

/* Tables */
.msg-wrap :global(.table-wrap) {
  overflow-x: auto;
  margin: 8px 0;
  border-radius: var(--r-sm);
  border: 1px solid var(--border);
}
.msg-wrap :global(table) {
  width: 100%;
  border-collapse: collapse;
  font-size: 13px;
}
.msg-wrap :global(th), .msg-wrap :global(td) {
  padding: 8px 12px;
  border: 1px solid var(--border);
  text-align: left;
}
.msg-wrap :global(th) {
  background: var(--surface);
  font-weight: 600;
  color: var(--text-2);
}
.msg-wrap :global(tr:nth-child(even)) {
  background: rgba(0, 0, 0, 0.02);
}
.msg-wrap.assistant :global(tr:nth-child(even)) {
  background: rgba(255, 255, 255, 0.02);
}
.msg-wrap :global(a) { color: var(--accent); text-decoration: none; }
.msg-wrap :global(a:hover) { text-decoration: underline; }
</style>
