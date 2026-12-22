// Encargo 268: the text a selection becomes when it is quoted, and the markdown
// the model receives. Pure functions, so the rules are pinned here instead of
// inside a component.

import { describe, expect, test } from 'bun:test';
import {
  formatQuote,
  makeQuote,
  normalizeQuoteText,
  quotesMarkdown,
  withQuotes,
} from './quotes';

describe('normalizeQuoteText', () => {
  test('windows line endings become unix ones', () => {
    expect(normalizeQuoteText('uno\r\ndos\r\n')).toBe('uno\ndos');
  });

  test('blank lines at the edges go away', () => {
    expect(normalizeQuoteText('\n\n  uno\ndos \n\n')).toBe('uno\ndos');
  });

  test('a selection across messages collapses tall blank runs to one gap', () => {
    expect(normalizeQuoteText('uno\n\n\n\n\ndos')).toBe('uno\n\ndos');
  });

  test('interior lines keep their text, only the edges are trimmed', () => {
    expect(normalizeQuoteText('  uno  \n  dos  ')).toBe('uno  \n  dos');
  });

  test('whitespace alone is no quote', () => {
    expect(normalizeQuoteText('  \n \n ')).toBe('');
    expect(normalizeQuoteText('')).toBe('');
  });
});

describe('formatQuote', () => {
  test('every line is marked, not just the first', () => {
    expect(formatQuote('uno\ndos\ntres')).toBe('> uno\n> dos\n> tres');
  });

  test('an empty line inside stays an empty quote line', () => {
    expect(formatQuote('uno\n\ndos')).toBe('> uno\n>\n> dos');
  });
});

describe('quotesMarkdown and withQuotes', () => {
  test('several quotes travel as separate blocks', () => {
    const quotes = [makeQuote('alfa'), makeQuote('beta\ngamma')];
    expect(quotesMarkdown(quotes)).toBe('> alfa\n\n> beta\n> gamma');
  });

  test('the quote goes before the message, separated by a blank line', () => {
    const quotes = [makeQuote('lo que dijo')];
    expect(withQuotes(quotes, '¿por qué?')).toBe('> lo que dijo\n\n¿por qué?');
  });

  test('with no quotes the message is untouched', () => {
    expect(withQuotes([], 'hola')).toBe('hola');
  });

  test('a quote with no message is still the quote', () => {
    expect(withQuotes([makeQuote('solo cita')], '')).toBe('> solo cita');
  });

  test('makeQuote gives each block its own id', () => {
    const a = makeQuote('x');
    const b = makeQuote('x');
    expect(a.text).toBe('x');
    expect(a.id).not.toBe(b.id);
  });
});
