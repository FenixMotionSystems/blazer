/**
 * Web Worker that runs Python snippets with the vendored Pyodide.
 *
 * Classic worker (no bundler): loads /pyodide/pyodide.js via importScripts, so
 * the ~12 MB engine is only fetched the first time someone runs Python. It
 * lives in a worker — not the main thread — so `worker.terminate()` always
 * stops a runaway loop; the UI can never be frozen by model-written code.
 *
 * Protocol:
 *   in:  { code: string }
 *   out: { type: 'status',  text: 'loading' | 'running' }
 *        { type: 'stdout' | 'stderr', text: string }   (batched by Pyodide)
 *        { type: 'done', text: string }                (elapsed ms)
 *        { type: 'error', text: string }
 *
 * There is no stdin: `input()` raises OSError, same as ChatGPT's runner.
 * Interactive snippets are what the server-side PTY endpoint is for
 * (docs/web-run-endpoint-spec.md).
 */

let pyodideReady = null;

// Same output budget as the JS frame: stdout/stderr are capped, control
// messages never are. Without this, `while True: print(x)` drowns the main
// thread in postMessage and the Stop button becomes unclickable — terminate()
// only helps if the UI stays responsive enough to reach it.
const MAX_OUTPUT_LINES = 500;
let linesSent = 0;
let truncated = false;

function postOutput(type, text) {
  if (type === 'stdout' || type === 'stderr') {
    if (linesSent >= MAX_OUTPUT_LINES) {
      if (truncated) return;
      truncated = true;
      text = '… salida truncada tras ' + MAX_OUTPUT_LINES + ' líneas …';
      type = 'stderr';
    } else {
      linesSent++;
    }
  }
  postMessage({ type, text });
}

onmessage = async (event) => {
  const { code } = event.data || {};
  if (typeof code !== 'string') return;
  linesSent = 0;
  truncated = false;
  try {
    if (!pyodideReady) {
      postMessage({ type: 'status', text: 'loading' });
      importScripts('pyodide/pyodide.js');
      // indexURL is resolved against the worker script's own URL, so this also
      // works if the app is ever served under a subpath.
      pyodideReady = loadPyodide({ indexURL: 'pyodide/' });
    }
    const pyodide = await pyodideReady;
    pyodide.setStdout({ batched: (text) => postOutput('stdout', text) });
    pyodide.setStderr({ batched: (text) => postOutput('stderr', text) });
    postMessage({ type: 'status', text: 'running' });
    const t0 = performance.now();
    await pyodide.runPythonAsync(code);
    postMessage({ type: 'done', text: String(Math.round(performance.now() - t0)) });
  } catch (err) {
    postMessage({ type: 'error', text: String((err && err.message) || err) });
  }
};
