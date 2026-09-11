/**
 * Make a sandboxed canvas preview report its own failures.
 *
 * The preview runs model-written HTML in an iframe with `sandbox="allow-scripts"`
 * and no `allow-same-origin`, so the page it renders sits in a null origin and
 * cannot reach the app's session. That isolation is not negotiable — but it also
 * means several ordinary browser APIs throw. `localStorage` is the common one: a
 * game that saves a high score dies on its first line, the panel shows an empty
 * box, and the only way to find out why is to open DevTools.
 *
 * The parent cannot read into a null-origin frame, so the frame has to speak
 * first. This preamble posts any uncaught error up, and the panel shows it.
 * Text only, and the listener must treat it as text: the frame is precisely the
 * thing being contained.
 *
 * The preamble also carries an in-memory storage shim (STORAGE_SHIM_JS below)
 * so a script that touches `localStorage` does not die on its first line. The
 * store lasts only until the frame reloads — a game keeps its high score for
 * the session of that render and loses it when the panel re-renders. That is
 * intentional, not a bug: the preview panel is not a persistence layer, and
 * real persistence is exactly what the null origin exists to deny.
 */

export const CANVAS_ERROR_MESSAGE = 'blazer:canvas-error';

export interface CanvasErrorReport {
  type: typeof CANVAS_ERROR_MESSAGE;
  message: string;
}

/** Recognise a report without trusting anything else in the message. */
export function parseCanvasErrorReport(data: unknown): string | null {
  if (typeof data !== 'object' || data === null) return null;
  const candidate = data as Record<string, unknown>;
  if (candidate.type !== CANVAS_ERROR_MESSAGE) return null;
  const message = candidate.message;
  if (typeof message !== 'string') return null;
  const trimmed = message.trim();
  if (!trimmed) return null;
  // Bounded: an error thrown in a loop must not stream megabytes into the panel.
  return trimmed.slice(0, 400);
}

/**
 * In-memory `Storage` stand-in for the null-origin frame.
 *
 * The trap: in a sandboxed iframe without `allow-same-origin`, `localStorage`
 * and `sessionStorage` are NOT undefined — they are accessors on
 * Window.prototype whose getter throws SecurityError on access. A plain
 * `window.localStorage = {...}` assignment does not shadow an inherited
 * accessor, so the shim must install an own data property with
 * `Object.defineProperty` on the window object itself.
 *
 * Detection, not blind install: probe the accessor first, and only replace it
 * when the access throws. If this preview is ever served from a real origin
 * with working storage, the native implementation is left untouched.
 */
export const STORAGE_SHIM_JS = `(function(){
  function makeStorage(){
    var data = new Map();
    return {
      get length(){ return data.size; },
      key: function(index){
        var keys = Array.from(data.keys());
        return index >= 0 && index < keys.length ? keys[index] : null;
      },
      getItem: function(k){ k = String(k); return data.has(k) ? data.get(k) : null; },
      setItem: function(k, v){ data.set(String(k), String(v)); },
      removeItem: function(k){ data.delete(String(k)); },
      clear: function(){ data.clear(); }
    };
  }
  function isBlocked(name){
    try {
      var probe = window[name];
      probe.getItem('__blazer_probe__');
      return false;
    } catch (e) {
      return true;
    }
  }
  var names = ['localStorage', 'sessionStorage'];
  for (var i = 0; i < names.length; i++) {
    var name = names[i];
    if (!isBlocked(name)) continue;
    try {
      Object.defineProperty(window, name, {
        value: makeStorage(),
        writable: true,
        enumerable: true,
        configurable: true
      });
    } catch (e) {}
  }
})();`;

/**
 * Message the parent sends to ask the frame to print itself.
 *
 * Printing is how "Exportar a PDF" works: the browser's own print dialog
 * already renders the sheet exactly as shown and lets the reader choose paper
 * size and margins — a server-side PDF would mean dragging LaTeX into the
 * image for a worse result. The parent cannot call `print()` on a null-origin
 * frame, so it asks and the frame obliges. The frame's sandbox needs
 * `allow-modals` for `print()` to do anything at all.
 */
export const CANVAS_PRINT_MESSAGE = 'blazer:canvas-print';

/** Message the parent sends to scroll the frame to a section anchor.
 *
 *  The section index lives outside the frame — it is built from the markdown
 *  source, because a null-origin frame's DOM cannot be read from here. So the
 *  index asks, and the frame scrolls itself. */
export const CANVAS_SCROLL_MESSAGE = 'blazer:canvas-scroll';

/** Message the frame sends up as the reader scrolls past a heading.
 *
 *  Without it the index can only highlight whatever was last clicked, which
 *  is a claim about where the reader is that stops being true the moment they
 *  scroll. The frame is the only thing that knows, so the frame reports. */
