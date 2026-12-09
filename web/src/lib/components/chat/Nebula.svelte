<script lang="ts">
  import { app } from '$lib/stores/app.svelte';
  import { design } from '$lib/stores/design.svelte';
  import { copyFor } from '$lib/i18n';
  import {
    NEBULA_WAVE,
    boxFor,
    diagonalProgress,
    dotColor,
    dotGrid,
    dotRadius,
    dotRadiusBounds,
    nebulaMotion,
    nebulaPalette,
    parseHex,
    requestedAspect,
    stillRadius,
    wantsFrame,
    type NebulaDot,
  } from '$lib/nebula';

  // The wait before a generated picture, video or audio (lote 158): a fine
  // halftone of coloured dots, the size of the thing that is coming, with a
  // band of light crossing it on the diagonal. The dots swell and brighten at
  // the crest and settle behind it, and the whole field breathes slowly so it
  // never reads as a grid. No dependency, no WebGL: Canvas 2D, and nothing at
  // all while the tab is hidden or the box is scrolled away.
  let {
    kind = 'image',
    args = null,
    maxWidth = 420,
    maxHeight = 320,
  }: {
    /** Which generation is being waited for: it only changes the words. */
    kind?: 'image' | 'video' | 'audio';
    /** The call's arguments, as the client holds them: the request's aspect
     *  ratio comes from here, so the box is the shape of the picture. */
    args?: string | Record<string, unknown> | null;
    maxWidth?: number;
    maxHeight?: number;
  } = $props();

  const copy = $derived(copyFor(app.locale));
  const label = $derived(
    kind === 'video'
      ? copy.generatingVideo
      : kind === 'audio'
        ? copy.generatingAudio
        : copy.generatingImage,
  );
  const palette = $derived(nebulaPalette(app.theme, design));
  const box = $derived(boxFor(requestedAspect(args), maxWidth, maxHeight));

  /** Colour steps across the diagonal and size steps of the dots: the field is
   *  painted as one path per pair, not one path per dot. Size steps are enough
   *  that a dot growing does not jump from one brush to the next. */
  const COLOUR_STEPS = 8;
  const SIZE_STEPS = 10;

  let canvas = $state<HTMLCanvasElement | null>(null);
  let context: CanvasRenderingContext2D | null = null;
  let grid: NebulaDot[] = [];
  let colours: string[] = [];
  let width = 0;
  let height = 0;
  let ratio = 1;
  let raf = 0;
  let lastFrame = 0;
  /** The three conditions that stop the loop, kept in one place. */
  let reducedMotion = false;
  let hidden = false;
  let onScreen = true;

  const conditions = () => ({ reducedMotion, visible: !hidden, onScreen });

  function rgba(hex: string, alpha: number): string {
    const [r, g, b] = parseHex(hex);
    return `rgba(${r}, ${g}, ${b}, ${alpha})`;
  }

  /** One brush stroke per colour and size: two passes (a wide, faint halo and
   *  the dot itself) keep «glowing» cheap enough for a phone. */
  function paint(timeMs: number): void {
    if (!context || !(width > 0) || !(height > 0)) return;
    context.setTransform(ratio, 0, 0, ratio, 0, 0);
    context.clearRect(0, 0, width, height);

    const moving = nebulaMotion(conditions()) === 'running';
    const limits = dotRadiusBounds();
    const span = Math.max(0.0001, limits.max - limits.min);
    const batches = new Map<number, { points: number[]; radius: number; colour: string }>();

    for (const dot of grid) {
      const colourIndex = Math.min(
        COLOUR_STEPS - 1,
        Math.floor(diagonalProgress(dot.x, dot.y, width, height) * COLOUR_STEPS),
      );
      const radius = moving
        ? dotRadius(dot.x, dot.y, width, height, timeMs)
        : stillRadius();
      const sizeIndex = Math.round(((radius - limits.min) / span) * (SIZE_STEPS - 1));
      const key = colourIndex * SIZE_STEPS + sizeIndex;
      let batch = batches.get(key);
      if (!batch) {
        batch = {
          points: [],
          radius: limits.min + (sizeIndex / (SIZE_STEPS - 1)) * span,
          colour: colours[colourIndex] ?? palette.from,
        };
        batches.set(key, batch);
      }
      batch.points.push(dot.x, dot.y);
    }

    for (const batch of batches.values()) {
      // How lit a dot is follows how big it got: the crest glows, the rest
      // fades back into the card. With the wave off there is no crest to make
      // anything stand out, so the trama itself carries the light.
      const heat = (batch.radius - limits.min) / span;
      context.fillStyle = rgba(batch.colour, moving ? 0.03 + 0.09 * heat : 0.05);
      context.beginPath();
      for (let i = 0; i < batch.points.length; i += 2) {
        const x = batch.points[i];
        const y = batch.points[i + 1];
        context.moveTo(x + batch.radius * 2.1, y);
        context.arc(x, y, batch.radius * 2.1, 0, Math.PI * 2);
      }
      context.fill();

      context.fillStyle = rgba(batch.colour, moving ? 0.4 + 0.55 * heat : 0.62);
      context.beginPath();
      for (let i = 0; i < batch.points.length; i += 2) {
        const x = batch.points[i];
        const y = batch.points[i + 1];
        context.moveTo(x + batch.radius, y);
        context.arc(x, y, batch.radius, 0, Math.PI * 2);
      }
      context.fill();
    }
  }

  function frame(time: number): void {
    raf = 0;
    const motion = nebulaMotion(conditions());
    if (motion === 'idle') return;
    if (wantsFrame(lastFrame, time)) {
      paint(time);
      lastFrame = time;
    }
    if (motion === 'running') raf = requestAnimationFrame(frame);
  }

  /** Ask for frames again after anything that may have stopped them. */
  function kick(): void {
    if (raf) return;
    if (nebulaMotion(conditions()) === 'idle') return;
    raf = requestAnimationFrame(frame);
  }

  /** The canvas follows the box CSS gives it, in real pixels: without this the
   *  trama is soft on every screen with a scale factor. */
  function measure(): void {
    if (!canvas) return;
    // The layout size, not the painted rect: the row arrives with a scale
    // animation, and measuring inside it would leave the canvas smaller than
    // the box it fills forever (no resize would ever arrive to fix it).
    const nextWidth = Math.max(1, Math.round(canvas.offsetWidth));
    const nextHeight = Math.max(1, Math.round(canvas.offsetHeight));
    // A 3x phone is the top: the box is a picture, not a full screen, and the
    // dots are two or three CSS pixels wide.
    const nextRatio = Math.min(3, window.devicePixelRatio || 1);
    if (nextWidth === width && nextHeight === height && nextRatio === ratio) return;
    width = nextWidth;
    height = nextHeight;
    ratio = nextRatio;
    canvas.width = Math.round(width * ratio);
    canvas.height = Math.round(height * ratio);
    context = canvas.getContext('2d');
    grid = dotGrid(width, height);
    lastFrame = 0;
    paint(0);
    kick();
  }

  $effect(() => {
    const node = canvas;
    if (!node || typeof window === 'undefined') return;

    context = node.getContext('2d');

    const media =
      typeof window.matchMedia === 'function'
        ? window.matchMedia('(prefers-reduced-motion: reduce)')
        : null;
    reducedMotion = media?.matches ?? false;
    const onMediaChange = () => {
      reducedMotion = media?.matches ?? false;
      lastFrame = 0;
      paint(lastFrame);
      kick();
    };
    media?.addEventListener('change', onMediaChange);

    hidden = !!document.hidden;
    const onVisibility = () => {
      hidden = !!document.hidden;
      lastFrame = 0;
      // Back in view: one fresh frame, and the loop restarts from `kick`.
      if (!hidden) paint(performance.now());
      kick();
    };
    document.addEventListener('visibilitychange', onVisibility);

    // Out of the viewport is the same as hidden: the reader is not looking.
    let observer: IntersectionObserver | null = null;
    if (typeof IntersectionObserver !== 'undefined') {
      observer = new IntersectionObserver((entries) => {
        onScreen = entries[0]?.isIntersecting ?? true;
        if (onScreen) {
          lastFrame = 0;
          paint(performance.now());
        }
        kick();
      });
      observer.observe(node);
    }

    let resizes: ResizeObserver | null = null;
    if (typeof ResizeObserver !== 'undefined') {
      resizes = new ResizeObserver(() => measure());
      resizes.observe(node);
    }

    measure();
    kick();

    return () => {
      if (raf) cancelAnimationFrame(raf);
      raf = 0;
      media?.removeEventListener('change', onMediaChange);
      document.removeEventListener('visibilitychange', onVisibility);
      observer?.disconnect();
      resizes?.disconnect();
    };
  });

  // A theme or accent change repaints the whole field with the new tokens
  // without waiting for the next wave.
  $effect(() => {
    colours = Array.from({ length: COLOUR_STEPS }, (_, i) =>
      dotColor(palette, (i + 0.5) / COLOUR_STEPS),
    );
    lastFrame = 0;
    paint(performance.now());
    kick();
  });
</script>

<div
  class="nebula"
  role="img"
  aria-label={label}
  style:width="{box.width}px"
  style:aspect-ratio="{box.width} / {box.height}"
  data-nebula={kind}
>
  <canvas bind:this={canvas} aria-hidden="true"></canvas>
</div>

<style>
  /* The card the picture will land in: the same rectangle, the size the
     request asked for, so nothing moves when it arrives. */
  .nebula {
    position: relative;
    max-width: 100%;
    overflow: hidden;
    border-radius: var(--r-sm);
    border: 1px solid var(--border);
    background:
      radial-gradient(130% 130% at 18% 0%, var(--accent-glow), transparent 62%),
      var(--bg);
    box-shadow: inset 0 1px 0 color-mix(in srgb, var(--text) 4%, transparent);
  }
  .nebula canvas {
    position: absolute;
    inset: 0;
    width: 100%;
    height: 100%;
    display: block;
  }
</style>
