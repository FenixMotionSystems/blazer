<script lang="ts">
  // Following a session that runs on the person's computer (design 2026-11-12,
  // points 5 and 6). The work stays on that computer; this is the same chat
  // pane as ever, reading the frames its watch socket sends.
  import MarqueeText from '$lib/components/ui/MarqueeText.svelte';
  import Dropdown from '$lib/components/ui/Dropdown.svelte';
  import ChatPane from './chat/ChatPane.svelte';
  import AgentQuestion from './chat/AgentQuestion.svelte';
  import { copyFor } from '$lib/i18n';
  import { untrack } from 'svelte';
  import { app, closeRemoteSession } from '$lib/stores/app.svelte';
  import {
    answerRemoteQuestion,
    approveRemoteTool,
    rejectRemoteTool,
    remoteWatch,
    sendRemoteMessage,
    setRemotePermissionMode,
    stopRemoteSession,
    unwatchRemoteSession,
    watchRemoteSession,
  } from '$lib/stores/remote.svelte';
  import { REMOTE_MODES, modeLabelKey, type RemoteMode } from '$lib/remote/watch';
  import { remoteStateDotClass, remoteStateLabelKey } from '$lib/remote/sessions';
  import type { ChatController } from '$lib/chat/types';

  const copy = $derived(copyFor(app.locale));
  const id = $derived(app.activeRemoteId ?? '');
  const view = $derived(id ? remoteWatch.views[id] : undefined);
  const presence = $derived({ connected: view?.connected ?? false, state: view?.state ?? 'idle' });

  // One socket per session followed, closed when the pane goes away. The body
  // is untracked on purpose: the subscription depends on which session is open
  // and on nothing else — a frame landing in the store must not re-subscribe.
  $effect(() => {
    const sid = app.activeRemoteId;
    if (!sid) return;
    untrack(() => watchRemoteSession(sid));
    return () => unwatchRemoteSession(sid);
  });

  const controller: ChatController = {
    get messages() { return view?.messages ?? []; },
    // The owner says what it is doing; `working` is the only state that has a
    // turn in flight.
    get status() { return view?.state === 'working' ? 'running' : 'idle'; },
    mode: 'interactive',
    get canSend() { return Boolean(view?.connected); },
    get pendingQuestion() { return view?.question?.text ?? null; },
    send(text, attachments, opts) {
      // The composer keeps what did not leave — a file while the session works
      // — so the answer travels back to the box it came from.
      return id ? sendRemoteMessage(id, text, attachments, opts) : false;
    },
    stop() {
      if (id) stopRemoteSession(id);
    },
  };

  function onModeChange(mode: string) {
    if (id) setRemotePermissionMode(id, mode as RemoteMode);
  }
</script>

