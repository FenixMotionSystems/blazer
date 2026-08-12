/**
 * The runner panel's state: persistent ("hot") execution environments with a
 * shared transcript, notebook-style.
 *
 * Hot, not one-shot: the JS iframe and the Pyodide worker stay alive between
 * runs, so a variable set by one block is still there for the next — the
 * "entorno de ejecución en caliente". Reset throws the environment away and
 * starts clean. Envs are created lazily on first use (Pyodide is ~12 MB; it
 * only loads when someone actually runs Python).
 *
 * Containment: JS runs in a null-origin sandboxed iframe (no session access);
 * Python runs in a worker that can always be terminated. Neither can block
 * the UI forever — a run that exceeds RUN_TIMEOUT_MS is killed and its env
 * rebuilt.
 *
 * Auto-run is opt-in and persisted: model code executing without a click is a
 * footgun even sandboxed (network via pyfetch, CPU burn), so the default is
 * off and enabling it is an explicit user choice.
 */

import { sendSocketMessage } from '$lib/stores/ws.svelte';
import { app } from '$lib/stores/app.svelte';
import {
  describeRejection,
  runMessages,
  type RunEvent,
  type RunLang,
} from './runnerProtocol';
import {
  buildJsReplHtml,
  parseRunOutput,
  EXEC_MESSAGE_TYPE,
  MAX_OUTPUT_LINES,
  type RunnableLang,
} from './codeRunner';

export interface RunLine {
  engine: RunnableLang;
  kind: 'in' | 'stdout' | 'stderr' | 'error' | 'status';
  text: string;
}

export type RunnerStatus = 'idle' | 'starting' | 'running';

const RUN_TIMEOUT_MS = 15_000;
/** The runner has a real interpreter and its own server-side timeout, so the
 *  client watchdog is only a backstop for a socket that goes quiet. */
const RUNNER_TIMEOUT_MS = 60_000;

/**
 * Which lane a block belongs to.
 *
 * The two are chosen by the nature of the code, not by the language: `js` is
 * visual and only the browser can show it; `bash` and `node` need a real
 * process. Python is the one that can go either way — the runner gives it a
 * genuine interpreter with stdin and a filesystem, so it wins when there is a
 * runner to use, and Pyodide is the fallback when there is not.
 */
export type RunTarget = 'browser' | 'runner';

const RUNNER_ONLY: RunLang[] = ['bash', 'node', 'lua'];
const MAX_TRANSCRIPT_LINES = 1000;
const AUTORUN_KEY = 'blazer_autorun_v1';

class CodeRunnerStore {
  open = $state(false);
  lines = $state<RunLine[]>([]);
  status = $state<RunnerStatus>('idle');
  lastBlock = $state<{ engine: RunnableLang; code: string } | null>(null);
  autoRun = $state(false);

  private jsFrame: HTMLIFrameElement | null = null;
  private jsReady = false;
  private pyWorker: Worker | null = null;
  private timer: ReturnType<typeof setTimeout> | null = null;
  private initialised = false;

  /** Languages the server's snippet runner reports. Empty until it says. */
  runnerLangs = $state<RunLang[]>([]);
  /** The run currently in flight on the runner, if any. */
  private runnerRunId: string | null = null;
  /** Set once a run.rejected:unavailable arrives, so we stop asking. */
  private runnerUnavailable = false;

  /** Idempotent wiring: persisted toggle + the JS frame's message channel. */
  init(): void {
    if (this.initialised) return;
    this.initialised = true;
    try {
      this.autoRun = localStorage.getItem(AUTORUN_KEY) === '1';
    } catch {
      this.autoRun = false;
    }
    window.addEventListener('message', (event) => {
      if (!this.jsFrame || event.source !== this.jsFrame.contentWindow) return;
      this.onJsMessage(event.data);
    });
  }

  toggleAutoRun(): void {
    this.autoRun = !this.autoRun;
    try {
      localStorage.setItem(AUTORUN_KEY, this.autoRun ? '1' : '0');
    } catch {
      /* storage unavailable — the toggle just won't persist */
    }
  }

  /** Run one block in its hot env. One run at a time; the panel opens. */
  runBlock(engine: RunnableLang, code: string): void {
    this.init();
    if (this.status !== 'idle') return;
    this.open = true;
    this.lastBlock = { engine, code };
    this.push({ engine, kind: 'in', text: code });
    this.status = 'starting';

    if (this.targetFor(engine) === 'runner') {
      this.timer = setTimeout(() => this.onTimeout(engine), RUNNER_TIMEOUT_MS);
      this.runOnRunner(engine, code);
      return;
    }
    this.timer = setTimeout(() => this.onTimeout(engine), RUN_TIMEOUT_MS);
    if (engine === 'js') this.runJs(code);
    else this.runPythonInBrowser(code);
  }

