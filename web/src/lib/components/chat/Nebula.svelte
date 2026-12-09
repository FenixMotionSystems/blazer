<script lang="ts">
  import { app } from '$lib/stores/app.svelte';
  import { design } from '$lib/stores/design.svelte';
  import { copyFor } from '$lib/i18n';
  import {
    MIST_SCALE,
    NEBULA_CONDENSE_MS,
    boxFor,
    dotColor,
    mistPixels,
    nebulaField,
    nebulaMotion,
    nebulaPalette,
    parseHex,
    particleAt,
    requestedAspect,
    stillDot,
    wantsFrame,
    type NebulaDotState,
    type NebulaParticle,
  } from '$lib/nebula';

  // The wait before a generated picture, video or audio (lotes 158 and 165):
  // not a grid — a cloud. Particles of uneven size and colour, irregularly
  // placed, carried by a curl-noise field that evolves on its own, with zones
  // that condense and dissolve and sparks that light up and go out. When the
  // media arrives the card flips `revealing`: the cloud drains into the middle
  // over NEBULA_CONDENSE_MS while the picture fades in behind it.
  //
  // No dependency, no WebGL: Canvas 2D, and nothing at all while the tab is
  // hidden or the box is scrolled away.
  let {
    kind = 'image',
    args = null,
    maxWidth = 420,
    maxHeight = 320,
    revealing = false,
  }: {
    /** Which generation is being waited for: it only changes the words. */
    kind?: 'image' | 'video' | 'audio';
    /** The call's arguments, as the client holds them: the request's aspect
     *  ratio comes from here, so the box is the shape of the picture. */
    args?: string | Record<string, unknown> | null;
    maxWidth?: number;
    maxHeight?: number;
    /** The media has landed: the cloud condenses and is done. */
    revealing?: boolean;
  } = $props();

  const fieldSeed = Math.floor(Math.random() * 0x1_0000_0000);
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

  /** Colour, size and brightness steps: a frame is one path per combination,
   *  not one path per particle. */
  const COLOUR_STEPS = 8;
  const SIZE_STEPS = 6;
  const ALPHA_STEPS = 3;

  let canvas = $state<HTMLCanvasElement | null>(null);
  let context: CanvasRenderingContext2D | null = null;
  let particles: NebulaParticle[] = [];
  let colours: string[] = [];
  let maxRadius = 1;
  let width = 0;
  let height = 0;
  let ratio = 1;
  let raf = 0;
  let lastFrame = 0;
  /** The mist behind the particles: a tiny canvas, stretched. */
  let mist: HTMLCanvasElement | null = null;
  let mistContext: CanvasRenderingContext2D | null = null;
  let lastMist = -Infinity;
  /** The mist changes slowly; repainting it every frame would be waste. */
  const MIST_REFRESH_MS = 110;
  /** When the condensation started, or 0 while nothing has landed. */
  let revealStart = 0;
  let reducedMotion = false;
  let hidden = false;
  let onScreen = true;

  const conditions = () => ({ reducedMotion, visible: !hidden, onScreen });

  function rgba(hex: string, alpha: number): string {
    const [r, g, b] = parseHex(hex);
    return `rgba(${r}, ${g}, ${b}, ${alpha})`;
  }

  /** 0 → the cloud is whole, 1 → it is the picture. With reduced motion there
   *  is no animation: it is over as soon as it starts. */
  function revealAmount(now: number): number {
    if (!revealing) return 0;
    if (reducedMotion || !revealStart) return reducedMotion ? 1 : 0;
    return Math.min(1, Math.max(0, (now - revealStart) / NEBULA_CONDENSE_MS));
  }

  /** Repaint the mist canvas if enough time has passed. `force` is for the
   *  first frame, a theme change or a resize, where waiting would show the
   *  previous field for a moment. */
  function paintMist(timeMs: number, force = false): void {
    if (!mist || !mistContext) return;
    if (!force && timeMs - lastMist < MIST_REFRESH_MS) return;
    lastMist = timeMs;
    const pixels = mistPixels(mist.width, mist.height, timeMs, palette);
    mistContext.putImageData(new ImageData(pixels, mist.width, mist.height), 0, 0);
  }

  /** One stroke per colour, size and brightness. Two passes — a wide, faint
   *  halo and the dot itself — keep «glowing» cheap enough for a phone. */
  function paint(timeMs: number): void {
    if (!context || !(width > 0) || !(height > 0)) return;
    context.setTransform(ratio, 0, 0, ratio, 0, 0);
    context.clearRect(0, 0, width, height);

    const still = nebulaMotion(conditions()) !== 'running';
    const reveal = still ? 0 : revealAmount(timeMs);

    // The gas first, stretched from its own tiny canvas: the smoothing is the
    // whole trick, and it costs a fortieth of the pixels.
    if (reveal < 1) {
      paintMist(still ? 0 : timeMs, still || lastMist < 0);
      if (mist) {
        context.globalAlpha = 1 - reveal;
        context.imageSmoothingEnabled = true;
        context.drawImage(mist, 0, 0, width, height);
        context.globalAlpha = 1;
      }
    }

    const batches = new Map<
      number,
      { points: number[]; radius: number; colour: string; alpha: number }
    >();

    for (const particle of particles) {
      const dot: NebulaDotState = still
        ? stillDot(particle)
        : particleAt(particle, width, height, timeMs, reveal);
      if (!(dot.radius > 0.05) || !(dot.alpha > 0.01)) continue;
      const colourIndex = Math.min(COLOUR_STEPS - 1, Math.floor(dot.tint * COLOUR_STEPS));
      const sizeIndex = Math.min(
        SIZE_STEPS - 1,
        Math.floor((dot.radius / maxRadius) * SIZE_STEPS),
      );
      const alphaIndex = Math.min(ALPHA_STEPS - 1, Math.floor(dot.alpha * ALPHA_STEPS));
      const key = (colourIndex * SIZE_STEPS + sizeIndex) * ALPHA_STEPS + alphaIndex;
      let batch = batches.get(key);
      if (!batch) {
        batch = {
          points: [],
          // The middle of the step, so a particle that grows does not jump
          // from one brush to the next.
          radius: ((sizeIndex + 0.5) / SIZE_STEPS) * maxRadius,
          colour: colours[colourIndex] ?? palette.from,
          alpha: (alphaIndex + 0.5) / ALPHA_STEPS,
        };
        batches.set(key, batch);
      }
      batch.points.push(dot.x, dot.y);
    }

    for (const batch of batches.values()) {
      // The halo is much wider and much fainter than the particle: that is
      // what turns a field of dots into patches of light where they clump.
      context.fillStyle = rgba(batch.colour, batch.alpha * 0.1);
      context.beginPath();
      for (let i = 0; i < batch.points.length; i += 2) {
        const x = batch.points[i];
        const y = batch.points[i + 1];
        context.moveTo(x + batch.radius * 3.6, y);
        context.arc(x, y, batch.radius * 3.6, 0, Math.PI * 2);
      }
      context.fill();

      context.fillStyle = rgba(batch.colour, 0.18 + 0.72 * batch.alpha);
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
    // Condensed into the picture: the card is about to hide this box, and
    // there is nothing left to animate.
    if (motion === 'running' && revealAmount(time) >= 1) return;
    if (motion === 'running') raf = requestAnimationFrame(frame);
  }

  /** Ask for frames again after anything that may have stopped them. */
  function kick(): void {
    if (raf) return;
    if (nebulaMotion(conditions()) === 'idle') return;
    raf = requestAnimationFrame(frame);
  }

  /** The canvas follows the box CSS gives it, in real pixels: without this the
   *  cloud is soft on every screen with a scale factor. */
  function measure(): void {
    if (!canvas) return;
    // The layout size, not the painted rect: the row arrives with a scale
    // animation, and measuring inside it would leave the canvas smaller than
    // the box it fills forever (no resize would ever arrive to fix it).
    const nextWidth = Math.max(1, Math.round(canvas.offsetWidth));
    const nextHeight = Math.max(1, Math.round(canvas.offsetHeight));
    // A 3x phone is the top: the box is a picture, not a full screen, and the
    // particles are one or two CSS pixels wide.
    const nextRatio = Math.min(3, window.devicePixelRatio || 1);
    if (nextWidth === width && nextHeight === height && nextRatio === ratio) return;
    width = nextWidth;
    height = nextHeight;
    ratio = nextRatio;
    canvas.width = Math.round(width * ratio);
    canvas.height = Math.round(height * ratio);
    context = canvas.getContext('2d');
    // The mist is its own, tiny canvas: one pixel per MIST_SCALE of box, and
    // the browser's own smoothing does the blur when it is stretched back up.
    mist = document.createElement('canvas');
    mist.width = Math.max(1, Math.ceil(width / MIST_SCALE));
    mist.height = Math.max(1, Math.ceil(height / MIST_SCALE));
    mistContext = mist.getContext('2d');
    lastMist = -Infinity;
    // A fresh seed per nebula: two generations in a row must not draw the
    // same cloud, and a resize keeps the one this card already has.
    particles = nebulaField(width, height, { seed: fieldSeed });
    maxRadius = particles.reduce((tallest, p) => Math.max(tallest, p.size), 1) * 1.6;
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
      paint(performance.now());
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
  // without waiting for the next frame of wind.
  $effect(() => {
    colours = Array.from({ length: COLOUR_STEPS }, (_, i) =>
      dotColor(palette, (i + 0.5) / COLOUR_STEPS),
    );
    // The gas carries the theme too: a new accent has to reach the mist, not
    // just the specks.
    lastMist = -Infinity;
    lastFrame = 0;
    paint(performance.now());
    kick();
  });

  // The media landed: the cloud starts draining into it.
  $effect(() => {
    if (!revealing) return;
    revealStart = reducedMotion ? 1 : performance.now();
    lastFrame = 0;
    paint(performance.now());
    kick();
  });
</script>

<div
  class="nebula"
  class:revealing
  role="img"
  aria-label={label}
  style:width="{box.width}px"
  style:aspect-ratio="{box.width} / {box.height}"
  data-nebula={kind}
>
  <canvas bind:this={canvas} aria-hidden="true"></canvas>
</div>

<style>
  /* The box the picture will land in: the same rectangle, the size the
     request asked for, so nothing moves when it arrives. */
  .nebula {
    position: relative;
    max-width: 100%;
    overflow: hidden;
    border-radius: var(--r-sm);
    border: 1px solid var(--border);
    transition: border-color 500ms ease-out;
  }
  /* The card's own surface, in a layer of its own: when the media lands it
     fades away, so the picture shows through and the particles condense over
     it instead of vanishing in one frame. */
  .nebula::before {
    content: '';
    position: absolute;
    inset: 0;
    background:
      radial-gradient(130% 130% at 18% 0%, var(--accent-glow), transparent 62%),
      var(--bg);
    box-shadow: inset 0 1px 0 color-mix(in srgb, var(--text) 4%, transparent);
    transition: opacity 600ms ease-out;
  }
  .nebula.revealing {
    border-color: transparent;
  }
  .nebula.revealing::before {
    opacity: 0;
  }
  .nebula canvas {
    position: absolute;
    inset: 0;
    width: 100%;
    height: 100%;
    display: block;
  }
</style>
