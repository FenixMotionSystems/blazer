<script lang="ts">
  // One line of text that ends in "…" when it does not fit, and slowly sways to
  // reveal the rest while its row is hovered or keyboard-focused — or while the
  // text itself is hovered, when it is not inside anything clickable.
  //
  // "Its row" is the nearest `button`, link or `role="button"`, or any ancestor
  // carrying the class `marquee-host`. That class exists because plenty of rows
  // here are a clickable `<div>`, and a div cannot be told apart from the rest
  // of the page by `:hover` alone: every ancestor of the pointer is hovered.
  //
  // It only moves when something is actually hidden. Someone who asked their
  // system for less motion gets the whole text as a tooltip instead.
  import { marqueeDurationSeconds } from '$lib/marquee';

  let { text }: { text: string } = $props();

  let box: HTMLSpanElement | undefined = $state();
  let hidden = $state(0);

  const reducedMotion =
    typeof window !== 'undefined' &&
    window.matchMedia?.('(prefers-reduced-motion: reduce)').matches === true;

  const seconds = $derived(marqueeDurationSeconds(hidden));

  function measure() {
    if (box) hidden = Math.max(0, box.scrollWidth - box.clientWidth);
  }

  // Re-measure when the text changes…
  $effect(() => {
    void text;
    measure();
  });

  // …when the space it has changes (sidebar resized, window narrowed), and once
  // the web fonts land, since they change how wide the same text is.
  $effect(() => {
    if (!box || typeof ResizeObserver === 'undefined') return;
    const observer = new ResizeObserver(measure);
    observer.observe(box);
    document.fonts?.ready.then(measure);
    return () => observer.disconnect();
  });
</script>

<span
  bind:this={box}
  class="marquee"
  class:overflows={seconds > 0}
  style:--marquee-shift="-{hidden}px"
  style:--marquee-seconds="{seconds}s"
  title={reducedMotion && seconds > 0 ? text : undefined}
><span class="marquee-text">{text}</span></span>

<style>
  .marquee {
    display: block;
    min-width: 0;
    overflow: hidden;
    white-space: nowrap;
    text-overflow: ellipsis;
  }

  /* While moving, the ellipsis goes and the text becomes a box that can be
     shifted: `transform` does nothing on a plain inline span. It stays inline
     while still, because an ellipsis cannot cut inside an inline-block. */
  .marquee.overflows:hover,
  :global(:is(button, a, [role='button'], .marquee-host):is(:hover, :focus-visible))
    .marquee.overflows {
    text-overflow: clip;
  }

  .marquee.overflows:hover .marquee-text,
  :global(:is(button, a, [role='button'], .marquee-host):is(:hover, :focus-visible))
    .marquee.overflows
    .marquee-text {
    display: inline-block;
    animation: marquee-sway var(--marquee-seconds) ease-in-out infinite alternate;
  }

  /* Still for 15% at each end: keep in step with MARQUEE_HOLD in $lib/marquee.ts. */
  @keyframes marquee-sway {
    0%,
    15% {
      transform: translateX(0);
    }
    85%,
    100% {
      transform: translateX(var(--marquee-shift));
    }
  }

  @media (prefers-reduced-motion: reduce) {
    .marquee-text {
      animation: none !important;
    }
  }
</style>