export const CANVAS_SECTION_MESSAGE = 'blazer:canvas-section';

/** Recognise a section report without trusting the rest of the message. */
export function parseCanvasSectionReport(data: unknown): string | null {
  if (typeof data !== 'object' || data === null) return null;
  const candidate = data as Record<string, unknown>;
  if (candidate.type !== CANVAS_SECTION_MESSAGE) return null;
  const id = candidate.id;
  if (typeof id !== 'string') return null;
  const trimmed = id.trim();
  // An id is a slug this app generated; bound it and let the caller match it
  // against the index it already has rather than trusting it as a selector.
  return trimmed && trimmed.length <= 80 ? trimmed : null;
}

const PRINT_BRIDGE = `<script>(function(){
  addEventListener('message', function(e){
    if (e.source !== parent) return;
    var d = e.data;
    if (!d) return;
    if (d.type === ${JSON.stringify(CANVAS_PRINT_MESSAGE)}) {
      try { window.focus(); window.print(); } catch (err) {}
      return;
    }
    if (d.type === ${JSON.stringify(CANVAS_SCROLL_MESSAGE)}) {
      try {
        var el = document.getElementById(String(d.id));
        if (el) el.scrollIntoView({ behavior: 'smooth', block: 'start' });
      } catch (err) {}
    }
  });

  // Report the section the reader is in. Plain scroll maths rather than an
  // IntersectionObserver: the question is "which heading is the last one
  // above the fold", and an observer answers a different question (which are
  // visible) that needs the same maths afterwards anyway.
  function currentSection(){
    var heads = document.querySelectorAll('h1[id],h2[id],h3[id]');
    var found = null;
    for (var i = 0; i < heads.length; i++) {
      if (heads[i].getBoundingClientRect().top <= 120) found = heads[i].id;
      else break;
    }
    return found || (heads[0] ? heads[0].id : null);
  }
  var last = null, queued = false;
  function tell(){
    queued = false;
    var id = currentSection();
    if (!id || id === last) return;
    last = id;
    try { parent.postMessage({ type: ${JSON.stringify(CANVAS_SECTION_MESSAGE)}, id: id }, '*'); } catch (e) {}
  }
  addEventListener('scroll', function(){
    // Coalesced to one report per frame: a scroll fires far more often than
    // the index can usefully change.
    if (queued) return;
    queued = true;
    requestAnimationFrame(tell);
  }, { passive: true });
  addEventListener('load', tell);
})();</script>`;

const STORAGE_SHIM = `<script>${STORAGE_SHIM_JS}</script>`;

const REPORTER = `<script>(function(){
  var sent = 0;
  function report(text){
    if (sent >= 3) return;
    sent++;
    try { parent.postMessage({ type: ${JSON.stringify(CANVAS_ERROR_MESSAGE)}, message: String(text) }, '*'); } catch (e) {}
  }
  addEventListener('error', function(e){
    var where = e.lineno ? ' (line ' + e.lineno + ')' : '';
    report((e.message || 'Script error') + where);
  });
  addEventListener('unhandledrejection', function(e){
    var reason = e.reason && e.reason.message ? e.reason.message : e.reason;
    report('Unhandled promise rejection: ' + reason);
  });
})();</script>`;

/**
 * Put the preamble ahead of the document's own scripts.
 *
 * The storage shim goes first — a script that touches `localStorage` on its
 * first line must survive long enough for the reporter to matter — and the
 * reporter rides right behind it, before any document script: an error thrown
 * by the first inline script is exactly the case worth catching. The pair goes
 * immediately after `<head>` when there is one, after `<html>` when there is
 * not, and at the very front for a fragment. Never before `<!DOCTYPE html>`:
 * that would drop the document into quirks mode and change how the model's own
 * layout renders.
 */
export function injectErrorReporter(html: string): string {
  if (!html) return html;

  const preamble = STORAGE_SHIM + REPORTER + PRINT_BRIDGE;

  const head = html.match(/<head\b[^>]*>/i);
  if (head?.index !== undefined) {
    const at = head.index + head[0].length;
    return html.slice(0, at) + preamble + html.slice(at);
  }

  const htmlTag = html.match(/<html\b[^>]*>/i);
  if (htmlTag?.index !== undefined) {
    const at = htmlTag.index + htmlTag[0].length;
    return html.slice(0, at) + preamble + html.slice(at);
  }

  const doctype = html.match(/<!doctype[^>]*>/i);
  if (doctype?.index !== undefined) {
    const at = doctype.index + doctype[0].length;
    return html.slice(0, at) + preamble + html.slice(at);
  }

  return preamble + html;
}
