import { describe, test, expect } from 'bun:test';
import {
  normalizeRunnableLang,
  parseRunOutput,
  buildJsReplHtml,
  extractRunnableBlocks,
  RUN_MESSAGE_TYPE,
  EXEC_MESSAGE_TYPE,
  MAX_OUTPUT_LINE_CHARS,
  MAX_OUTPUT_LINES,
} from './codeRunner';

describe('normalizeRunnableLang', () => {
  test('maps the js family', () => {
    expect(normalizeRunnableLang('js')).toBe('js');
    expect(normalizeRunnableLang('javascript')).toBe('js');
    expect(normalizeRunnableLang('JS')).toBe('js');
    expect(normalizeRunnableLang('mjs')).toBe('js');
  });

  test('maps the python family', () => {
    expect(normalizeRunnableLang('python')).toBe('python');
    expect(normalizeRunnableLang('py')).toBe('python');
    expect(normalizeRunnableLang('python3')).toBe('python');
  });

  test('rejects everything else', () => {
    expect(normalizeRunnableLang('rust')).toBeNull();
    expect(normalizeRunnableLang('bash')).toBeNull();
    expect(normalizeRunnableLang('html')).toBeNull();
    expect(normalizeRunnableLang('')).toBeNull();
    expect(normalizeRunnableLang(undefined)).toBeNull();
  });
});

describe('parseRunOutput', () => {
  test('accepts stdout/stderr/error and keeps the text', () => {
    expect(parseRunOutput({ type: RUN_MESSAGE_TYPE, kind: 'stdout', text: 'hola' })).toEqual({
      kind: 'stdout',
      text: 'hola',
    });
    expect(parseRunOutput({ type: RUN_MESSAGE_TYPE, kind: 'stderr', text: 'aviso' })?.kind).toBe(
      'stderr',
    );
    expect(parseRunOutput({ type: RUN_MESSAGE_TYPE, kind: 'error', text: 'boom' })?.kind).toBe(
      'error',
    );
  });

  test('ignores anything that is not a run output', () => {
    expect(parseRunOutput(null)).toBeNull();
    expect(parseRunOutput('stdout')).toBeNull();
    expect(parseRunOutput({ type: 'other', kind: 'stdout', text: 'x' })).toBeNull();
    expect(parseRunOutput({ type: RUN_MESSAGE_TYPE, kind: 'done', text: '12' })).toBeNull();
    expect(parseRunOutput({ type: RUN_MESSAGE_TYPE, kind: 'stdout' })).toBeNull();
    expect(parseRunOutput({ type: RUN_MESSAGE_TYPE, kind: 'stdout', text: '   ' })).toBeNull();
  });

  test('bounds the line length (a print loop must not flood the panel)', () => {
    const long = 'x'.repeat(5000);
    const parsed = parseRunOutput({ type: RUN_MESSAGE_TYPE, kind: 'stdout', text: long });
    expect(parsed).not.toBeNull();
    expect(parsed!.text.length).toBe(MAX_OUTPUT_LINE_CHARS);
  });
});

describe('extractRunnableBlocks', () => {
  test('pulls runnable fenced blocks in order, normalising the engine', () => {
    const md = 'Mira:\n```python\nprint("a")\n```\ny luego\n```javascript\nconsole.log("b")\n```';
    expect(extractRunnableBlocks(md)).toEqual([
      { engine: 'python', code: 'print("a")' },
      { engine: 'js', code: 'console.log("b")' },
    ]);
  });

  test('skips non-runnable languages and unclosed fences', () => {
    const md = '```rust\nfn main() {}\n```\n```python\nprint("x")\n```\n```python\nsin cerrar';
    expect(extractRunnableBlocks(md)).toEqual([{ engine: 'python', code: 'print("x")' }]);
  });

  test('returns [] when there is nothing runnable', () => {
    expect(extractRunnableBlocks('solo texto')).toEqual([]);
    expect(extractRunnableBlocks('```bash\nls\n```')).toEqual([]);
  });
});

describe('buildJsReplHtml (hot JS environment)', () => {
  test('installs an exec listener instead of running fixed code', () => {
    const html = buildJsReplHtml();
    expect(html).toContain(EXEC_MESSAGE_TYPE);
    expect(html).toContain(RUN_MESSAGE_TYPE);
    expect(html).toContain("addEventListener('message'");
    expect(html.startsWith('<!DOCTYPE html>')).toBe(true);
  });

  test('only accepts exec messages from the parent window', () => {
    expect(buildJsReplHtml()).toContain('e.source !== parent');
  });
});

