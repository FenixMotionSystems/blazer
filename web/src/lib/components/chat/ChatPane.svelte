<script lang="ts">
  import { copyFor } from '$lib/i18n';
  import { copyText } from '$lib/clipboard';
  import { app } from '$lib/stores/app.svelte';
  import type { ChatController } from '$lib/chat/types';
  import type { ChatMessage } from '$lib/types';
  import MessageList from './MessageList.svelte';
  import MessageTimeline from './MessageTimeline.svelte';
  import ChatInput from './ChatInput.svelte';
  import QueuedMessages from './QueuedMessages.svelte';
  import AgentQuestion from './AgentQuestion.svelte';
  import SkillProposal from './SkillProposal.svelte';
  import CodeRunModal from './CodeRunModal.svelte';
  import BtwPanel from './BtwPanel.svelte';
  import SelectionActions from './SelectionActions.svelte';
  import { formatQuote } from '$lib/chat/quotes';
  import { codeRunner } from '$lib/codeRunner.svelte';
  import { extractRunnableBlocks, type RunnableLang } from '$lib/codeRunner';
  
  let {
    controller,
    showAttachments = true,
    showTools = true,
    compacting = false,
    queued = false,
    onapprove,
    onreject,
    oncanvasopen,
    centered,
    slashCommands = false,
    draftKey,
    remoteSession = false,
    onaside
  }: {
    controller: ChatController;
    showAttachments?: boolean;
    /** Canvas / Deep Research buttons in the composer; they act on this window. */
    showTools?: boolean;
    compacting?: boolean;
    /** Waiting for a llama-server slot: queued, not working. */
    queued?: boolean;
    /** A paid generation's card hands back the call the tool will run. */
    onapprove?: (id: string, payload?: Record<string, unknown>) => void;
    onreject?: (id: string) => void;
    oncanvasopen?: (m: ChatMessage) => void;
    /** Opt-in portada layout: undefined = classic bottom input; true = greeting
     *  + input centered as a block; false = input docked at the bottom. */
    centered?: boolean;
    /** The main chat: slash commands and the queue of messages sent while the
     *  agent works. The coder and the agent builder share this pane and must
     *  not start a new chat on "/new". */
    slashCommands?: boolean;
    /** Where the composer's draft is kept. Left out, it is the open chat. A pane
     *  whose session is not `app.activeChatId` (a remote session) passes its own
     *  so the draft never lands in somebody else's composer. */
    draftKey?: string;
    /** The session runs on somebody's computer: its TUI has no queue, so the
     *  composer's hint must not promise one. */
    remoteSession?: boolean;
    /** `/btw`: the chat has a margin. The panel is opened from the composer and
     *  lives in this pane, beside the transcript and never inside it. */
    onaside?: (question: string) => void;
    /** Something to pin above the composer (a question the session is waiting
     *  on). The pane owns the dock, so it comes in through the `dock` slot. */
  } = $props();

  let paneH = $state(0);
  let dockH = $state(0);

  // The margin, when one is open. `null` is closed; the string is the question
  // `/btw` came with (empty when it came alone). Nothing of it is stored: the
  // panel IS the margin, and closing it takes the margin with it.
  let asideQuestion = $state<string | null>(null);
  /** Text the margin's draft starts with, unsent (encargo 268): a selection
   *  offered as «Pregunta aparte» waits here with the cursor ready. */
  let asidePrefill = $state('');
  /** The composer of this pane, so the floating button can hand it a quote. */
  let composer = $state<{ addQuote: (text: string) => boolean } | null>(null);

  /** «Citar» on a selection: the quote block appears in this pane's composer. */
  function quoteSelection(text: string) {
    composer?.addQuote(text);
  }

  /** «Pregunta aparte» on a selection: the margin opens with the quote already
   *  in its draft and the cursor ready — the panel that already exists, not a
   *  new mechanism. */
  function asideSelection(text: string) {
    asidePrefill = `${formatQuote(text)}\n\n`;
    asideQuestion = '';
  }

  const copy = $derived(copyFor(app.locale));

  let msgsContainer = $state<HTMLElement | null>(null);

  // Auto-scroll logic for messages log container
  $effect(() => {
    if (!msgsContainer) return;
    let autoScroll = true;

    function onScroll() {
      if (!msgsContainer) return;
      const { scrollTop, scrollHeight, clientHeight } = msgsContainer;
      autoScroll = scrollHeight - scrollTop - clientHeight < 50;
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

  // Auto-run (opt-in, see codeRunner.svelte.ts): when the agent finishes a
  // message, run its newest runnable block in the hot env. Deduped by message
  // id so a re-render never re-fires the same code.
  let lastAutoRunId: string | null = null;
  $effect(() => {
    const messages = controller.messages;
    const last = messages[messages.length - 1];
    if (!codeRunner.autoRun) return;
    if (!last || last.role !== 'assistant' || !last.done) return;
    if (last.id === lastAutoRunId) return;
    lastAutoRunId = last.id;
    const blocks = extractRunnableBlocks(last.content);
    const newest = blocks[blocks.length - 1];
    // Auto-run stays in the browser, always. Executing model-written code
    // without a click is a footgun even sandboxed; doing it on the server, in a
    // real interpreter with a filesystem, is a different order of thing. The
    // runner only ever starts from a deliberate press.
    if (newest && codeRunner.targetFor(newest.engine) === 'browser') {
      codeRunner.runBlock(newest.engine, newest.code);
    }
  });

  // Code blocks are injected via {@html}, so their copy/run buttons can't use
  // Svelte handlers — delegate the click from the messages container instead.
  function handleMsgsClick(e: MouseEvent) {
    const target = e.target as HTMLElement;

    const runBtn = target?.closest?.('.code-run') as HTMLElement | null;
    if (runBtn) {
      const engine = runBtn.dataset.lang as RunnableLang | undefined;
      const pre = runBtn.closest('.pre-lang')?.nextElementSibling as HTMLElement | null;
      const code = pre?.innerText ?? '';
      if (engine && code) codeRunner.runBlock(engine, code);
      return;
    }

    const btn = target?.closest?.('.code-copy') as HTMLElement | null;
    if (!btn) return;
    const pre = btn.closest('.pre-lang')?.nextElementSibling as HTMLElement | null;
    const text = pre?.innerText ?? '';
    const flashCopied = () => {
      const label = btn.querySelector('.code-copy-label') ?? btn.querySelector('.copy-txt');
      const prev = label?.textContent ?? btn.textContent;
      if (label) label.textContent = copyFor(app.locale).copied;
      btn.classList.add('copied');
      setTimeout(() => {
        if (label) label.textContent = prev;
        btn.classList.remove('copied');
      }, 1200);
    };
    void copyText(text).then((ok) => {
      if (ok) flashCopied();
    });
  }
</script>

<div class="chat-pane" bind:clientHeight={paneH} style="--pane-h:{paneH}px; --dock-h:{dockH}px">
  <div class="pane-msgs-wrap">
    <div class="pane-msgs msgs" bind:this={msgsContainer} onclick={handleMsgsClick}>
      <slot name="header" />
      <MessageList
        messages={controller.messages}
        generating={controller.status === 'running'}
        compacting={compacting}
        queued={queued}
        onapprove={onapprove}
        onreject={onreject}
        oncanvasopen={oncanvasopen}
      />
      <slot name="aside" />
    </div>
    <MessageTimeline messages={controller.messages} container={msgsContainer} />
  </div>
  <!-- Stop only while something is actually running (coder cloning→running).
       `mode === 'observe'` was ALWAYS true for the coder controller, so a
       finished job kept showing a dead "cancel" button (live 2026-07-09). -->
  <div class="dock" class:hero={centered === true} class:has-hero={centered !== undefined} bind:clientHeight={dockH}>
  {#if centered !== undefined}
    <div class="dock-halo" aria-hidden="true"><div class="dock-halo-in"></div></div>
    <div class="hero-greet" aria-hidden={centered ? undefined : 'true'}><slot name="hero" /></div>
  {/if}
  {#if slashCommands}<SkillProposal /><AgentQuestion /><QueuedMessages />{/if}
  <slot name="dock"></slot>
  <ChatInput
    bind:this={composer}
    showAttachments={showAttachments}
    showTools={showTools}
    slashCommands={slashCommands}
    draftKey={draftKey}
    {remoteSession}
    showStop={controller.status === 'running'}
    placeholder={controller.placeholder
      ?? (controller.pendingQuestion
        ? copy.answerAgent
        : controller.mode === 'observe'
          ? copy.sendClarification
          : undefined)}
    onsend={(t, a, o) => controller.send(t, a, o)}
    onstop={() => controller.stop()}
    onaside={slashCommands
      ? (question) => {
          // The pane owns the panel; `onaside` is only the notification a
          // parent may want (a view that has its own place for it).
          onaside?.(question);
          asidePrefill = '';
          asideQuestion = question;
        }
      : undefined} />
  </div>
  <!-- Encargo 268: «Citar / Pregunta aparte» over a selection in a reply. Chat
       and Coder share this pane and its message list, so both get it here. -->
  <SelectionActions
    container={msgsContainer}
    onquote={quoteSelection}
    onaside={asideSelection}
  />
  <CodeRunModal />
  {#if asideQuestion !== null}
    <BtwPanel
      question={asideQuestion}
      prefill={asidePrefill}
      onclose={() => {
        asideQuestion = null;
        asidePrefill = '';
      }}
    />
  {/if}
</div>

<style>
  /* min-width:0 lets this flex item shrink below its content's intrinsic
     width. Without it, a wide message (long code line, table) inside a NARROW
     container — e.g. the agent-builder's two-column modal — forced the whole
     column past the modal's edge ("empieza pequeña y se desborda"). No-op in
     the wide main chat where there's always horizontal slack. */
  .chat-pane { display:flex; flex-direction:column; height:100%; min-height:0; min-width:0; }
  /* Wraps the scrollable transcript only (not the input box below it), so the
     MessageTimeline rail can be absolutely positioned against exactly the
     transcript's viewport height without needing to know ChatInput's size. */
  .pane-msgs-wrap { position:relative; flex:1; min-height:0; min-width:0; display:flex; flex-direction:column; }
  /* Flex column so children center on the cross axis: `.msg-wrap` uses
     `align-self:center` (max-width 920px reading column) and the empty-state
     uses `flex:1` to fill + center. Dropping this in the chat-primitive refactor
     left messages stuck to the left edge. */
  .chat-pane { position:relative; overflow-x:clip; }
  /* Wrapper around the input. In the portada (.hero) it is lifted to the
     vertical middle with a transform (no layout change, so the transcript never
     jumps) and slides back down when the first message arrives. */
  .dock { position:relative; z-index:1; flex-shrink:0; display:flex; flex-direction:column; }
  .dock.has-hero { transition:transform .65s cubic-bezier(.2,.8,.2,1); }
  .dock.hero { transform:translateY(calc(-1 * max(0px, (var(--pane-h) - var(--topbar-h, 56px)) / 2 - var(--dock-h) / 2 - 40px))); }
  .dock-halo { position:absolute; left:50%; top:50%; width:min(900px,120%); height:520px; translate:-50% -50%;
    pointer-events:none; z-index:-1; opacity:.5; transition:opacity .6s; }
  .dock.hero .dock-halo { opacity:1; }
  .dock-halo-in { width:100%; height:100%; border-radius:50%;
    background:radial-gradient(closest-side, color-mix(in srgb, var(--accent) 18%, transparent), color-mix(in srgb, var(--accent) 6%, transparent) 55%, transparent 100%);
    animation:dock-breathe 7s ease-in-out infinite; }
  @keyframes dock-breathe { 0%,100% { opacity:.6; scale:1; } 50% { opacity:.95; scale:1.08; } }
  /* Greeting sits ON TOP of the input so it can never end up below it. */
  .hero-greet { position:absolute; left:0; right:0; bottom:100%; padding:0 24px 8px; display:flex; justify-content:center;
    text-align:center; pointer-events:none; opacity:0; translate:0 -24px; scale:.97;
    transition:opacity .35s, translate .6s cubic-bezier(.2,.8,.2,1), scale .6s; }
  .dock.hero .hero-greet { opacity:1; translate:0 0; scale:1; }
  @media (max-width: 768px) {
    /* Input always at the bottom; greeting centered in the free space above it. */
    .dock.hero { transform:none; }
    .dock-halo { top:auto; bottom:0; translate:-50% 30%; }
    .hero-greet { height:calc(var(--pane-h) - var(--dock-h) - var(--topbar-h, 56px)); align-items:center; padding-bottom:0; }
  }
  @media (prefers-reduced-motion: reduce) {
    .dock.has-hero, .dock-halo, .hero-greet { transition:none; }
    .dock-halo-in { animation:none; }
  }
  .pane-msgs { flex:1; overflow-y:auto; min-height:0; min-width:0; display:flex; flex-direction:column; }
</style>
