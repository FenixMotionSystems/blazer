<script lang="ts">
  /**
   * The margin of the web chat: `/btw`, Codex's side conversation.
   *
   * It looks like a small conversation because it is one, with one difference:
   * it is not in the session list, its turns never reach the chat behind it,
   * and going back throws it away. Everything it knows comes from the copy the
   * server makes when a question arrives, so this panel only holds what has
   * been said here.
   */
  import { onMount } from 'svelte';
  import { fly } from 'svelte/transition';
  import { copyFor } from '$lib/i18n';
  import { app } from '$lib/stores/app.svelte';
  import { effectiveServerUrl, serverFetch } from '$lib/stores/connection.svelte';
  import { askAside, type AsideTurn } from '$lib/chat/aside';

  let {
    question = '',
    prefill = '',
    onclose,
  }: {
    /** The question that came with `/btw`, when it came with one. */
    question?: string;
    /** Text to start the draft with, unsent (encargo 268): a selection offered
     *  as «Pregunta aparte» lands here with the cursor ready, and the person
     *  writes the question under it. Unlike `question`, it is never asked on
     *  its own. */
    prefill?: string;
    onclose: () => void;
  } = $props();

  const copy = $derived(copyFor(app.locale));
  const parentId = $derived(app.activeChatId ?? '');
  const canAsk = $derived(parentId.trim().length > 0);

  let turns = $state<AsideTurn[]>([]);
  let draft = $state(question || prefill);
  let busy = $state(false);
  /** What the model has written so far: the bubble grows as it arrives. */
  let streaming = $state('');
  let notice = $state<string | null>(null);
  let listEl = $state<HTMLElement | null>(null);
  let inputEl = $state<HTMLTextAreaElement | null>(null);

  onMount(() => {
    if (question.trim()) {
      void ask();
      return;
    }
    // A prefill waits to be asked: the cursor goes to the end, ready for the
    // question the person came to write.
    inputEl?.focus();
    if (inputEl && draft) inputEl.setSelectionRange(draft.length, draft.length);
  });

  $effect(() => {
    // Follow the answer as it lands, like the chat behind it does.
    if (listEl) listEl.scrollTop = listEl.scrollHeight;
  });

  async function ask() {
    const text = draft.trim();
    if (!text || busy || !canAsk) return;
    // The turns before this question, not including it: the server appends the
    // question itself, and sending it twice asks it twice.
    const before = turns;
    turns = [...before, { role: 'user', content: text }];
    draft = '';
    busy = true;
    streaming = '';
    notice = null;
    const reply = await askAside(
      effectiveServerUrl(),
      parentId,
      text,
      before,
      app.locale === 'en' ? 'en' : 'es',
      serverFetch as unknown as (input: string, init: RequestInit) => Promise<Response>,
      // The margin reads files and searches the web, so its answer is several
      // model calls in the making: the panel shows what is written while it is
      // being written.
      (chunk) => {
        streaming += chunk;
      },
    );
    busy = false;
    streaming = '';
    if (reply.answer) {
      turns = [...turns, { role: 'assistant', content: reply.answer }];
      return;
    }
    // The turn stays on screen: it is what was asked, and the notice says why
    // it has no answer. Dropping it would make the panel look like it ate it.
    notice = reply.reason === 'no_model' ? copy.asideNoModel : copy.asideFailed;
  }

  function onKey(event: KeyboardEvent) {
    if (event.key === 'Escape') {
      event.preventDefault();
      // Esc is the way back, and the way back is the discard: there is nothing
      // to keep and nothing to ask twice.
      onclose();
      return;
    }
    if (event.key === 'Enter' && !event.shiftKey) {
      event.preventDefault();
      void ask();
    }
  }
</script>