  /**
   * Where this block should run.
   *
   * `js` is visual and stays in the browser. Python prefers the runner when
   * there is one — a real interpreter with stdin beats Pyodide — and falls back
   * silently when there is not, which is the state of any deployment without a
   * snippet runner.
   */
  targetFor(engine: RunnableLang): RunTarget {
    if (engine === 'js') return 'browser';
    if (this.runnerUnavailable) return 'browser';
    return this.runnerLangs.includes(engine as RunLang) ? 'runner' : 'browser';
  }

  /** Start a run on the server's snippet runner. */
  private runOnRunner(engine: RunnableLang, code: string): void {
    const id = crypto.randomUUID();
    this.runnerRunId = id;
    sendSocketMessage(
      runMessages.start(id, app.activeChatId ?? null, engine as RunLang, code),
    );
  }

  /**
   * Feed one `run.*` frame in. Called for every websocket frame; anything that
   * is not a run event was already filtered out by `parseRunEvent`.
   *
   * Output for a run we are not tracking is dropped rather than printed: runs
   * can overlap, and a late chunk from a stopped run would otherwise appear
   * under whatever is on screen now.
   */
  handleRunEvent(event: RunEvent): void {
    if (event.type === 'langs') {
      this.runnerLangs = event.langs;
      this.runnerUnavailable = event.langs.length === 0;
      return;
    }
    if (event.id !== this.runnerRunId) return;

    switch (event.type) {
      case 'accepted':
        this.status = 'running';
        break;

      case 'rejected': {
        this.runnerRunId = null;
        if (event.reason === 'unavailable') {
          // Not a failure: this deployment has no snippet runner. Say so once
          // and re-run the block in the browser, which still works.
          this.runnerUnavailable = true;
          this.push({ engine: 'python', kind: 'status', text: describeRejection(event.reason) });
          const block = this.lastBlock;
          this.finishRun();
          if (block && block.engine === 'python') this.runPythonInBrowser(block.code);
          return;
        }
        this.push({ engine: 'python', kind: 'error', text: describeRejection(event.reason) });
        this.finishRun();
        break;
      }

      case 'stdout':
      case 'stderr':
        this.push({
          engine: this.lastBlock?.engine ?? 'python',
          kind: event.type,
          text: event.text,
        });
        break;

      case 'exit': {
        const engine = this.lastBlock?.engine ?? 'python';
        if (event.truncated) {
          this.push({ engine, kind: 'status', text: '… salida truncada por volumen …' });
        }
        this.push({
          engine,
          kind: 'status',
          text: event.stopped
            ? 'Detenido.'
            : `Terminado (${event.code === null ? 'sin código' : `código ${event.code}`}) en ${event.elapsedMs} ms.`,
        });
        this.runnerRunId = null;
        this.finishRun();
        break;
      }
    }
  }

  /** Send one line to a running program's stdin. */
  sendStdin(text: string): void {
    if (!this.runnerRunId) return;
    sendSocketMessage(runMessages.stdin(this.runnerRunId, text.endsWith('\n') ? text : `${text}\n`));
    this.push({ engine: this.lastBlock?.engine ?? 'python', kind: 'in', text });
  }

  /** True while a run that can accept stdin is in flight. */
  get acceptsStdin(): boolean {
    return this.runnerRunId !== null && this.status === 'running';
  }

  /** Re-run the last block (the modal's ▶). */
  rerun(): void {
    if (this.lastBlock) this.runBlock(this.lastBlock.engine, this.lastBlock.code);
  }

  /** Kill the current run and rebuild that env so nothing half-run lingers. */
  stop(): void {
    // NOTE for JS: there is no "please stop" message. While the eval loops,
    // the frame's event loop is blocked and will never read a posted stop —
    // the only kill switch is removing the iframe from the DOM (rebuildEnv).
    // The worker, by contrast, answers to terminate(). Both paths below end
    // in env teardown for exactly this reason.
    if (this.status === 'idle') return;
    const engine = this.lastBlock?.engine ?? 'js';
    if (this.runnerRunId) {
      // The runner is the one engine that can actually hear a stop: the request
      // travels client->server, so it never queues behind the output flood it
      // is trying to end. The browser engines have no such path (see the note
      // above), which is why they are torn down instead.
      sendSocketMessage(runMessages.stop(this.runnerRunId));
      this.runnerRunId = null;
      this.finishRun();
      this.push({ engine, kind: 'status', text: 'Deteniendo…' });
      return;
    }
    this.finishRun();
    this.rebuildEnv(engine);
    this.push({ engine, kind: 'status', text: 'Ejecución detenida — entorno reiniciado.' });
  }

