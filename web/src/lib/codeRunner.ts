/**
 * ChatGPT-style "Ejecutar" for fenced code blocks — engine side.
 *
 * Two engines, with DELIBERATELY different containment — do not read this as
 * "both are null-origin", because they are not:
 *
 *  - JavaScript runs in a hidden iframe with `sandbox="allow-scripts"` and NO
 *    allow-same-origin: a true null origin, the same containment as the
 *    canvas preview. Model-written code cannot reach the app's session, and
 *    whatever it prints comes back only as postMessage text (see
 *    parseRunOutput, which trusts nothing else in the message).
 *
 *  - Python runs in a Web Worker driving a vendored Pyodide — and a worker
 *    shares the APP'S origin. That is a real asymmetry with the iframe, not a
 *    detail. It is not exploitable today: the session token lives in
 *    localStorage (invisible to workers), the app sets no cookies and uses no
 *    IndexedDB, and the server rejects tokenless calls outright. But if auth
 *    ever moves to cookies or anything sensitive lands in IndexedDB, this
 *    engine must move behind the separate origin first (the one deferred to
 *    the blazer-server work) — the iframe pattern is the template.
 *
 *    What the worker model DOES buy: terminate() always stops a runaway loop,
 *    and the ~12 MB engine loads lazily on first Python run. There is no
 *    stdin: `input()` raises, exactly like ChatGPT's runner. Interactive
 *    snippets are what the (future) server-side PTY endpoint is for — see
 *    docs/web-run-endpoint-spec.md.
 */

export type RunnableLang = 'js' | 'python';

/** Normalise a fence language tag to an engine, or null when not runnable. */
export function normalizeRunnableLang(lang: string | undefined): RunnableLang | null {
  const tag = (lang ?? '').trim().toLowerCase();
  if (['js', 'javascript', 'mjs', 'cjs', 'node'].includes(tag)) return 'js';
  if (['py', 'python', 'python3'].includes(tag)) return 'python';
  return null;
}

export const RUN_MESSAGE_TYPE = 'blazer:code-run';

/** A `print` in a render loop must not stream megabytes into the panel. */
export const MAX_OUTPUT_LINE_CHARS = 1000;
export const MAX_OUTPUT_LINES = 500;

export interface RunOutput {
  kind: 'stdout' | 'stderr' | 'error';
  text: string;
}

/** Recognise a run-output message without trusting anything else in it. */
export function parseRunOutput(data: unknown): RunOutput | null {
  if (typeof data !== 'object' || data === null) return null;
  const candidate = data as Record<string, unknown>;
  if (candidate.type !== RUN_MESSAGE_TYPE) return null;
  const kind = candidate.kind;
  if (kind !== 'stdout' && kind !== 'stderr' && kind !== 'error') return null;
  const text = candidate.text;
  if (typeof text !== 'string') return null;
  const trimmed = text.replace(/\s+$/, '');
  if (!trimmed) return null;
  return { kind, text: trimmed.slice(0, MAX_OUTPUT_LINE_CHARS) };
}

/** Parent → frame message carrying the next snippet for the hot JS env. */
export const EXEC_MESSAGE_TYPE = 'blazer:code-run-exec';

/**
 * Pull every runnable fenced block from a markdown text, in order. Used by the
 * auto-run path (run the newest block when a message completes) and by any
 * "send all to the runner" flow. Unclosed fences (mid-stream) don't match.
 */
export function extractRunnableBlocks(
  markdownText: string,
): { engine: RunnableLang; code: string }[] {
  const blocks: { engine: RunnableLang; code: string }[] = [];
  const fence = /```(\w+)?\n([\s\S]*?)```/g;
  let match;
  while ((match = fence.exec(markdownText)) !== null) {
    const engine = normalizeRunnableLang(match[1]);
    if (!engine) continue;
    const code = match[2].trim();
    if (code) blocks.push({ engine, code });
  }
  return blocks;
}

/**
 * The hot JS environment: a persistent REPL document for the sandboxed iframe.
 *
 * Unlike a one-shot run doc, this embeds no user code — it installs the
 * console/error capture and then listens for snippets the parent posts in
 * (EXEC_MESSAGE_TYPE). Because the frame stays alive between runs, top-level
 * state survives: `var x = 1` in one block is visible in the next. (`let` and
 * `const` are scoped to each eval and do NOT persist — use `var` or a plain
 * assignment when you want a notebook-style variable. Same caveat Jupyter
 * users know; documented here so nobody files it as a bug.)
 *
 * The exec handler only trusts messages coming from the parent window, and
 * code arrives via postMessage, never interpolated into HTML — so there is no
 * script-escaping problem here at all.
 */
export function buildJsReplHtml(): string {
  return `<!DOCTYPE html><html><head><meta charset="utf-8"><script>(function(){
  var lines = 0;
  var truncated = false;
  function post(kind, text){
    // The budget applies to bulk output ONLY. Control messages (done, error,
    // ready) always get through: a 600-line print loop must not swallow the
    // 'done' that stops the spinner, and a flood followed by a throw must
    // surface the error — a silent dead panel is the canvas bug all over.
    if (kind === 'stdout' || kind === 'stderr') {
      if (lines >= ${MAX_OUTPUT_LINES}) {
        if (truncated) return;
        truncated = true;
        text = '… salida truncada tras ${MAX_OUTPUT_LINES} líneas …';
      } else {
        lines++;
      }
    }
    try { parent.postMessage({ type: ${JSON.stringify(RUN_MESSAGE_TYPE)}, kind: kind, text: String(text) }, '*'); } catch (e) {}
  }
  function fmt(args){
    var parts = [];
    for (var i = 0; i < args.length; i++) {
      var a = args[i];
      try { parts.push(typeof a === 'object' && a !== null ? JSON.stringify(a) : String(a)); }
      catch (e) { parts.push(String(a)); }
    }
    return parts.join(' ');
  }
  ['log', 'info', 'debug'].forEach(function(m){ console[m] = function(){ post('stdout', fmt(arguments)); }; });
  ['warn', 'error'].forEach(function(m){ console[m] = function(){ post('stderr', fmt(arguments)); }; });
  addEventListener('error', function(e){ post('error', e.message || 'Script error'); });
  addEventListener('unhandledrejection', function(e){
    var reason = e.reason && e.reason.message ? e.reason.message : e.reason;
    post('error', 'Unhandled promise rejection: ' + reason);
  });
  addEventListener('message', function(e){
    if (e.source !== parent) return;
    var d = e.data;
    if (!d || d.type !== ${JSON.stringify(EXEC_MESSAGE_TYPE)} || typeof d.code !== 'string') return;
    lines = 0;
    truncated = false;
    var t0 = performance.now();
    try { (0, eval)(d.code); }
    catch (err) { post('error', String(err && err.message || err)); }
    post('done', String(Math.round(performance.now() - t0)));
  });
  parent.postMessage({ type: ${JSON.stringify(RUN_MESSAGE_TYPE)}, kind: 'ready', text: '' }, '*');
})();</script></head><body></body></html>`;
}
