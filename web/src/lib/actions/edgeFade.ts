import { fadeEdges } from '$lib/scrollEdges';

/**
 * Marks both edges of a row that scrolls sideways with what is still hidden
 * behind them (`data-fade-start` / `data-fade-end`), so the global sheet lights
 * up the gradient on that side (see app.css, "Say there is more").
 *
 * Until lot 172 the provider row of the models modal and the section bar of
 * Settings scrolled in silence: the last tab appeared clipped and nothing said
 * there was anything behind it.
 */
export function edgeFade(node: HTMLElement) {
  const sync = () => {
    const { start, end } = fadeEdges(node.scrollLeft, node.scrollWidth, node.clientWidth);
    node.dataset.fadeStart = start ? '1' : '0';
    node.dataset.fadeEnd = end ? '1' : '0';
  };

  // `ResizeObserver` rather than a window `resize`: the box changes without the
  // window changing (the sidebar opens, the list of tabs grows when the
  // providers arrive), and the gradient has to follow it.
  const observer = new ResizeObserver(sync);
  observer.observe(node);
  node.addEventListener('scroll', sync, { passive: true });
  // The first measurement goes after the first paint: on mount the tabs have no
  // width yet.
  requestAnimationFrame(sync);

  return {
    destroy() {
      observer.disconnect();
      node.removeEventListener('scroll', sync);
    },
  };
}
