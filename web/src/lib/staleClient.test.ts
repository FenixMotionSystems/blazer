import { describe, test, expect } from 'bun:test';
import {
  isStaleChunkError,
  shouldReloadForStaleClient,
  markStaleReload,
  STALE_RELOAD_KEY,
  STALE_RELOAD_COOLDOWN_MS,
} from './staleClient';

function fakeStorage(initial: Record<string, string> = {}) {
  const map = new Map(Object.entries(initial));
  return {
    getItem: (k: string) => map.get(k) ?? null,
    setItem: (k: string, v: string) => void map.set(k, v),
  };
}

describe('isStaleChunkError', () => {
  test('recognises the browser variants of a dead hashed chunk', () => {
    // Chrome / Edge
    expect(
      isStaleChunkError(
        'Failed to fetch dynamically imported module: http://h/_app/immutable/nodes/1.gvakpl51.js',
      ),
    ).toBe(true);
    // Firefox
    expect(isStaleChunkError('error loading dynamically imported module: http://h/x.js')).toBe(true);
    // Safari
    expect(
      isStaleChunkError('Importing a module script failed.'),
    ).toBe(true);
  });

  test('ignores unrelated errors', () => {
    expect(isStaleChunkError('TypeError: undefined is not a function')).toBe(false);
    expect(isStaleChunkError('Failed to fetch')).toBe(false);
    expect(isStaleChunkError('')).toBe(false);
  });
});

describe('stale-reload guard', () => {
  test('reloads when there is no recorded attempt', () => {
    expect(shouldReloadForStaleClient(fakeStorage(), 100_000)).toBe(true);
  });

  test('reloads once the cooldown has passed', () => {
    const storage = fakeStorage({ [STALE_RELOAD_KEY]: String(100_000) });
    expect(shouldReloadForStaleClient(storage, 100_000 + STALE_RELOAD_COOLDOWN_MS)).toBe(true);
  });

  test('refuses a second reload inside the cooldown (loop guard)', () => {
    const storage = fakeStorage({ [STALE_RELOAD_KEY]: String(100_000) });
    expect(shouldReloadForStaleClient(storage, 100_000 + 1)).toBe(false);
  });

  test('treats a corrupt record as no record', () => {
    const storage = fakeStorage({ [STALE_RELOAD_KEY]: 'not-a-number' });
    expect(shouldReloadForStaleClient(storage, 100_000)).toBe(true);
  });

  test('markStaleReload stores the timestamp the guard reads', () => {
    const storage = fakeStorage();
    markStaleReload(storage, 42_000);
    expect(shouldReloadForStaleClient(storage, 42_500)).toBe(false);
    expect(shouldReloadForStaleClient(storage, 42_000 + STALE_RELOAD_COOLDOWN_MS)).toBe(true);
  });
});
