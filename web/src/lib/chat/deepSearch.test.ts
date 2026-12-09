import { describe, expect, test } from 'bun:test';
import { deepSearchUrl, parseDeepSearchResult } from './deepSearch';

// 09-12: the sidebar's search only reads titles. When it finds nothing,
// the person asks the server to look inside the messages. What this client owes
// that promise is a URL and a tolerant reader — the matching is the server's,
// and its own tests pin it.

function group(overrides: Record<string, unknown> = {}) {
  return {
    session_id: 's-1',
    title: 'Servidor casero',
    updated_at: '2026-12-09T10:00:00Z',
    fragments: [
      {
        role: 'user',
        message_index: 0,
        before: '¿dónde está la ',
        matched: 'configuración',
        after: ' del proxy?',
      },
    ],
    ...overrides,
  };
}

describe('the deep search the sidebar asks for', () => {
  test('the query and the limit are in the address, escaped', () => {
    const url = new URL(deepSearchUrl('http://localhost:8080/', 'la configuración', 20));
    expect(url.pathname).toBe('/api/sessions/deep-search');
    expect(url.searchParams.get('q')).toBe('la configuración');
    expect(url.searchParams.get('limit')).toBe('20');

    // No limit asked, none sent: the server's default is the one that fits.
    const bare = new URL(deepSearchUrl('http://localhost:8080', 'proxy'));
    expect(bare.searchParams.has('limit')).toBe(false);
  });

  test('an answer with fragments reads as groups of sessions', () => {
    const parsed = parseDeepSearchResult({
      query: 'configuración',
      results: [group(), group({ session_id: 's-2', title: 'Otra', fragments: [] })],
    });

    expect(parsed.query).toBe('configuración');
    expect(parsed.results).toHaveLength(1);
    expect(parsed.results[0].session_id).toBe('s-1');
    expect(parsed.results[0].fragments[0].matched).toBe('configuración');
  });

  test('a fragment the client cannot draw is dropped, not guessed at', () => {
    const parsed = parseDeepSearchResult({
      query: 'x',
      results: [
        group({
          fragments: [
            { role: 'system', message_index: 0, before: '', matched: 'x', after: '' },
            { role: 'assistant', message_index: '1', before: '', matched: 'x', after: '' },
          ],
        }),
      ],
    });
    expect(parsed.results).toHaveLength(0);
  });

  test('an unreadable body is an empty answer, never a crash', () => {
    expect(parseDeepSearchResult(null)).toEqual({ query: '', results: [], reason: undefined });
    expect(parseDeepSearchResult({ results: 'nope' })).toEqual({
      query: '',
      results: [],
      reason: undefined,
    });
  });

  test('the refusal for a one-letter search is carried, not invented here', () => {
    const parsed = parseDeepSearchResult({ query: 'a', results: [], reason: 'too_short' });
    expect(parsed.reason).toBe('too_short');
    expect(parsed.results).toEqual([]);
  });
});
