// The two flags of a row that scrolls sideways: is there anything left on the
// left, and anything left on the right. Pure logic (no Svelte) because that is
// the only thing that has to be right: the `edgeFade` action writes them on the
// element and the global sheet paints the edge gradient from them.

/** One pixel of slack: scrollWidth and scrollLeft come rounded, and an edge
 *  that stays half a pixel away flickers just as the row reaches its end. */
const SLACK = 1;

export interface FadeEdges {
  /** There is hidden content on the left. */
  start: boolean;
  /** There is hidden content on the right. */
  end: boolean;
}

/** Which edges still have more behind, for a box of `clientWidth` scrolled
 *  `scrollLeft` over content that is `scrollWidth` wide. */
export function fadeEdges(scrollLeft: number, scrollWidth: number, clientWidth: number): FadeEdges {
  const max = Math.max(0, scrollWidth - clientWidth);
  if (max <= SLACK) return { start: false, end: false };
  return {
    start: scrollLeft > SLACK,
    end: scrollLeft < max - SLACK,
  };
}
