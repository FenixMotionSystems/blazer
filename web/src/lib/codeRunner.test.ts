import { describe, test, expect } from 'bun:test';
import {
  normalizeRunnableLang,
  parseRunOutput,
  buildJsReplHtml,
  extractRunnableBlocks,
  RUN_MESSAGE_TYPE,
  EXEC_MESSAGE_TYPE,
  MAX_OUTPUT_LINE_CHARS,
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
