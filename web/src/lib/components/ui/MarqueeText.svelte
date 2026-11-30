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
  import { shouldTypeOn, typedPrefix } from '$lib/typewriter';

  // `typewriter`: a new text for the same thing (a conversation's title
  // arriving) is typed in letter by letter instead of swapped at once.
  let { text, typewriter = false }: { text: string; typewriter?: boolean } = $props();

  let shown = $state('');
  let typing = $state(false);
  let previous: string | undefined;

  let box: HTMLSpanElement | undefined = $state();
  let hidden = $state(0);

  const reducedMotion =
    typeof window !== 'undefined' &&
    window.matchMedia?.('(prefers-reduced-motion: reduce)').matches === true;

  const seconds = $derived(marqueeDurationSeconds(hidden));

  function measure() {
    if (box) hidden = Math.max(0, box.scrollWidth - box.clientWidth);
  }

  // What is on screen: the text itself, or the part of it typed so far.
  $effect(() => {
    const next = text;
    const type = typewriter && !reducedMotion && shouldTypeOn(previous, next);
    previous = next;
    if (!type) {
      shown = next;
      typing = false;
      return;
    }
    const start = performance.now();
    let frame = 0;
    // A local, not `shown`: reading state here would make this effect depend
    // on what it writes and restart itself every frame.
    const step = () => {
      const typed = typedPrefix(next, performance.now() - start);
      shown = typed;
      typing = typed !== next;
      if (typed !== next) frame = requestAnimationFrame(step);
    };
    step();
    return () => cancelAnimationFrame(frame);
  });

  // Re-measure when the text changes…
  $effect(() => {
    void shown;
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
><span class="marquee-text" class:typing>{shown}</span></span>

<style>
  /* The caret while a title is being typed. */
  .marquee-text.typing::after {
    content: '▍';
    margin-left: 1px;
    opacity: 0.7;
    animation: typewriter-caret 0.5s steps(1) infinite;
  }

  @keyframes typewriter-caret {
    50% {
      opacity: 0;
    }
  }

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
