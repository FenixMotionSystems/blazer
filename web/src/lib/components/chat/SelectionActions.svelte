<script lang="ts">
  /**
   * The floating «Citar / Pregunta aparte» button (encargo 268).
   *
   * It appears when a selection inside an assistant reply is released, above
   * the selection so it never covers the words, and gets out of the way on
   * scroll, Escape, a click elsewhere or a collapsed selection. It never
   * cancels an event: copying with Ctrl+C or the system's own touch menu works
   * exactly as before — the wrapper lets pointer events through and only the
   * two buttons take them. On a touch screen the button goes below the
   * selection, where the system menu does not open.
   *
   * The selected text is captured when the button appears, not when it is
   * clicked: pressing a button can collapse the selection first.
   */
  import { onMount, tick } from 'svelte';
  import { copyFor } from '$lib/i18n';
  import { app } from '$lib/stores/app.svelte';
  import { normalizeQuoteText } from '$lib/chat/quotes';
  import { placeFloating, type Rect } from '$lib/chat/floatingMenu';

  let {
    container,
    onquote,
    onaside,
  }: {
    /** The scrolling transcript the selection must live in. */
    container: HTMLElement | null;
    onquote: (text: string) => void;
    onaside: (text: string) => void;
  } = $props();

  const copy = $derived(copyFor(app.locale));

  let visible = $state(false);
  /** False until the first position is computed, so the button never flashes
   *  at the wrong corner for one frame. */
  let positioned = $state(false);
  let x = $state(0);
  let y = $state(0);
  /** The selection as it was when the button appeared. */
  let captured = $state('');
  let rootEl = $state<HTMLElement | null>(null);

  function hide() {
    visible = false;
    positioned = false;
  }

  function elementOf(node: Node | null): HTMLElement | null {
    if (!node) return null;
    return (node.nodeType === 1 ? node : node.parentElement) as HTMLElement | null;
  }

  function evaluate() {
    const host = container;
    if (!host) {
      hide();
      return;
    }
    const selection = window.getSelection();
    if (!selection || selection.isCollapsed || selection.rangeCount === 0) {
      hide();
      return;
    }
    const range = selection.getRangeAt(0);
    // Only a selection that starts inside an assistant reply of this transcript
    // offers the button; one that crosses into other messages still reads as
    // plain text, which is what the quote keeps.
    const wrap = elementOf(range.startContainer)?.closest('.msg-wrap.assistant');
    if (!wrap || !host.contains(wrap)) {
      hide();
      return;
    }
    const text = normalizeQuoteText(selection.toString());
    if (!text) {
      hide();
      return;
    }
    const rect = range.getBoundingClientRect();
    if (rect.width === 0 && rect.height === 0 && rect.top === 0 && rect.bottom === 0) {
      hide();
      return;
    }
    captured = text;
    visible = true;
    positioned = false;
    const at: Rect = { top: rect.top, bottom: rect.bottom, left: rect.left, right: rect.right };
    void tick().then(() => position(at));
  }

  function position(rect: Rect) {
    if (!rootEl || !visible) return;
    // A coarse pointer means a finger: the system's own menu opens above the
    // selection, so this one steps below it.
    const coarse = window.matchMedia?.('(pointer: coarse)').matches ?? false;
    const at = placeFloating(
      rect,
      window.innerWidth,
      window.innerHeight,
      rootEl.offsetWidth,
      rootEl.offsetHeight,
      coarse,
    );
    x = at.x;
    y = at.y;
    positioned = true;
  }

  function act(action: (text: string) => void) {
    const text = captured;
    hide();
    action(text);
  }

  onMount(() => {
    // During a drag the button waits for the release: showing it mid-drag would
    // put it under the cursor. Collapsing the selection hides it at once.
    const onSelectionChange = () => {
      const selection = window.getSelection();
      if (!selection || selection.isCollapsed || selection.rangeCount === 0) hide();
    };
    const onRelease = () => evaluate();
    const onKeydown = (event: KeyboardEvent) => {
      if (event.key === 'Escape') hide();
    };
    const onPointerDown = (event: MouseEvent) => {
      if (visible && rootEl && !rootEl.contains(event.target as Node)) hide();
    };
    const onScrollOrResize = () => hide();
    document.addEventListener('selectionchange', onSelectionChange);
    document.addEventListener('mouseup', onRelease);
    document.addEventListener('keyup', onRelease);
    document.addEventListener('touchend', onRelease);
    document.addEventListener('keydown', onKeydown, true);
    document.addEventListener('mousedown', onPointerDown, true);
    // Capture: the transcript scrolls inside its own box, and that scroll must
    // hide the button too.
    document.addEventListener('scroll', onScrollOrResize, true);
    window.addEventListener('resize', onScrollOrResize);
    return () => {
      document.removeEventListener('selectionchange', onSelectionChange);
      document.removeEventListener('mouseup', onRelease);
      document.removeEventListener('keyup', onRelease);
      document.removeEventListener('touchend', onRelease);
      document.removeEventListener('keydown', onKeydown, true);
      document.removeEventListener('mousedown', onPointerDown, true);
      document.removeEventListener('scroll', onScrollOrResize, true);
      window.removeEventListener('resize', onScrollOrResize);
    };
  });
</script>

{#if visible}
  <div
    class="sel-actions"
    bind:this={rootEl}
    style:left="{x}px"
    style:top="{y}px"
    style:visibility={positioned ? 'visible' : 'hidden'}
    role="group"
    aria-label={copy.selectionActions}
  >
    <!-- preventDefault on mousedown keeps the selection (and its highlight)
         alive while the button is pressed; the text was captured already. -->
    <button
      type="button"
      class="sel-btn"
      onmousedown={(event) => event.preventDefault()}
      onclick={() => act(onquote)}
    >{copy.quoteAction}</button>
    <button
      type="button"
      class="sel-btn"
      onmousedown={(event) => event.preventDefault()}
      onclick={() => act(onaside)}
    >{copy.asideAction}</button>
  </div>
{/if}

<style>
  .sel-actions {
    position: fixed;
    z-index: 50;
    display: flex;
    gap: 2px;
    padding: 3px;
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: var(--r-sm);
    box-shadow: 0 8px 24px rgba(0, 0, 0, 0.25);
    /* The wrapper lets everything through: only the buttons themselves take
       pointer events, so selecting and copying near the button is unaffected. */
    pointer-events: none;
  }
  .sel-btn {
    pointer-events: auto;
    padding: 4px 10px;
    border: none;
    border-radius: var(--r-xs);
    background: transparent;
    color: var(--text);
    font: inherit;
    font-size: 12px;
    font-weight: 600;
    white-space: nowrap;
    cursor: pointer;
  }
  .sel-btn:hover,
  .sel-btn:focus-visible {
    background: var(--surface-2);
  }
  .sel-btn:first-child {
    color: var(--accent);
  }
  /* A finger needs a bigger target than a mouse. */
  @media (pointer: coarse) {
    .sel-btn {
      min-height: 40px;
      padding: 8px 14px;
      font-size: 13px;
    }
  }
</style>
