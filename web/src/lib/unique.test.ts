import { test, expect, describe } from 'bun:test';
import { uniqueBy, uniqueStrings } from './unique';

describe('uniqueBy', () => {
  test('keeps the first of each key, in the order they arrived', () => {
    const rows = [
      { id: 'b', n: 1 },
      { id: 'a', n: 2 },
      { id: 'b', n: 3 },
      { id: 'c', n: 4 },
    ];
    expect(uniqueBy(rows, (row) => row.id)).toEqual([
      { id: 'b', n: 1 },
      { id: 'a', n: 2 },
      { id: 'c', n: 4 },
    ]);
  });

  test('an empty list stays empty', () => {
    expect(uniqueBy([], (row: { id: string }) => row.id)).toEqual([]);
  });

  test('the key is whatever names the row, not the object identity', () => {
    const providers = [{ id: 'home-box' }, { id: 'home-box' }, { id: 'mistral-1' }];
    expect(uniqueBy(providers, (provider) => provider.id)).toHaveLength(2);
  });
});

describe('uniqueStrings', () => {
  test('keeps the first of each value, in order', () => {
    expect(uniqueStrings(['vision', 'tools', 'vision', 'tools', 'audio'])).toEqual([
      'vision',
      'tools',
      'audio',
    ]);
  });

  test('drops blanks and trims', () => {
    expect(uniqueStrings([' qwen4-35b-a3b ', '', 'qwen4-35b-a3b', '  ', 'inkling-2-mini'])).toEqual([
      'qwen4-35b-a3b',
      'inkling-2-mini',
    ]);
  });

  test('nothing in, nothing out', () => {
    expect(uniqueStrings(null)).toEqual([]);
    expect(uniqueStrings(undefined)).toEqual([]);
    expect(uniqueStrings([])).toEqual([]);
  });
});
