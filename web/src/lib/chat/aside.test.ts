import { describe, expect, test } from 'bun:test';
import { askAside } from './aside';

/** A fetch that records the call and answers `body` with `status`. */
function fakeFetch(status: number, body: unknown): {
  calls: { url: string; init: RequestInit }[];
  doFetch: (url: string, init: RequestInit) => Promise<Response>;
} {
  const calls: { url: string; init: RequestInit }[] = [];
  return {
    calls,
    doFetch: async (url: string, init: RequestInit) => {
      calls.push({ url, init });
      return new Response(JSON.stringify(body), {
        status,
        headers: { 'content-type': 'application/json' },
      });
    },
  };
}

describe('askAside', () => {
  test('asks the session it was opened on, with the question and the margin turns', async () => {
    const fake = fakeFetch(200, { answer: 'porque el token caducó' });
    const answer = await askAside(
      'http://localhost:8099',
      'sess-1',
      '¿por qué falló?',
      [
        { role: 'user', content: '¿y antes?' },
        { role: 'assistant', content: 'antes iba' },
      ],
      'es',
      fake.doFetch,
    );

    expect(answer).toEqual({ answer: 'porque el token caducó' });
    expect(fake.calls.length).toBe(1);
    expect(fake.calls[0].url).toBe('http://localhost:8099/api/sessions/sess-1/btw');
    expect(fake.calls[0].init.method).toBe('POST');
    expect(JSON.parse(String(fake.calls[0].init.body))).toEqual({
      question: '¿por qué falló?',
      turns: [
        { role: 'user', content: '¿y antes?' },
        { role: 'assistant', content: 'antes iba' },
      ],
      lang: 'es',
    });
  });

  test('a server that names a reason passes it through instead of inventing an answer', async () => {
    const fake = fakeFetch(200, { reason: 'no_model' });
    expect(await askAside('', 'sess-1', 'hola', [], 'en', fake.doFetch)).toEqual({
      answer: null,
      reason: 'no_model',
    });
  });

  test('an empty question never leaves the tab', async () => {
    const fake = fakeFetch(200, { answer: 'nada' });
    expect(await askAside('http://x', 'sess-1', '   ', [], 'es', fake.doFetch)).toEqual({
      answer: null,
      reason: 'empty',
    });
    expect(fake.calls.length).toBe(0);
  });

  test('a server that does not answer is unreachable, not a failed model', async () => {
    const fake = fakeFetch(500, { error: 'boom' });
    expect(await askAside('http://x', 'sess-1', 'hola', [], 'es', fake.doFetch)).toEqual({
      answer: null,
      reason: 'unreachable',
    });

    const thrown = async () => {
      throw new Error('offline');
    };
    expect(await askAside('http://x', 'sess-1', 'hola', [], 'es', thrown)).toEqual({
      answer: null,
      reason: 'unreachable',
    });
  });
});
