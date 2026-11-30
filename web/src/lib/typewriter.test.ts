import { describe, test, expect } from 'bun:test';
import { shouldTypeOn, typedPrefix, TYPEWRITER_TOTAL_MS } from './typewriter';

// 30-11, Javiju: the title should appear typed, like ChatGPT's. Only when a
// title arrives for a conversation already on screen — never on the first
// paint, never because another conversation was opened.

describe('shouldTypeOn', () => {
  test('the first paint is not typed', () => {
    expect(shouldTypeOn(undefined, 'Saludo')).toBe(false);
  });

  test('a new title for the same row is typed', () => {
    expect(shouldTypeOn('hola, qué tal?', 'Saludo')).toBe(true);
  });

  test('the same text again is not typed', () => {
    expect(shouldTypeOn('Saludo', 'Saludo')).toBe(false);
  });

  test('an empty title is not typed', () => {
    expect(shouldTypeOn('Saludo', '')).toBe(false);
  });
});

describe('typedPrefix', () => {
  test('starts empty and ends with the whole text', () => {
    expect(typedPrefix('Saludo', 0)).toBe('');
    expect(typedPrefix('Saludo', TYPEWRITER_TOTAL_MS)).toBe('Saludo');
    expect(typedPrefix('Saludo', TYPEWRITER_TOTAL_MS * 5)).toBe('Saludo');
  });

  test('grows letter by letter in between', () => {
    const half = typedPrefix('Cálculo de caché modelo de lenguaje', TYPEWRITER_TOTAL_MS / 2);
    expect(half.length).toBeGreaterThan(0);
    expect(half.length).toBeLessThan('Cálculo de caché modelo de lenguaje'.length);
    expect('Cálculo de caché modelo de lenguaje'.startsWith(half)).toBe(true);
  });

  test('never cuts an emoji in half', () => {
    const text = '🚀 Despegue';
    for (let ms = 0; ms <= TYPEWRITER_TOTAL_MS; ms += 10) {
      const shown = typedPrefix(text, ms);
      expect(text.startsWith(shown)).toBe(true);
      expect(shown).not.toContain('�');
      expect(/[\uD800-\uDBFF]$/.test(shown)).toBe(false);
    }
  });

  test('a short title still types at a readable pace', () => {
    // Two letters must not flash by in one frame.
    expect(typedPrefix('Hi', 20)).toBe('');
  });
});
