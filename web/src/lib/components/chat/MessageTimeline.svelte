<script lang="ts">
  import type { ChatMessage } from '$lib/types';

  // A subtle right-edge minimap of the current conversation: one small tick
  // per USER message (assistant turns are not marked, mirroring ChatGPT's
  // own message navigator). Ticks are positioned proportionally to where
  // each message sits within the transcript's scrollable content, mapped
  // onto the visible height of `container` — i.e. a scrollbar-like rail,
  // not a literal per-pixel copy of the DOM layout.
  let {
    messages,
    container
  }: {
    messages: ChatMessage[];
    container: HTMLElement | null;
  } = $props();

  type Tick = { id: string; top: number; preview: string };

  let ticks = $state<Tick[]>([]);
  let hoveredId = $state<string | null>(null);

  const userMessages = $derived(
    messages.filter((m) => m.role === 'user' && m.kind !== 'compaction')
  );

  function previewText(raw: string): string {
    const cleaned = raw
      .replace(/^\[CANVAS_ACTIVE\]\s*/, '')
      .replace(/:::(?:canvas|canvasedit)[^\n]*\n[\s\S]*?(?::::end|$)/g, '')
      .replace(/\s+/g, ' ')
      .trim();
    if (cleaned.length <= 90) return cleaned;
    return cleaned.slice(0, 90).trimEnd() + '…';
  }

  function recompute() {
    if (!container) {
      ticks = [];
      return;
    }
    const scrollHeight = container.scrollHeight || 1;
    const containerTop = container.getBoundingClientRect().top;
    const next: Tick[] = [];
    for (const m of userMessages) {
      const el = container.querySelector<HTMLElement>(`[data-msg-id="${CSS.escape(m.id)}"]`);
      if (!el) continue;
      const offset = el.getBoundingClientRect().top - containerTop + container.scrollTop;
      const ratio = Math.max(0, Math.min(1, offset / scrollHeight));
      next.push({ id: m.id, top: ratio * 100, preview: previewText(m.content) });
    }
    ticks = next;
  }

  // Streaming assistant turns keep growing the DOM (and thus scrollHeight)
  // between messages, which shifts every tick below it — recompute is
  // throttled to one pass per frame via rAF so this stays cheap.
  let rafId = 0;
  function scheduleRecompute() {
    if (rafId) return;
    rafId = requestAnimationFrame(() => {
      rafId = 0;
      recompute();
    });
  }

  $effect(() => {
    userMessages;
    container;
    scheduleRecompute();
  });

  $effect(() => {
    if (!container) return;
    const ro = new ResizeObserver(() => scheduleRecompute());
    ro.observe(container);
    const mo = new MutationObserver(() => scheduleRecompute());
    mo.observe(container, { childList: true, subtree: true, characterData: true });
    return () => {
      ro.disconnect();
      mo.disconnect();
      if (rafId) cancelAnimationFrame(rafId);
    };
  });

  function scrollToMessage(id: string) {
    if (!container) return;
    const el = container.querySelector<HTMLElement>(`[data-msg-id="${CSS.escape(id)}"]`);
    el?.scrollIntoView({ behavior: 'smooth', block: 'center' });
  }

  function clearHover(id: string) {
    if (hoveredId === id) hoveredId = null;
  }
</script>

{#if userMessages.length > 1}
  <div class="msg-timeline">
    {#each ticks as t (t.id)}
      <button
        class="tl-tick"
        class:active={hoveredId === t.id}
        style="top: {t.top}%"
        onmouseenter={() => (hoveredId = t.id)}
        onmouseleave={() => clearHover(t.id)}
        onfocus={() => (hoveredId = t.id)}
        onblur={() => clearHover(t.id)}
        onclick={() => scrollToMessage(t.id)}
        aria-label={t.preview || 'Ir a este mensaje'}
      >
        {#if hoveredId === t.id}
          <span class="tl-preview">{t.preview}</span>
        {/if}
      </button>
    {/each}
  </div>
{/if}

<style>
  .msg-timeline {
    position: absolute;
    top: 6px;
    right: 8px;
    bottom: 6px;
    width: 14px;
    z-index: 5;
    pointer-events: none;
  }

  .tl-tick {
    position: absolute;
    right: 0;
    width: 12px;
    height: 2px;
    padding: 0;
    margin: 0;
    border: none;
    border-radius: 2px;
    background: var(--text-3);
    opacity: 0.4;
    cursor: pointer;
    pointer-events: auto;
    transform: translateY(-50%);
    font-family: inherit;
    transition: opacity 0.15s ease, width 0.15s ease, background-color 0.15s ease;
  }

  .tl-tick:hover,
  .tl-tick.active,
  .tl-tick:focus-visible {
    opacity: 1;
    width: 18px;
    background: var(--accent);
    outline: none;
  }

  .tl-preview {
    position: absolute;
    top: 50%;
    right: calc(100% + 10px);
    transform: translateY(-50%);
    width: max-content;
    max-width: 240px;
    white-space: normal;
    background: var(--surface-2);
    border: 1px solid var(--border);
    color: var(--text-2);
    font-size: 11.5px;
    line-height: 1.4;
    padding: 6px 9px;
    border-radius: var(--r-sm);
    box-shadow: 0 6px 20px rgba(0, 0, 0, 0.25);
    pointer-events: none;
    text-align: left;
  }

  @media (max-width: 780px) {
    .msg-timeline {
      display: none;
    }
  }
</style>