  /** Throw one env (or both) away; the next run starts from a clean slate. */
  resetEnv(engine?: RunnableLang): void {
    if (!engine || engine === 'js') {
      this.jsFrame?.remove();
      this.jsFrame = null;
      this.jsReady = false;
    }
    if (!engine || engine === 'python') {
      this.pyWorker?.terminate();
      this.pyWorker = null;
    }
    if (this.status !== 'idle') this.finishRun();
    this.push({
      engine: engine ?? 'python',
      kind: 'status',
      text: engine ? `Entorno ${engine === 'js' ? 'JavaScript' : 'Python'} reiniciado.` : 'Entornos reiniciados.',
    });
  }

  clearTranscript(): void {
    this.lines = [];
  }

  close(): void {
    // Closing only hides the panel: envs stay hot and a running snippet keeps
    // going in the background — that is the point of a notebook session.
    this.open = false;
  }

  // --- internals -----------------------------------------------------------

  private push(line: RunLine): void {
    this.lines = [...this.lines.slice(-(MAX_TRANSCRIPT_LINES - 1)), line];
  }

  private finishRun(): void {
    if (this.timer) clearTimeout(this.timer);
    this.timer = null;
    this.status = 'idle';
  }

  private rebuildEnv(engine: RunnableLang): void {
    if (engine === 'js') {
      this.jsFrame?.remove();
      this.jsFrame = null;
      this.jsReady = false;
    } else {
      this.pyWorker?.terminate();
      this.pyWorker = null;
    }
  }

  private onTimeout(engine: RunnableLang): void {
    this.rebuildEnv(engine);
    this.push({ engine, kind: 'error', text: `Tiempo agotado (${RUN_TIMEOUT_MS / 1000}s) — entorno reiniciado.` });
    this.finishRun();
  }

  // --- JavaScript: null-origin sandboxed iframe with a postMessage REPL ----

  private runJs(code: string): void {
    if (!this.jsFrame) {
      const frame = document.createElement('iframe');
      frame.style.display = 'none';
      frame.setAttribute('sandbox', 'allow-scripts');
      frame.srcdoc = buildJsReplHtml();
      document.body.appendChild(frame);
      this.jsFrame = frame;
      this.jsReady = false;
    }
    if (this.jsReady) {
      this.status = 'running';
      this.jsFrame.contentWindow?.postMessage({ type: EXEC_MESSAGE_TYPE, code }, '*');
    }
    // Not ready yet: onJsMessage re-sends when the frame posts 'ready'.
    else this.lastBlock = { engine: 'js', code };
  }

  private onJsMessage(data: unknown): void {
    const candidate = data as Record<string, unknown> | null;
    const kind = candidate?.kind;
    if (kind === 'ready') {
      this.jsReady = true;
      // A run was waiting for the frame to boot — fire it now.
      if (this.status === 'starting' && this.lastBlock?.engine === 'js') {
        this.status = 'running';
        this.jsFrame?.contentWindow?.postMessage(
          { type: EXEC_MESSAGE_TYPE, code: this.lastBlock.code },
          '*',
        );
      }
      return;
    }
    if (kind === 'done') {
      this.push({
        engine: 'js',
        kind: 'status',
        text: `Ejecución completada en ${typeof candidate?.text === 'string' ? candidate.text : '?'} ms`,
      });
      this.finishRun();
      return;
    }
    const output = parseRunOutput(data);
    if (output) this.push({ engine: 'js', ...output });
  }

  // --- Python: Pyodide in a terminate-able worker --------------------------

  private runPythonInBrowser(code: string): void {
    if (!this.pyWorker) {
      this.pyWorker = new Worker('pyodide-runner.js');
      this.push({
        engine: 'python',
        kind: 'status',
        text: 'Preparando intérprete Python (la primera vez carga ~12 MB)…',
      });
      this.pyWorker.onmessage = (event) => this.onPyMessage(event.data);
    }
    this.status = 'running';
    this.pyWorker.postMessage({ code });
  }

  private onPyMessage(data: { type?: string; text?: string }): void {
    const text = typeof data?.text === 'string' ? data.text : '';
    switch (data?.type) {
      case 'status':
        if (text === 'running') this.push({ engine: 'python', kind: 'status', text: 'Ejecutando…' });
        break;
      case 'stdout':
      case 'stderr': {
        const output = parseRunOutput({ type: 'blazer:code-run', kind: data.type, text });
        if (output) this.push({ engine: 'python', ...output });
        break;
      }
      case 'done':
        this.push({ engine: 'python', kind: 'status', text: `Ejecución completada en ${text} ms` });
        this.finishRun();
        break;
      case 'error':
        this.push({ engine: 'python', kind: 'error', text: text.slice(0, 1000) });
        this.finishRun();
        break;
    }
  }
}

export const codeRunner = new CodeRunnerStore();