<div class="aside-backdrop" role="presentation" onclick={onclose}></div>
<div class="aside-panel" role="dialog" aria-label={copy.aside} onkeydown={onKey}>
  <header class="aside-head">
    <span class="aside-title">
      <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" aria-hidden="true">
        <path d="M2 3.5h5.5v9H2zM8.5 5.5H14v7H8.5z" />
      </svg>
      {copy.aside}
    </span>
    <button type="button" class="aside-back" onclick={onclose} title={copy.asideHint}>
      {copy.asideBack}
    </button>
  </header>

  <p class="aside-hint">{copy.asideHint}</p>

  {#if !canAsk}
    <p class="aside-notice">{copy.asideNeedsChat}</p>
  {:else}
    <div class="aside-turns" bind:this={listEl}>
      {#if turns.length === 0}
        <p class="aside-empty">{copy.asideEmpty}</p>
      {/if}
      {#each turns as turn, index (index)}
        <div class="aside-turn" class:mine={turn.role === 'user'}>
          <div class="aside-bubble">{turn.content}</div>
        </div>
      {/each}
      {#if busy}
        <div class="aside-turn">
          <div class="aside-bubble" class:thinking={!streaming}>{streaming || copy.asideThinking}</div>
        </div>
      {/if}
    </div>
    {#if notice}
      <p class="aside-notice">{notice}</p>
    {/if}
    <div class="aside-compose" in:fly={{ y: 6, duration: 160 }}>
      <textarea
        bind:this={inputEl}
        bind:value={draft}
        placeholder={copy.asideAsk}
        rows={2}
        disabled={busy}
        onkeydown={onKey}
      ></textarea>
      <button type="button" class="aside-send" disabled={busy || !draft.trim()} onclick={ask}>
        {copy.asideSend}
      </button>
    </div>
  {/if}
</div>

<style>
  .aside-backdrop {
    position: fixed;
    inset: 0;
    background: color-mix(in srgb, var(--bg) 55%, transparent);
    z-index: 60;
  }
  .aside-panel {
    position: fixed;
    right: 24px;
    bottom: 24px;
    width: min(440px, calc(100vw - 32px));
    max-height: min(70vh, 620px);
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding: 14px 16px 12px;
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: var(--r-lg);
    box-shadow: 0 18px 48px rgba(0, 0, 0, 0.28);
    z-index: 61;
  }
  .aside-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
  }
  .aside-title {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    font-size: 12px;
    font-weight: 600;
    letter-spacing: 0.04em;
    text-transform: uppercase;
    color: var(--accent);
  }
  .aside-title svg {
    width: 14px;
    height: 14px;
  }
  .aside-back {
    background: transparent;
    border: 1px solid var(--border);
    border-radius: var(--r-xs);
    color: var(--text);
    font: inherit;
    font-size: 12px;
    padding: 3px 10px;
    cursor: pointer;
  }
  .aside-back:hover {
    background: var(--surface-2, var(--accent-soft));
  }
  .aside-hint,
  .aside-empty,
  .aside-notice {
    margin: 0;
    font-size: 11.5px;
    line-height: 1.45;
    color: var(--text-2, var(--text));
    opacity: 0.75;
  }
  .aside-notice {
    color: var(--red);
    opacity: 1;
  }
  .aside-turns {
    flex: 1 1 auto;
    min-height: 80px;
    overflow-y: auto;
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding: 4px 2px;
  }
  .aside-turn {
    display: flex;
  }
  .aside-turn.mine {
    justify-content: flex-end;
  }
  .aside-bubble {
    max-width: 88%;
    padding: 8px 10px;
    border-radius: var(--r);
    background: var(--accent-soft);
    color: var(--text);
    font-size: 13px;
    line-height: 1.5;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  .aside-turn.mine .aside-bubble {
    background: var(--surface-2, var(--border));
  }
  .aside-bubble.thinking {
    opacity: 0.6;
    font-style: italic;
  }
  .aside-compose {
    display: flex;
    gap: 8px;
    align-items: flex-end;
  }
  .aside-compose textarea {
    flex: 1 1 auto;
    resize: none;
    font: inherit;
    font-size: 13px;
    padding: 8px 10px;
    color: var(--text);
    background: var(--bg);
    border: 1px solid var(--border);
    border-radius: var(--r-sm);
  }
  .aside-send {
    background: var(--accent);
    color: #fff;
    border: 0;
    border-radius: var(--r-sm);
    font: inherit;
    font-size: 12.5px;
    font-weight: 600;
    padding: 8px 12px;
    cursor: pointer;
  }
  .aside-send:disabled {
    opacity: 0.45;
    cursor: default;
  }
</style>
