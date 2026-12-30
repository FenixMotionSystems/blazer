import { expect, test } from 'bun:test';
import { keyRepoOptions, lastUseOf } from './apiKeys';

const values = (picked: string[]) =>
  keyRepoOptions(['b/x', 'a/one', 'a/two'], picked, 'All of {owner}').map((o) => o.value);

test('a key is offered owners and repositories, minus what it already has', () => {
  expect(values([])).toEqual(['a/*', 'b/*', 'b/x', 'a/one', 'a/two']);
  expect(values(['a/one'])).toEqual(['a/*', 'b/*', 'b/x', 'a/two']);
  expect(values(['a/*'])).toEqual(['b/*', 'b/x']);
});

test('an unused key says since when that is known, and never more', () => {
  const old = { createdAt: '2026-01-01T00:00:00Z', lastUsedAt: null };
  const fresh = { createdAt: '2026-03-01T00:00:00Z', lastUsedAt: null };
  const since = '2026-02-01T00:00:00Z';
  expect(lastUseOf(old, since)).toEqual({ used: false, at: since });
  expect(lastUseOf(fresh, since)).toEqual({ used: false, at: fresh.createdAt });
  expect(lastUseOf({ ...old, lastUsedAt: fresh.createdAt }, since)).toEqual({ used: true, at: fresh.createdAt });
  expect(lastUseOf(old, undefined)).toBeNull();
});