<div class="remote-view">
  <header class="remote-topbar">
    <button class="remote-close" aria-label={copy.back} title={copy.back} onclick={closeRemoteSession}>
      <svg viewBox="0 0 16 16" fill="currentColor">
        <path fill-rule="evenodd" d="M11.354 1.646a.5.5 0 0 1 0 .708L5.707 8l5.647 5.646a.5.5 0 0 1-.708.708l-6-6a.5.5 0 0 1 0-.708l6-6a.5.5 0 0 1 .708 0z"/>
      </svg>
    </button>

    <span class="remote-icon" aria-hidden="true">
      <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round">
        <rect x="1.6" y="2.8" width="12.8" height="8.4" rx="1.4"/>
        <path d="M5.6 13.6h4.8M8 11.2v2.4"/>
      </svg>
    </span>

    <div class="remote-titles">
      <div class="remote-title"><MarqueeText text={view?.title || copy.remoteListLabel} /></div>
      <!-- One line, in this order: where the work is, what it is doing, and
           which model it is on. The state keeps its room at 360 px; the
           computer and the model give theirs up with an ellipsis. -->
      <div class="remote-sub">
        <span class="sess-dot {remoteStateDotClass(presence)}"></span>
        <span class="remote-machine" title={view?.machine ?? ''}>{view?.machine || '—'}</span>
        <span class="remote-dot">·</span>
        <span class="remote-state">{copy[remoteStateLabelKey(presence)]}</span>
        {#if view?.model}
          <span class="remote-dot remote-model-sep">·</span>
          <span class="remote-model" title={view.model}>{view.model}</span>
        {/if}
        {#if view?.workspace}
          <span class="remote-dot remote-path-sep">·</span>
          <span class="remote-path" title={view.workspace}>{view.workspace}</span>
        {/if}
      </div>
    </div>

    <div class="remote-mode">
      <span class="remote-mode-label">{copy.remotePermissionMode}</span>
      <Dropdown
        options={REMOTE_MODES.map((mode) => ({ value: mode, label: copy[modeLabelKey(mode)] }))}
        value={view?.mode ?? 'chat'}
        disabled={!view?.connected}
        onchange={onModeChange}
      />
    </div>
  </header>

  {#if view && !view.connected}
    <div class="remote-banner">{copy.remoteOwnerGone}</div>
  {:else if view?.loading}
    <div class="remote-banner">{copy.remoteConnecting}</div>
  {/if}

  <div class="remote-pane">
    <ChatPane
      {controller}
      showAttachments
      showTools={false}
      remoteSession
      draftKey={`remote:${id}`}
      onapprove={(toolId: string, payload?: Record<string, unknown>) =>
        approveRemoteTool(id, toolId, payload)}
      onreject={(toolId: string) => rejectRemoteTool(id, toolId)}
    >
      <AgentQuestion
        slot="dock"
        question={view?.question ?? null}
        onanswer={(answer: string) => answerRemoteQuestion(id, answer)}
      />
    </ChatPane>
  </div>
</div>

<style>
  .remote-view {
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
    background: var(--bg);
  }

  .remote-topbar {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 10px 12px;
    border-bottom: 1px solid var(--border);
    background: var(--surface);
    flex-shrink: 0;
    min-width: 0;
  }

  .remote-close {
    display: flex; align-items: center; justify-content: center;
    width: 28px; height: 28px; flex-shrink: 0;
    border: none; border-radius: var(--r-sm);
    background: transparent; color: var(--text-3);
    cursor: pointer;
  }
  .remote-close:hover { background: var(--surface-2); color: var(--text-2); }
  .remote-close svg { width: 14px; height: 14px; }

  .remote-icon {
    display: flex; align-items: center; justify-content: center;
    width: 22px; height: 22px; flex-shrink: 0;
    color: var(--accent);
  }
  .remote-icon svg { width: 20px; height: 20px; }

  .remote-titles { flex: 1; min-width: 0; }
  .remote-title {
    font-size: 13.5px;
    font-weight: 600;
    color: var(--text);
    overflow: hidden;
    white-space: nowrap;
  }
  /* One line that never grows past its box: the pieces that may be cut say so
     with an ellipsis, and the state — the one thing a phone is being held for —
     keeps its width. */
  .remote-sub {
    display: flex;
    align-items: center;
    gap: 5px;
    min-width: 0;
    margin-top: 2px;
    font-size: 11px;
    color: var(--text-3);
    overflow: hidden;
  }
  .remote-sub .sess-dot { flex-shrink: 0; }
  /* Where the work is and what it is doing are always whole; the model and the
     computer give way, each down to a stub, because a phone can live without
     reading either in full but not without seeing that they are there. */
  .remote-machine {
    color: var(--text-2);
    white-space: nowrap;
    min-width: 3em;
  }
  .remote-dot { color: var(--text-3); flex-shrink: 0; }
  .remote-state { white-space: nowrap; flex-shrink: 0; }
  .remote-machine,
  .remote-model,
  .remote-path {
    overflow: hidden;
    white-space: nowrap;
    text-overflow: ellipsis;
  }
  .remote-model { font-variant-numeric: tabular-nums; min-width: 5.5em; }
  .remote-path {
    direction: rtl;
    text-align: left;
  }
  /* The dot colours live in the sidebar's scope; the topbar needs its own. */
  .sess-dot { width: 6px; height: 6px; border-radius: 50%; display: inline-block; }
  :global(.dot-dim) { background: var(--text-3); }
  :global(.dot-accent) {
    background: var(--accent);
    box-shadow: 0 0 6px color-mix(in srgb, var(--accent) 50%, transparent);
    animation: remote-pulse 1.8s infinite;
  }
  :global(.dot-green) { background: var(--green); }
  :global(.dot-yellow) { background: var(--yellow); }
  @keyframes remote-pulse { 0%, 100% { opacity: 1; } 50% { opacity: 0.45; } }

  .remote-mode {
    display: flex;
    align-items: center;
    gap: 6px;
    flex-shrink: 0;
  }
  .remote-mode-label { font-size: 11px; color: var(--text-3); }
  /* The web's own dropdown, worn small: the header is one line of 11px text and
     a full-height field there would push the title out. Only the box shrinks;
     the list it opens is the shared one, with its rows at their normal size. */
  .remote-mode :global(.dropdown-trigger) {
    min-height: 24px;
    padding: 0 8px;
    font-size: 11px;
    font-weight: 600;
    letter-spacing: 0.02em;
    text-transform: uppercase;
    background: var(--surface-2);
    border-color: var(--border);
    border-radius: 999px;
    max-width: 7.5em;
  }

  .remote-banner {
    flex-shrink: 0;
    padding: 6px 12px;
    font-size: 11.5px;
    color: var(--yellow);
    background: var(--yellow-soft);
    border-bottom: 1px solid var(--border);
  }

  .remote-pane { flex: 1; min-height: 0; display: flex; flex-direction: column; }

  /* A phone in portrait: 360 px wide. The icon goes (the title says where the
     work is anyway), the path goes, and what is left is one row of title plus
     the pill, and one row of computer · state · model that cannot overlap
     anything because every piece is cut, not pushed. */
  @media (max-width: 768px) {
    .remote-topbar { padding: 8px 10px; gap: 8px; }
    .remote-mode-label { display: none; }
    .remote-path, .remote-path-sep { display: none; }
    .remote-title { font-size: 13px; }
  }
  @media (max-width: 480px) {
    .remote-icon { display: none; }
    .remote-close { width: 24px; height: 24px; }
    .remote-mode-select { font-size: 10.5px; padding: 3px 7px; }
    /* A little smaller buys each of the three pieces a readable stub: the
       computer's name and the model both end in an ellipsis, never in a
       single letter. */
    .remote-sub { font-size: 10.5px; gap: 4px; }
    .remote-machine { min-width: 4.5em; }
    .remote-model { min-width: 4.5em; }
  }
  @media (prefers-reduced-motion: reduce) {
    :global(.dot-accent) { animation: none; }
  }
</style>
