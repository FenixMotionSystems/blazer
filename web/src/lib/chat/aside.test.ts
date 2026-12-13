import { describe, expect, test } from 'bun:test';
import { askAside } from './aside';

/** An SSE body built from frames, so a read can be split anywhere. */
function sse(frames: string[]): ReadableStream<Uint8Array> {
  const encoder = new TextEncoder();
  return new ReadableStream({
    start(controller) {
      for (const frame of frames) controller.enqueue(encoder.encode(frame));
      controller.close();
    },
  });
}

/** A fetch that answers `body` with `status`. */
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

/** A fetch that answers a stream. */
function fakeStream(frames: string[]): {
  calls: { url: string; init: RequestInit }[];
  doFetch: (url: string, init: RequestInit) => Promise<Response>;
} {
  const calls: { url: string; init: RequestInit }[] = [];
  return {
    calls,
    doFetch: async (url: string, init: RequestInit) => {
      calls.push({ url, init });
      return new Response(sse(frames), {
        status: 200,
        headers: { 'content-type': 'text/event-stream' },
      });
    },
  };
}

describe('askAside', () => {
  test('asks the session it was opened on, with the question and the margin turns', async () => {
    const fake = fakeStream(['data: {"answer":"porque el token caducó"}\n\n']);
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

  test('the text reaches the panel as it is written, and the answer closes it', async () => {
    const fake = fakeStream([
      'data: {"token":"porque "}\n\n',
      'data: {"token":"el token "}\n\n',
      // A read can land in the middle of a frame: the rest of it must not be
      // parsed as a frame of its own.
      'data: {"tok',
      'en":"caducó"}\n\ndata: {"answer":"porque el token caducó"}\n\n',
    ]);
    const chunks: string[] = [];
    const answer = await askAside(
      'http://x',
      'sess-1',
      'hola',
      [],
      'es',
      fake.doFetch,
      (chunk) => chunks.push(chunk),
    );

    expect(chunks).toEqual(['porque ', 'el token ', 'caducó']);
    expect(answer).toEqual({ answer: 'porque el token caducó' });
  });

  test('a stream that closed without its closing frame keeps what was written', async () => {
    const fake = fakeStream(['data: {"token":"a medias"}\n\n']);
    expect(await askAside('http://x', 'sess-1', 'hola', [], 'en', fake.doFetch)).toEqual({
      answer: 'a medias',
    });
  });

  test('a heartbeat or a frame this client does not know is not an answer', async () => {
    const fake = fakeStream([
      ': heartbeat\n\n',
      'data: not json\n\n',
      'data: {"answer":"sí"}\n\n',
    ]);
    expect(await askAside('http://x', 'sess-1', 'hola', [], 'es', fake.doFetch)).toEqual({
      answer: 'sí',
    });
  });

  test('a server that names a reason passes it through instead of inventing an answer', async () => {
    const fake = fakeStream(['data: {"reason":"no_model"}\n\n']);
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
    const fake = fakeFetch(502, { error: 'boom' });
    expect(await askAside('http://x', 'sess-1', 'hola', [], 'es', fake.doFetch)).toEqual({
      answer: null,
      reason: 'unreachable',
    });
    const thrown = async () => {
      throw new Error('network down');
    };
    expect(await askAside('http://x', 'sess-1', 'hola', [], 'es', thrown)).toEqual({
      answer: null,
      reason: 'unreachable',
    });
  });
});
