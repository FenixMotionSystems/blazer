<script lang="ts" module>
  // Última clave de saludo mostrada en la portada (evita repetir al volver a un chat vacío).
  let lastGreetingKey: string | null = null;
</script>

<script lang="ts">
  import Icon from '$lib/components/ui/Icon.svelte';
  import type { IconName } from '$lib/components/ui/Icon.svelte';
  import { tick, untrack } from 'svelte';
  import { slide } from 'svelte/transition';
  import { copyFor } from '$lib/i18n';
  import { pickGreeting, type Greeting } from '$lib/greetings';
  import { startersFor } from '$lib/agentStarters';
  import { sessionCost, refreshSessionCost } from '$lib/stores/sessionCost.svelte';
  import { formatSessionCost, describeSessionCost } from '$lib/sessionCost';
  import { auth } from '$lib/stores/auth.svelte';
  import { isPlaceholderSessionTitle } from '$lib/sessionTitle';
  import { app, ensureCanvasState, requestChatSearchFocus, awaitingUserGate, confirmModal } from '$lib/stores/app.svelte';
  import { askToSaveTemporaryChat } from '$lib/saveTemporaryChat';
  import { ws, connectWs, disconnectWs, approveTool, rejectTool, sendRuntimeContext, stopGeneration, toggleIncognitoSessionPersistence } from '$lib/stores/ws.svelte';
  import { conn, isServerMode as isServerConnectionMode, probeServer, serverAssetUrl, effectiveServerUrl, fetchLocalSlotQueue } from '$lib/stores/connection.svelte';
  import 'katex/dist/katex.min.css';
  import ChatPane            from './ChatPane.svelte';
  import { createSessionController } from '$lib/chat/sessionController.svelte';
  import ModelSelector       from '$lib/components/ModelSelector.svelte';
  import { design } from '$lib/stores/design.svelte';
  import MarqueeText         from '$lib/components/ui/MarqueeText.svelte';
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

  const session = createSessionController();

  // The session's spend, from the server's ledger: fetched when a session is
  // opened and again whenever a reply finishes (that is when calls are added).
  let wasGenerating = false;
  $effect(() => {
    const id = app.incognito ? '' : (app.activeChatId ?? '');
    const generating = app.isGenerating;
    if (id !== sessionCost.id || (wasGenerating && !generating)) void refreshSessionCost(id);
    wasGenerating = generating;
  });
  const costText = $derived(sessionCost.id === (app.activeChatId ?? '') ? formatSessionCost(sessionCost.cost) : '');
  const costTip = $derived(describeSessionCost(sessionCost.cost));

  // A turn queued for the local model is NOT working: it is waiting for one of
  // llama-server's slots. While a reply is being written, ask the server who
  // is queued (it is one cheap GET) so the indicator can say so instead of the
  // typing dots. Nothing polls when no turn is running.
  $effect(() => {
    const generating = app.isGenerating;
    const id = app.activeChatId ?? '';
    if (!generating || !id) {
      if (app.queuedSessions.size > 0) app.queuedSessions = new Set();
      return;
    }
    let cancelled = false;
    const tick = async () => {
      if (cancelled) return;
      const queued = await fetchLocalSlotQueue();
      if (cancelled) return;
      if (queued) {
        const same =
          queued.size === app.queuedSessions.size &&
          [...queued].every((id) => app.queuedSessions.has(id));
        // Only touch the store when it changed: a fresh Set every 3 s
        // re-rendered the header for nothing.
        if (!same) app.queuedSessions = queued;
      }
      setTimeout(tick, 3000);
    };
    void tick();
    return () => {
      cancelled = true;
    };
  });

  const isQueued = $derived(
    !!app.activeChatId && app.queuedSessions.has(app.activeChatId)
  );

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
  const CHIP_ICON: Record<string, IconName> = {
    img: 'image', pdf: 'file', aud: 'mic', doc: 'note',
    xls: 'chart', ppt: 'slides', code: 'code', md: 'file',
  };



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



  const copy = $derived(copyFor(app.locale));
  const isActiveCompacting = $derived(
    !!app.activeChatId && app.compactingSessions.has(app.activeChatId)
  );
  // Saludo de la portada: se elige uno nuevo cada vez que aparece (chat vacío nuevo)
  // y queda fijo mientras sigue a la vista.
  let greeting = $state<Greeting | null>(null);
  let greetingWasEmpty = false;
  let greetingChatId: string | null = null;
  $effect(() => {
    const empty = app.messages.length === 0;
    const chatId = app.activeChatId;
    if (!empty) {
      greetingWasEmpty = false;
      return;
    }
    if (!greetingWasEmpty || chatId !== greetingChatId) {
      untrack(() => {
        greeting = pickGreeting(app.locale, auth.username || null, new Date().getHours(), lastGreetingKey);
        lastGreetingKey = greeting.key;
      });
    }
    greetingWasEmpty = true;
    greetingChatId = chatId;
  });

  const activeSessionTitle = $derived.by((): string => {
    if (app.incognito) return copy.temporaryConversation;
    const title = app.chatSessions.find(s => s.id === app.activeChatId)?.title;
    // The server's placeholder is English; show the one in the user's language.
    return title && !isPlaceholderSessionTitle(title) ? title : copy.newConversation;
  });
  // Measured height of the floating topbar; the message list and the
  // incognito banner use it to start below the header.
  let topbarH = $state(56);

  // Active project (agentes)
  const activeProject = $derived(
    app.activeProjectSlug ? app.projects.find(p => p.slug === app.activeProjectSlug) ?? null : null
  );

  // Conversation starters: the agent's own example sentences, as buttons under
  // the greeting while the chat is empty (design P14). The agent is the one the
  // next turn will run with — the picker's choice, or the project's first agent,
  // which is the one the topbar names.
  const starters = $derived(
    app.messages.length === 0 ? startersFor(activeProject, app.pendingAgentSlug) : []
  );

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
    // Immersive mode belongs to the document being read, not to the app.
    // Left set, the next canvas to arrive — a game, a chart, anything — would
    // open full-screen over the conversation, which reads as a bug.
    canvas.expanded = false;
  }


  function selectCanvas(id: string) {
    const canvas = ensureCanvasState();
    // Switching to a different artifact is a different document; the reading
    // mode chosen for the previous one does not carry over.
    if (canvas.activeCanvasId !== id) canvas.expanded = false;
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


  function onKeydown(e: KeyboardEvent) {
    if (e.key !== 'Escape') return;
    // Stopping a running generation keeps priority: it is the more urgent
    // thing Escape can mean, and the canvas is still there afterwards.
    if (app.isGenerating) {
      e.preventDefault();
      stopGeneration();
      return;
    }
    // Leave the immersive view. A view that covers everything and exits only
    // through a small button in its corner is a trap. It does NOT go on to
    // close the docked panel — Escape while typing should not take the canvas
    // away with it.
    if (app.canvas?.active && app.canvas.expanded) {
      e.preventDefault();
      app.canvas.expanded = false;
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
    <div class="chat-column" style="--topbar-h: {topbarH}px">
  <!-- Topbar -->
  <div class="topbar" bind:clientHeight={topbarH}>
    {#if !app.sidebarOpen}
      <button class="icon-btn sidebar-toggle" aria-label={copy.toggleSidebar} title={copy.toggleSidebar} onclick={() => app.sidebarOpen = true}>
        <svg viewBox="0 0 16 16" fill="currentColor">
          <path fill-rule="evenodd" d="M2 3.5a.5.5 0 0 1 .5-.5h11a.5.5 0 0 1 0 1h-11a.5.5 0 0 1-.5-.5zm0 4a.5.5 0 0 1 .5-.5h11a.5.5 0 0 1 0 1h-11a.5.5 0 0 1-.5-.5zm0 4a.5.5 0 0 1 .5-.5h11a.5.5 0 0 1 0 1h-11a.5.5 0 0 1-.5-.5z"/>
        </svg>
      </button>
    {/if}
    <div class="topbar-copy" class:shifted={!app.sidebarOpen}>
      {#if activeProject}
        <div class="topbar-title">
          {activeProject.name}
          <span class="topbar-sep">·</span>
          {#if activeProject.hasAgent}
            <span class="agent-name-badge">{activeProject.agentName ?? activeProject.name}</span>
            <span class="topbar-sep">·</span>
          {/if}
          {activeSessionTitle}
        </div>
      {:else}
        <!-- Keyed by conversation: opening another one paints its title at
             once; only a title arriving for this one is typed in. -->
        <div class="topbar-title">
          {#key app.activeChatId}<MarqueeText text={activeSessionTitle} typewriter />{/key}
        </div>
      {/if}
    </div>
    {#if design.modelPlacement === 'pill'}
      <ModelSelector tone="chat" />
    {/if}
    <div class="topbar-actions">
      {#if costText || isServerConnectionMode(conn.config)}
        <button
          class="session-cost"
          title={costTip ? `${copy.spendOpen}\n${costTip}` : copy.spendOpen}
          onclick={() => (app.modal = { type: 'cost' })}
        >{costText || copy.spendTitle}</button>
      {/if}
      {#if activeProject}
        <button class="agent-edit-btn" title={copy.adjustAgent} onclick={() => app.modal = { type: 'agentProject', slug: activeProject.slug }}>
          <svg viewBox="0 0 16 16" fill="currentColor">
            <path d="M9.405 1.05c-.413-1.4-2.397-1.4-2.81 0l-.1.34a1.464 1.464 0 0 1-2.105.872l-.31-.17c-1.283-.698-2.686.705-1.987 1.987l.169.311c.446.82.023 1.841-.872 2.105l-.34.1c-1.4.413-1.4 2.397 0 2.81l.34.1a1.464 1.464 0 0 1 .872 2.105l-.17.31c-.698 1.283.705 2.686 1.987 1.987l.311-.169a1.464 1.464 0 0 1 2.105.872l.1.34c.413 1.4 2.397 1.4 2.81 0l.1-.34a1.464 1.464 0 0 1 2.105-.872l.31.17c1.283.698 2.686-.705 1.987-1.987l-.169-.311a1.464 1.464 0 0 1 .872-2.105l.34-.1c1.4-.413 1.4-2.397 0-2.81l-.34-.1a1.464 1.464 0 0 1-.872-2.105l.17-.31c.698-1.283-.705-2.686-1.987-1.987l-.311.169a1.464 1.464 0 0 1-2.105-.872l-.1-.34zM8 10.93a2.929 2.929 0 1 1 0-5.858 2.929 2.929 0 0 1 0 5.858z"/>
          </svg>
          <span class="btn-text">{copy.adjust}</span>
        </button>
      {/if}
      {#if app.canvas?.active && app.mobileCanvasView === 'chat'}
        <button class="icon-btn mobile-canvas-toggle" onclick={() => app.mobileCanvasView = 'canvas'} title={copy.viewCanvas}>
          <svg viewBox="0 0 16 16" fill="currentColor" style="width:12px;height:12px;">
            <rect x="2" y="2" width="5" height="5" rx="1" />
            <rect x="9" y="2" width="5" height="5" rx="1" />
            <rect x="2" y="9" width="5" height="5" rx="1" />
            <rect x="9" y="9" width="5" height="5" rx="1" />
          </svg>
          <span class="btn-text">{copy.viewCanvas}</span>
        </button>
      {/if}
      {#if allAttachments.length > 0}
        <div class="history-wrap">
          <button 
            class="icon-btn history-trigger" 
            class:active={showFilesHistory}
            title={copy.sessionFiles}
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
              <div class="hist-header">{copy.sessionFiles}</div>
              <div class="hist-list">
                {#each allAttachments as att}
                  <button class="hist-item" onclick={() => clickAtt(att)}>
                    <span class="hist-icon"><Icon name={CHIP_ICON[att.type] ?? 'paperclip'} size={16} /></span>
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
          aria-pressed={app.incognito}
          aria-label={copy.incognito}
          title={app.incognito && !incognitoAvailable ? copy.saveConversation : copy.incognito}
          disabled={!incognitoAvailable && !app.incognito}
          onclick={() => {
            if (app.incognito && !incognitoAvailable) {
              askToSaveTemporaryChat({
                id: app.activeChatId,
                message: copy.saveConversationConfirm,
                confirmLabel: copy.saveConversationAccept,
                ask: confirmModal,
                save: (chatId) => {
                  app.incognito = false;
                  const activeSession = app.chatSessions.find(s => s.id === chatId);
                  if (activeSession) {
                    activeSession.ephemeral = false;
                  }
                  toggleIncognitoSessionPersistence(chatId);
                },
              });
            } else {
              app.incognito = !app.incognito;
            }
          }}
        >
          <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-dasharray="3 2.5"><circle cx="12" cy="12" r="8.5"/></svg>
        </button>
      {/if}
    </div>
  </div>

  {#if app.incognito && app.messages.length === 0}
    <div class="incognito-banner" transition:slide>
      <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-dasharray="3 2.5"><circle cx="12" cy="12" r="8.5"/></svg>
      <span>{copy.incognitoBanner}</span>
    </div>
  {/if}

  <ChatPane
    controller={session}
    compacting={isActiveCompacting}
    queued={isQueued}
    onapprove={approveTool}
    onreject={rejectTool}
    oncanvasopen={openCanvasFromChatMessage}
    centered={app.messages.length === 0}
    slashCommands
  >
    <div slot="header">
      {#if app.messages.length === 0}
        <div class="empty-chat">
          {#if app.incognito}
            <div class="incognito-watermark">
              <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="0.6" stroke-dasharray="3 2.5" width="160" height="160"><circle cx="12" cy="12" r="8.5"/></svg>
            </div>
          {/if}
        </div>
      {/if}
    </div>
    <div slot="hero">
      {#if greeting}
        {#key greeting.text}
          <h1 class="greeting">{greeting.text}</h1>
        {/key}
      {/if}
      {#if starters.length > 0}
        <div class="starters">
          {#each starters as starter (starter)}
            <!-- Pressing one is sending it: same call as the composer, so the
                 turn runs with the agent, its tools and its model. -->
            <button class="starter" onclick={() => session.send(starter)}>{starter}</button>
          {/each}
        </div>
      {/if}
    </div>
  </ChatPane>
    </div><!-- .chat-column -->

    {#if app.canvas?.active}
      <div class="canvas-scrim" class:expanded={app.canvas.expanded} aria-hidden="true"></div>
      <div class="canvas-column" class:expanded={app.canvas.expanded}>
        <CanvasPanel
          canvas={app.canvas}
          isStreaming={app.isGenerating && !awaitingUserGate()}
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
  position: relative;
  display: flex;
  flex-direction: column;
  flex: 1;
  min-width: 0;
  height: 100%;
  overflow: hidden;
}
.chat-main.with-canvas {
  --canvas-pad: clamp(660px, 56vw, 1220px);
}
.chat-main.with-canvas .chat-column {
  padding-right: var(--canvas-pad);
  transition: padding-right 0.24s ease, opacity 0.24s ease;
}
/* With the canvas open the chat sits over a darker backdrop, so the topbar
   fades into var(--bg) instead of var(--surface) and gets a light blur.
   The message fade itself is the shared base mask on .msgs (kept short).
   The blur+gradient live on a ::before instead of directly on .topbar:
   backdrop-filter on .topbar itself would create a new containing block
   for any position:fixed descendant (e.g. ModelSelector's overlay modal),
   trapping it inside the topbar's thin box instead of the viewport. */
.chat-main.with-canvas .topbar {
  border-bottom-color: transparent;
  background: transparent;
}
.chat-main.with-canvas .topbar::before {
  content: '';
  position: absolute;
  inset: 0;
  z-index: -1;
  pointer-events: none;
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
/* Immersive mode: the report takes the whole view.
   A long report is a document, and reading one in a side panel with the
   conversation competing beside it is the wrong shape. Everything below —
   the width clamps, the chat's padding-right, the responsive breakpoints —
   is about sharing the screen, so expanded overrides the lot from one place
   rather than being threaded through each rule. */
.canvas-column.expanded {
  inset: 0;
  width: auto;
  max-width: none;
  z-index: 40;
  animation: canvas-expand-in 0.26s cubic-bezier(0.16, 1, 0.3, 1) both;
  transform-origin: center;
}
.canvas-scrim.expanded {
  display: block;
  z-index: 39;
  background: var(--bg);
}
@keyframes canvas-expand-in {
  from { opacity: 0.6; transform: scale(0.985); }
  to   { opacity: 1; transform: scale(1); }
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
  .chat-main.with-canvas {
    --canvas-pad: clamp(800px, 58vw, 1380px);
  }
  .canvas-column {
    width: clamp(760px, 58vw, 1360px);
  }
}
@media (max-width: 1500px) {
  .chat-main.with-canvas {
    --canvas-pad: clamp(560px, 58vw, 920px);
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
  .chat-main.with-canvas {
    --canvas-pad: 0px;
  }
  .chat-main.with-canvas .chat-column {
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
    border-color: color-mix(in srgb, var(--accent) 35%, transparent);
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
    radial-gradient(circle at top, color-mix(in srgb, var(--accent) 8%, transparent) 0%, transparent 60%),
    color-mix(in srgb, var(--surface-2) 20%, #08080a 80%);
}
:root.light .chat-view.is-incognito {
  background: color-mix(in srgb, var(--bg) 95%, color-mix(in srgb, var(--accent) 50%, transparent) 5%);
}

/* Keep the soft bottom fade in incognito too — just tint it purple. A solid
   background here would bring back the hard header divider we removed. */
.chat-view.is-incognito .topbar::before {
  background: linear-gradient(
    to bottom,
    color-mix(in srgb, var(--surface) 82%, color-mix(in srgb, var(--accent) 16%, transparent)) 0%,
    color-mix(in srgb, var(--surface) 50%, transparent) 68%,
    transparent 100%
  );
}
:root.light .chat-view.is-incognito .topbar::before {
  background: linear-gradient(
    to bottom,
    color-mix(in srgb, var(--bg) 88%, color-mix(in srgb, var(--accent) 18%, transparent)) 0%,
    color-mix(in srgb, var(--bg) 52%, transparent) 68%,
    transparent 100%
  );
}

/* Overlays the list under the header; it never pushes the header down. */
.incognito-banner {
  position: absolute;
  top: var(--topbar-h, 56px);
  left: 0;
  right: var(--canvas-pad, 0px);
  z-index: 3;
  display: flex;
  align-items: center;
  justify-content: center;
  gap: 8px;
  background: color-mix(in srgb, var(--bg) 20%, color-mix(in srgb, var(--accent) 12%, transparent));
  color: var(--accent);
  padding: 8px 16px;
  font-size: 11.5px;
  font-weight: 600;
  letter-spacing: 0.02em;
  border-bottom: 1px solid color-mix(in srgb, var(--accent) 25%, transparent);
  box-shadow: inset 0 2px 10px color-mix(in srgb, var(--accent) 5%, transparent);
  flex-shrink: 0;
}
.incognito-banner svg { width: 13px; height: 13px; }

/* Topbar — soft bottom fade instead of a hard divider line, in every mode.
   The chat dissolves upward into the header rather than being cut by a border. */
/* Floating header: overlays the message list so text scrolls underneath it.
   It does not take up layout space, and the pane below pads itself by
   --topbar-h. Its right edge stops at the canvas padding when a canvas is open. */
.topbar {
  position: absolute;
  top: 0; left: 0;
  right: var(--canvas-pad, 0px);
  z-index: 4;
  display: flex; align-items: center; gap: 10px;
  padding: 12px calc(20px + env(safe-area-inset-right, 0px)) 12px calc(20px + env(safe-area-inset-left, 0px));
  pointer-events: none;
  transition: right 0.24s ease;
}
/* :global: the pill is ModelSelector's element, which a scoped `*` would not match. */
.topbar > :global(*) { pointer-events: auto; }
/* The blur lives on ::before, not on .topbar: backdrop-filter on .topbar
   would make it the containing block of the ModelSelector's fixed modal. */
.topbar::before {
  content: '';
  position: absolute;
  inset: 0 0 -36px 0;
  z-index: -1;
  pointer-events: none;
  background: linear-gradient(
    180deg,
    color-mix(in srgb, var(--bg) 72%, var(--accent) 4%) 0%,
    color-mix(in srgb, var(--bg) 40%, transparent) 55%,
    transparent 100%
  );
  -webkit-backdrop-filter: blur(14px) saturate(120%);
  backdrop-filter: blur(14px) saturate(120%);
  -webkit-mask-image: linear-gradient(180deg, #000 40%, transparent 100%);
  mask-image: linear-gradient(180deg, #000 40%, transparent 100%);
}
/* Messages start below the floating header, with a little air. */
.chat-column :global(.pane-msgs) {
  padding-top: calc(var(--topbar-h, 56px) + 16px);
}
/* On desktop the folded sidebar stays as a column of icons with its own
   unfold button, so this one would be a second copy of it. */
@media (min-width: 769px) {
  .sidebar-toggle { display: none; }
}
.sidebar-toggle {
  margin-right: 4px;
}
.topbar-copy {
  display: flex;
  flex-direction: column;
  gap: 2px;
  /* The title used to wrap onto a second line and shove the model pill up
     against the canvas edge. It gets the leftover room and an ellipsis. */
  min-width: 0;
  flex: 1 1 auto;
}
.topbar-title {
  font-size: 14px;
  font-weight: 500;
  color: var(--text-2);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.session-cost {
  font: inherit;
  font-size: 12px;
  color: var(--text-3);
  font-variant-numeric: tabular-nums;
  padding: 0 4px;
  background: none;
  border: none;
  cursor: pointer;
  white-space: nowrap;
}
.session-cost:hover { color: var(--text-1); }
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
  border: 1px solid color-mix(in srgb, var(--accent) 22%, transparent);
  color: var(--accent);
  padding: 4px 10px;
  border-radius: var(--r-sm);
  font-size: 12px; font-weight: 500;
  cursor: pointer; font-family: inherit;
  transition: all 0.15s;
}
.agent-edit-btn:hover {
  background: color-mix(in srgb, var(--accent) 20%, transparent);
  border-color: color-mix(in srgb, var(--accent) 40%, transparent);
}
.agent-edit-btn svg { width: 12px; height: 12px; }

/* Ensure the ModelSelector pill in the topbar can shrink on mobile */
.topbar :global(.selector-shell) {
  flex-shrink: 0;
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
  border-color: color-mix(in srgb, var(--accent) 30%, transparent);
  transform: translateY(-1px);
}
.icon-btn svg { width: 14px; height: 14px; }

.incognito-btn {
  position: relative;
  overflow: hidden;
}

.incognito-btn.active {
  background: color-mix(in srgb, var(--accent) 15%, transparent);
  border-color: color-mix(in srgb, var(--accent) 40%, transparent);
  color: var(--accent);
  animation: glow-pulse 2s infinite;
}
.incognito-btn.active svg {
  filter: drop-shadow(0 0 6px color-mix(in srgb, var(--accent) 60%, transparent));
}
.incognito-btn.active svg {
  animation: incognito-spin 12s linear infinite;
}
@keyframes incognito-spin {
  from { transform: rotate(0deg); }
  to { transform: rotate(360deg); }
}
@media (prefers-reduced-motion: reduce) {
  .incognito-btn.active svg { animation: none; }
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
  background: linear-gradient(135deg, color-mix(in srgb, var(--accent) 28%, transparent), rgba(167,139,250,0.15));
  border: 1px solid color-mix(in srgb, var(--accent) 35%, transparent); color: var(--accent);
  box-shadow: 0 2px 8px color-mix(in srgb, var(--accent) 12%, transparent);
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
.chip-accent { background: color-mix(in srgb, var(--accent) 8%, transparent); border-color: color-mix(in srgb, var(--accent) 25%, transparent); color: var(--accent); }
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
  border: 1px solid color-mix(in srgb, var(--accent) 28%, transparent);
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
  box-shadow: 0 14px 34px rgba(0, 0, 0, 0.32), 0 0 22px color-mix(in srgb, var(--accent) 13%, transparent);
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
  background: radial-gradient(circle at top right, color-mix(in srgb, var(--accent) 8%, transparent), transparent 70%);
  opacity: 0;
  transition: opacity 0.3s;
}

.artifact-card:hover {
  border-color: color-mix(in srgb, var(--accent) 40%, transparent);
  transform: translateY(-3px) scale(1.01);
  box-shadow: 0 8px 24px rgba(0,0,0,0.25), 0 0 20px color-mix(in srgb, var(--accent) 10%, transparent);
  background: var(--surface-3);
}

.artifact-card:hover::before {
  opacity: 1;
}

.art-icon {
  width: 40px;
  height: 40px;
  background: color-mix(in srgb, var(--accent) 12%, transparent);
  border-radius: 10px;
  display: flex;
  align-items: center;
  justify-content: center;
  font-size: 20px;
  flex-shrink: 0;
  border: 1px solid color-mix(in srgb, var(--accent) 20%, transparent);
  transition: transform 0.3s;
}

.artifact-card:hover .art-icon {
  transform: scale(1.1) rotate(5deg);
  background: color-mix(in srgb, var(--accent) 20%, transparent);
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
  box-shadow: 0 0 10px color-mix(in srgb, var(--accent) 50%, transparent);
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
  border-color: color-mix(in srgb, var(--accent) 45%, transparent);
  background: color-mix(in srgb, var(--accent) 4%, transparent);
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
.tool-name { color: var(--accent-light); font-weight: 600; }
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
  border: 1px solid color-mix(in srgb, var(--accent) 20%, transparent);
  border-radius: var(--r-sm);
  background: color-mix(in srgb, var(--accent) 3%, transparent);
  transition: all 0.3s;
}
.think-block.pulse {
  border-color: color-mix(in srgb, var(--accent) 40%, transparent);
  box-shadow: 0 0 12px color-mix(in srgb, var(--accent) 10%, transparent);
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
  border: 2px solid color-mix(in srgb, var(--accent) 20%, transparent);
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
  border-top: 1px solid color-mix(in srgb, var(--accent) 12%, transparent);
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
  background: linear-gradient(135deg, color-mix(in srgb, var(--accent) 14%, transparent), color-mix(in srgb, var(--accent) 8%, transparent));
  border-color: color-mix(in srgb, var(--accent) 28%, transparent);
}

/* Empty state */
.empty-chat {
  flex: 1; display: flex; flex-direction: column; align-items: center;
  justify-content: center; padding: 40px 24px; gap: 14px; text-align: center;
  position: relative;
  /* The halo is wider than a phone; clip it sideways so it never adds a
     horizontal scrollbar to the message list. */
  overflow-x: clip;
}
.greeting {
  position: relative; z-index: 1;
  margin: 0;
  font-size: 30px; font-weight: 600; letter-spacing: -0.03em;
  color: var(--text);
  text-wrap: balance;
  animation: portada-rise 0.4s ease both;
}
@keyframes portada-rise {
  from { opacity: 0; transform: translateY(8px); }
  to { opacity: 1; transform: none; }
}
@media (prefers-reduced-motion: reduce) {
  .greeting { animation: none; }
}

/* Conversation starters: the agent's own example sentences, as buttons under
   the greeting of an empty chat. Text, not art: they read as something you
   could have typed. */
.starters {
  position: relative; z-index: 1;
  display: flex; flex-wrap: wrap; justify-content: center;
  gap: 8px; margin-top: 22px;
  max-width: min(680px, 100%);
  animation: portada-rise 0.45s ease both;
}
.starter {
  font: inherit; font-size: 13.5px; line-height: 1.35;
  color: var(--text-2);
  background: var(--surface);
  border: 1px solid var(--border);
  border-radius: 999px;
  padding: 8px 14px;
  cursor: pointer; text-align: left;
  transition: border-color .12s ease, color .12s ease, background .12s ease;
}
.starter:hover {
  color: var(--text);
  border-color: color-mix(in srgb, var(--accent) 45%, var(--border));
  background: color-mix(in srgb, var(--accent) 8%, var(--surface));
}
.starter:focus-visible {
  outline: 2px solid color-mix(in srgb, var(--accent) 60%, transparent);
  outline-offset: 2px;
}
@media (prefers-reduced-motion: reduce) {
  .starters { animation: none; }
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
  color: var(--text); border-color: var(--accent); background: color-mix(in srgb, var(--accent) 8%, transparent);
}
.msg-wrap :global(.code-copy.copied) {
  color: var(--accent); border-color: var(--accent);
}
.msg-wrap :global(.code-copy svg) { flex-shrink: 0; }
.msg-wrap :global(code) {
  background: color-mix(in srgb, var(--accent) 10%, transparent); color: var(--accent);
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
  border-left: 3px solid color-mix(in srgb, var(--accent) 40%, transparent);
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
