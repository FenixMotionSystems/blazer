<script lang="ts">
  import type { ChatMessage } from '$lib/types';

  // A compact conversation navigator on the right edge: one small tick per
  // USER message (assistant turns are not marked, mirroring ChatGPT). The
  // ticks are an evenly-spaced stack CENTERED vertically and growing from the
  // middle — not a per-pixel scroll minimap. The tick for the turn you are
  // currently reading is highlighted: specifically the last user prompt at or
  // ABOVE the viewport top, because while you read a long assistant reply the
  // prompt that generated it has scrolled above the fold — highlighting the
  // next one below would misplace you in time.
  let {
    messages,
    container
  }: {
    messages: ChatMessage[];
    container: HTMLElement | null;
  } = $props();

  type Tick = { id: string; preview: string };

  let ticks = $state<Tick[]>([]);
  let activeId = $state<string | null>(null);
  let hoveredId = $state<string | null>(null);

  // `injected` is a user-role turn the runtime wrote, so it does not belong in
  // a rail whose whole job is jumping between the things the user said.
  const userMessages = $derived(
    messages.filter((m) => m.role === 'user' && m.kind !== 'compaction' && m.kind !== 'injected')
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
      activeId = null;
      return;
    }
    const containerTop = container.getBoundingClientRect().top;
    const scrollTop = container.scrollTop;
    const next: Tick[] = [];
    let active: string | null = null;
    for (const m of userMessages) {
      const el = container.querySelector<HTMLElement>(`[data-msg-id="${CSS.escape(m.id)}"]`);
      if (!el) continue;
      const offset = el.getBoundingClientRect().top - containerTop + scrollTop;
      next.push({ id: m.id, preview: previewText(m.content) });
      // Active = the LAST user prompt whose top has reached or passed the
      // viewport top (offset <= scrollTop). A small epsilon keeps the prompt
      // that sits exactly at the top selected.
      if (offset <= scrollTop + 8) active = m.id;
    }
    // Before scrolling past the first prompt, highlight it rather than nothing.
    if (!active && next.length) active = next[0].id;
    ticks = next;
    activeId = active;
  }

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
    // Streaming assistant turns grow the DOM; scrolling changes which prompt
    // is above the fold. Both must refresh the active tick.
    const mo = new MutationObserver(() => scheduleRecompute());
    mo.observe(container, { childList: true, subtree: true, characterData: true });
    container.addEventListener('scroll', scheduleRecompute, { passive: true });
    return () => {
      ro.disconnect();
      mo.disconnect();
      container.removeEventListener('scroll', scheduleRecompute);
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
        class:active={activeId === t.id}
        class:hovered={hoveredId === t.id}
        onmouseenter={() => (hoveredId = t.id)}
        onmouseleave={() => clearHover(t.id)}
        onfocus={() => (hoveredId = t.id)}
        onblur={() => clearHover(t.id)}
        onclick={() => scrollToMessage(t.id)}
        aria-label={t.preview || 'Ir a este mensaje'}
        aria-current={activeId === t.id ? 'true' : undefined}
      >
        {#if hoveredId === t.id}
          <span class="tl-preview">{t.preview}</span>
        {/if}
      </button>
    {/each}
  </div>
{/if}

<style>
  /* Centered on the right edge, growing symmetrically from the middle. */
  .msg-timeline {
    position: absolute;
    top: 50%;
    right: 8px;
    transform: translateY(-50%);
    max-height: 76%;
    display: flex;
    flex-direction: column;
    align-items: flex-end;
    justify-content: center;
    gap: 5px;
    z-index: 5;
    pointer-events: none;
  }

  .tl-tick {
    position: relative;
    flex: 0 0 auto;
    width: 12px;
    height: 3px;
    padding: 0;
    margin: 0;
    border: none;
    border-radius: 2px;
    background: var(--text-3);
    opacity: 0.35;
    cursor: pointer;
    pointer-events: auto;
    font-family: inherit;
    transition: opacity 0.15s ease, width 0.15s ease, background-color 0.15s ease;
  }

  /* The turn you are currently reading — always lit, no hover needed. */
  .tl-tick.active {
    opacity: 0.95;
    width: 20px;
    background: var(--accent);
  }

  .tl-tick:hover,
  .tl-tick.hovered,
  .tl-tick:focus-visible {
    opacity: 1;
    width: 22px;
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
