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
 * Put the reporter ahead of the document's own scripts.
 *
 * It has to run first — an error thrown by the first inline script is exactly
 * the case worth catching — so it goes immediately after `<head>` when there is
 * one, after `<html>` when there is not, and at the very front for a fragment.
 * Never before `<!DOCTYPE html>`: that would drop the document into quirks mode
 * and change how the model's own layout renders.
 */
export function injectErrorReporter(html: string): string {
  if (!html) return html;

  const head = html.match(/<head\b[^>]*>/i);
  if (head?.index !== undefined) {
    const at = head.index + head[0].length;
    return html.slice(0, at) + REPORTER + html.slice(at);
  }

  const htmlTag = html.match(/<html\b[^>]*>/i);
  if (htmlTag?.index !== undefined) {
    const at = htmlTag.index + htmlTag[0].length;
    return html.slice(0, at) + REPORTER + html.slice(at);
  }

  const doctype = html.match(/<!doctype[^>]*>/i);
  if (doctype?.index !== undefined) {
    const at = doctype.index + doctype[0].length;
    return html.slice(0, at) + REPORTER + html.slice(at);
  }

  return REPORTER + html;
}
