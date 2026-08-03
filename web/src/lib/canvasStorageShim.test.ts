import { test, expect } from 'bun:test';
import {
  CANVAS_ERROR_MESSAGE,
  STORAGE_SHIM_JS,
  injectErrorReporter,
} from './canvasErrorReporter';

/**
 * Mirror the real trap: in a sandboxed iframe without allow-same-origin,
 * `localStorage`/`sessionStorage` EXIST as accessors on Window.prototype whose
 * getter throws SecurityError. The window object itself has no own property.
 */
function sandboxedWindow(): Record<string, any> {
  const proto: Record<string, unknown> = {};
  for (const name of ['localStorage', 'sessionStorage']) {
    Object.defineProperty(proto, name, {
      configurable: true,
      get() {
        throw new DOMException('Access is denied for this document.', 'SecurityError');
      },
    });
  }
  const w = Object.create(proto);
  new Function('window', STORAGE_SHIM_JS)(w);
  return w;
}

test('the shim makes a throwing localStorage usable', () => {
  const w = sandboxedWindow();
  // The two-line verification: the access itself no longer throws.
  let storage: any;
  expect(() => {
    storage = w.localStorage;
  }).not.toThrow();

  storage.setItem('highscore', '42');
  expect(storage.getItem('highscore')).toBe('42');
});

test('values are stringified, missing keys read as null', () => {
  const w = sandboxedWindow();
  w.localStorage.setItem(7, 99);
  expect(w.localStorage.getItem('7')).toBe('99');
  expect(w.localStorage.getItem('nope')).toBeNull();
});

test('removeItem, clear, key and length behave like Storage', () => {
  const w = sandboxedWindow();
  const s = w.localStorage;

  s.setItem('a', '1');
  s.setItem('b', '2');
  expect(s.length).toBe(2);
  expect(s.key(0)).toBe('a');
  expect(s.key(1)).toBe('b');
  expect(s.key(2)).toBeNull();

  s.removeItem('a');
  expect(s.getItem('a')).toBeNull();
  expect(s.length).toBe(1);

  s.clear();
  expect(s.length).toBe(0);
  expect(s.key(0)).toBeNull();
});

test('localStorage and sessionStorage get independent stores', () => {
  const w = sandboxedWindow();
  w.localStorage.setItem('k', 'local');
  w.sessionStorage.setItem('k', 'session');
  expect(w.localStorage.getItem('k')).toBe('local');
  expect(w.sessionStorage.getItem('k')).toBe('session');
});

test('a working native storage is left alone', () => {
  const nativeLocal = {
    getItem: (k: string) => `native:${k}`,
    setItem: () => {},
    removeItem: () => {},
    clear: () => {},
    key: () => null,
    length: 0,
  };
  const w: Record<string, any> = { localStorage: nativeLocal, sessionStorage: nativeLocal };
  new Function('window', STORAGE_SHIM_JS)(w);

  expect(w.localStorage).toBe(nativeLocal);
  expect(w.sessionStorage).toBe(nativeLocal);
  expect(w.localStorage.getItem('x')).toBe('native:x');
});

test('the shim is injected ahead of the error reporter and the document scripts', () => {
  const html =
    '<!DOCTYPE html><html><head><title>Game</title><script>boom()</script></head><body></body></html>';
  const out = injectErrorReporter(html);

  const shimAt = out.indexOf('localStorage');
  const reporterAt = out.indexOf(CANVAS_ERROR_MESSAGE);
  const scriptAt = out.indexOf('boom()');

  // Shim first: a script that touches localStorage on line one must not die
  // before the reporter is even there to say why.
  expect(shimAt).toBeGreaterThan(-1);
  expect(shimAt).toBeLessThan(reporterAt);
  expect(reporterAt).toBeLessThan(scriptAt);
  expect(out.startsWith('<!DOCTYPE html>')).toBe(true);
});