// --- Output budget: caps must never swallow control messages ---
//
// Boots the REAL REPL preamble from buildJsReplHtml() in a fake frame and the
// REAL worker from static/pyodide-runner.js with a stubbed Pyodide, so the
// tests exercise the shipping code, not a copy of it.

import { readFileSync } from 'node:fs';

function bootJsRepl() {
  const html = buildJsReplHtml();
  const script = html.match(/<script>([\s\S]*?)<\/script>/)![1];
  const posted: { kind: string; text: string }[] = [];
  const listeners: Record<string, ((e: any) => void)[]> = {};
  const parent = { postMessage: (d: any) => posted.push(d) };
  // The preamble overrides console.* on whatever console object it sees, and
  // the indirect eval reads console from the GLOBAL scope — so the harness has
  // to hand over the real global console (as the browser frame does) and then
  // restore it, or the eval'd code prints to the test runner instead.
  const saved: Record<string, (...a: any[]) => void> = {};
  for (const m of ['log', 'info', 'debug', 'warn', 'error']) {
    saved[m] = (console as any)[m];
  }
  new Function('parent', 'addEventListener', 'console', 'performance', script)(
    parent,
    (type: string, f: (e: any) => void) => (listeners[type] ??= []).push(f),
    console,
    performance,
  );
  const exec = (code: string) => {
    try {
      listeners['message'].forEach((f) =>
        f({ source: parent, data: { type: EXEC_MESSAGE_TYPE, code } }),
      );
    } finally {
      for (const m of Object.keys(saved)) (console as any)[m] = saved[m];
    }
  };
  return { posted, exec };
}

describe('JS REPL output budget', () => {
  test('done still arrives after a 600-line print loop', () => {
    const { posted, exec } = bootJsRepl();
    exec('for (var i = 0; i < 600; i++) console.log(i);');
    const stdout = posted.filter((m) => m.kind === 'stdout');
    expect(stdout.length).toBeLessThanOrEqual(MAX_OUTPUT_LINES + 1);
    expect(posted.some((m) => m.kind === 'done')).toBe(true);
  });

  test('an error after a flood of output is not silently dropped', () => {
    const { posted, exec } = bootJsRepl();
    exec('for (var i = 0; i < 600; i++) console.log(i); throw new Error("boom");');
    expect(posted.some((m) => m.kind === 'error' && m.text.includes('boom'))).toBe(true);
  });

  test('a flood leaves exactly one truncation notice', () => {
    const { posted, exec } = bootJsRepl();
    exec('for (var i = 0; i < 900; i++) console.log(i);');
    const notices = posted.filter((m) => m.text.includes('truncada'));
    expect(notices.length).toBe(1);
  });
});

describe('pyodide worker output budget', () => {
  function bootWorker(batches: number) {
    const src = readFileSync(new URL('../../static/pyodide-runner.js', import.meta.url), 'utf8');
    const posted: { type: string; text: string }[] = [];
    let stdoutCb: ((s: string) => void) | null = null;
    const fakePyodide = {
      setStdout: (o: { batched: (s: string) => void }) => {
        stdoutCb = o.batched;
      },
      setStderr: () => {},
      runPythonAsync: async () => {
        for (let i = 0; i < batches; i++) stdoutCb!(`line ${i}`);
      },
    };
    const body = src.replace('onmessage =', 'globalThis.__handler =') + '\nreturn globalThis.__handler;';
    const onmessage = new Function(
      'postMessage',
      'importScripts',
      'loadPyodide',
      'performance',
      body,
    )(
      (d: any) => posted.push(d),
      () => {},
      async () => fakePyodide,
      performance,
    );
    return { posted, onmessage };
  }

  test('a while-true printer cannot flood the main thread, and done still lands', async () => {
    const { posted, onmessage } = bootWorker(5000);
    await onmessage({ data: { code: 'while True: print("x")' } });
    const stdout = posted.filter((m) => m.type === 'stdout');
    expect(stdout.length).toBeLessThanOrEqual(MAX_OUTPUT_LINES + 1);
    expect(posted.filter((m) => m.text.includes('truncada')).length).toBe(1);
    expect(posted.some((m) => m.type === 'done')).toBe(true);
  });
});
