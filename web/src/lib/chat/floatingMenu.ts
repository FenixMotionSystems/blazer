/** The box of a selection on screen, in viewport coordinates. */
export interface Rect {
  top: number;
  bottom: number;
  left: number;
  right: number;
}

/** Where a floating button goes, in viewport coordinates. */
export interface Point {
  x: number;
  y: number;
}

/** The gap kept between the selection and the button, and the margin kept to
 *  the screen edges. */
const GAP = 8;
const MARGIN = 8;

/**
 * Where the floating «Citar / Pregunta aparte» button goes for a selection.
 *
 * Above the selection by default — a mouse selection is usually read top-down
 * and the button must not cover the words. Below when there is no room above,
 * and above again when there is no room below either. A touch screen asks for
 * below from the start: the system's own selection menu opens above the
 * selection, and the two must not fight for the same pixels. Whatever the
 * choice, the button is clamped inside the viewport.
 */
export function placeFloating(
  rect: Rect,
  viewportWidth: number,
  viewportHeight: number,
  buttonWidth: number,
  buttonHeight: number,
  preferBelow: boolean,
): Point {
  const centerX = (rect.left + rect.right) / 2;
  const x = clamp(centerX - buttonWidth / 2, MARGIN, viewportWidth - buttonWidth - MARGIN);

  const above = rect.top - buttonHeight - GAP;
  const below = rect.bottom + GAP;
  const fitsAbove = above >= MARGIN;
  const fitsBelow = below + buttonHeight <= viewportHeight - MARGIN;

  let y: number;
  if (preferBelow) {
    y = fitsBelow ? below : fitsAbove ? above : below;
  } else {
    y = fitsAbove ? above : fitsBelow ? below : above;
  }
  y = clamp(y, MARGIN, Math.max(MARGIN, viewportHeight - buttonHeight - MARGIN));
  return { x, y };
}

function clamp(value: number, min: number, max: number): number {
  return Math.min(Math.max(value, min), Math.max(min, max));
}
