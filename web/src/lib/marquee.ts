// Pacing for text that ends in "…" when it does not fit and slowly sways to
// reveal the rest while it is hovered or focused (`MarqueeText.svelte`).

/** Reading pace while the text moves, in pixels per second. */
export const MARQUEE_PX_PER_SECOND = 35;

/** Share of each pass held still at either end, so both ends can be read. */
export const MARQUEE_HOLD = 0.15;

/** Below this a pass is a twitch, not something you can read. */
export const MARQUEE_MIN_SECONDS = 2;

/**
 * Seconds for one pass, from how many pixels of text are hidden. `0` means the
 * text fits and must not move at all.
 *
 * The pace is what stays fixed, not the duration: a fixed duration makes a long
 * title race past and a short one crawl.
 */
export function marqueeDurationSeconds(hiddenPx: number): number {
  if (!Number.isFinite(hiddenPx) || hiddenPx <= 0) return 0;
  const moving = hiddenPx / MARQUEE_PX_PER_SECOND;
  return Math.max(MARQUEE_MIN_SECONDS, moving / (1 - 2 * MARQUEE_HOLD));
}
