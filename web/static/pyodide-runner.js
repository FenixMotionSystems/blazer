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

onmessage = async (event) => {
  const { code } = event.data || {};
  if (typeof code !== 'string') return;
  try {
    if (!pyodideReady) {
      postMessage({ type: 'status', text: 'loading' });
      importScripts('pyodide/pyodide.js');
      // indexURL is resolved against the worker script's own URL, so this also
      // works if the app is ever served under a subpath.
      pyodideReady = loadPyodide({ indexURL: 'pyodide/' });
    }
    const pyodide = await pyodideReady;
    pyodide.setStdout({ batched: (text) => postMessage({ type: 'stdout', text }) });
    pyodide.setStderr({ batched: (text) => postMessage({ type: 'stderr', text }) });
    postMessage({ type: 'status', text: 'running' });
    const t0 = performance.now();
    await pyodide.runPythonAsync(code);
    postMessage({ type: 'done', text: String(Math.round(performance.now() - t0)) });
  } catch (err) {
    postMessage({ type: 'error', text: String((err && err.message) || err) });
  }
};
