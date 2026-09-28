import { describe, test, expect } from 'bun:test';
import {
  CLOUD_LIMITS,
  LOCAL_LIMITS,
  StreamGuardError,
  diagnoseEmptyStream,
  guardedChatStream,
  isLocalEndpoint,
  settleStreamingMessage,
  streamErrorInFrame,
  streamLimitsFor,
} from './streamGuard';

const MS = { firstByteMs: 250, silenceMs: 250 };
const enc = new TextEncoder();

type Step = { write: string } | { wait: number } | { hang: true } | { close: true };

/** A fetch whose body follows a script, and which honours the abort signal. */
function scriptedFetch(steps: Step[], opts: { headDelay?: number } = {}) {
  return (signal: AbortSignal): Promise<Response> =>
    new Promise((resolve, reject) => {
      const onAbort = () => reject(new DOMException('aborted', 'AbortError'));
      if (signal.aborted) return onAbort();
      signal.addEventListener('abort', onAbort, { once: true });
      const respond = () => {
        const stream = new ReadableStream<Uint8Array>({
          async start(controller) {
            signal.addEventListener('abort', () => {
              try { controller.error(new DOMException('aborted', 'AbortError')); } catch { /* already closed */ }
            });
            for (const step of steps) {
              if (signal.aborted) return;
              if ('write' in step) controller.enqueue(enc.encode(step.write));
              else if ('wait' in step) await new Promise((r) => setTimeout(r, step.wait));
              else if ('hang' in step) await new Promise(() => {});
              else if ('close' in step) break;
            }
            try { controller.close(); } catch { /* aborted */ }
          },
        });
        resolve(new Response(stream, { status: 200, headers: { 'content-type': 'text/event-stream' } }));
      };
      if (opts.headDelay === undefined) respond();
      else if (opts.headDelay < 0) return; // never answers at all
      else setTimeout(respond, opts.headDelay);
    });
}

const frame = (delta: Record<string, unknown>, extra: Record<string, unknown> = {}) =>
  `data: ${JSON.stringify({ choices: [{ delta, ...extra }] })}\n\n`;

async function run(steps: Step[], opts: { headDelay?: number } = {}) {
  const text: string[] = [];
  const reasoning: string[] = [];
  try {
    const result = await guardedChatStream({
      fetch: scriptedFetch(steps, opts),
      limits: MS,
      onText: (t) => text.push(t),
      onReasoning: (t) => reasoning.push(t),
    });
    return { text: text.join(''), reasoning: reasoning.join(''), result, error: null as StreamGuardError | null };
  } catch (error) {
    return { text: text.join(''), reasoning: reasoning.join(''), result: null, error: error as StreamGuardError };
  }
}

describe('limits by provider source', () => {
  test('local and LAN are generous, cloud is the tighter one, and prefill fits', () => {
    expect(streamLimitsFor({ source: 'local' })).toEqual(LOCAL_LIMITS);
    expect(streamLimitsFor({ source: 'lan' })).toEqual(LOCAL_LIMITS);
    expect(streamLimitsFor({ source: 'cloud' })).toEqual(CLOUD_LIMITS);
    expect(LOCAL_LIMITS.firstByteMs).toBeGreaterThanOrEqual(600_000);
    expect(CLOUD_LIMITS.firstByteMs).toBeLessThan(LOCAL_LIMITS.firstByteMs);
    expect(CLOUD_LIMITS.silenceMs).toBeLessThan(LOCAL_LIMITS.silenceMs);
  });

  test('the same numbers as the Rust side', () => {
    expect(LOCAL_LIMITS).toEqual({ firstByteMs: 900_000, silenceMs: 300_000 });
    expect(CLOUD_LIMITS).toEqual({ firstByteMs: 300_000, silenceMs: 180_000 });
  });

  test('a missing source is inferred from the address', () => {
    for (const url of ['http://localhost:8081', 'http://127.0.0.1:8080/v1', 'http://192.168.1.5:8080', 'http://server:8080', 'http://gpu.local:1']) {
      expect(isLocalEndpoint(url)).toBe(true);
    }
    expect(isLocalEndpoint('https://api.openai.com/v1')).toBe(false);
    expect(streamLimitsFor({ baseUrl: 'https://api.openai.com/v1' })).toEqual(CLOUD_LIMITS);
    expect(streamLimitsFor({ baseUrl: 'http://localhost:8081' })).toEqual(LOCAL_LIMITS);
  });

  test('overrides replace only what they set and ignore zero or junk', () => {
    const tuned = streamLimitsFor({ source: 'cloud', firstByteTimeoutSecs: 1200 });
    expect(tuned.firstByteMs).toBe(1_200_000);
    expect(tuned.silenceMs).toBe(CLOUD_LIMITS.silenceMs);
    expect(streamLimitsFor({ source: 'cloud', firstByteTimeoutSecs: 0, silenceTimeoutSecs: Number.NaN })).toEqual(CLOUD_LIMITS);
  });
});

describe('error frames inside a 200', () => {
  test('OpenAI, Anthropic and event-error shapes', () => {
    expect(streamErrorInFrame(null, { error: { message: 'boom', type: 'server_error' } })).toBe('boom (server_error)');
    expect(streamErrorInFrame(null, { error: 'plain' })).toBe('plain');
    expect(streamErrorInFrame('error', { type: 'error', error: { type: 'overloaded_error', message: 'Overloaded' } }))
      .toBe('Overloaded (overloaded_error)');
    expect(streamErrorInFrame('error', { message: 'no capacity' })).toBe('no capacity');
    expect(streamErrorInFrame(null, { choices: [{ delta: { content: 'hi' } }] })).toBeNull();
    expect(streamErrorInFrame(null, { choices: [], error: null })).toBeNull();
  });
});

describe('empty stream diagnosis', () => {
  test('says why', () => {
    const reasoning = diagnoseEmptyStream({ reasoningChars: 1234, finishReason: 'length' });
    expect(reasoning).toContain('solo produjo razonamiento');
    expect(reasoning).toContain('1234');
    expect(reasoning).toContain('length');
    expect(diagnoseEmptyStream({ reasoningChars: 0 })).toContain('cerró sin nada');
  });
});

describe('settleStreamingMessage', () => {
  test('a turn that ends on an error leaves no thinking spinner and a finished message', () => {
    const reasoningOnly = { role: 'assistant', isThinking: true, done: false };
    settleStreamingMessage(reasoningOnly);
    expect(reasoningOnly).toEqual({ role: 'assistant', isThinking: false, done: true });
  });

  test('leaves user messages and missing ones alone', () => {
    const user = { role: 'user', isThinking: true, done: false };
    settleStreamingMessage(user);
    expect(user).toEqual({ role: 'user', isThinking: true, done: false });
    expect(() => settleStreamingMessage(undefined)).not.toThrow();
  });
});

describe('guardedChatStream', () => {
  test('a provider that never answers trips the first-byte limit', async () => {
    const { error } = await run([], { headDelay: -1 });
    expect(error).toBeInstanceOf(StreamGuardError);
    expect(error!.kind).toBe('first-byte');
    expect(error!.message).toContain('primer byte');
  });

  test('a head with no body trips the first-byte limit', async () => {
    const { error } = await run([{ hang: true }]);
    expect(error!.kind).toBe('first-byte');
  });

  test('a stall mid-stream trips the silence limit and keeps the partial text', async () => {
    const { text, error } = await run([{ write: frame({ content: 'parcial' }) }, { hang: true }]);
    expect(text).toBe('parcial');
    expect(error!.kind).toBe('silence');
    expect(error!.message).toContain('silencio');
  });

  test('reasoning, keep-alive comments and tool-call deltas all count as activity', async () => {
    // Six gaps of 100 ms against a 250 ms limit: longer in total than either
    // limit alone, never a single gap that long.
    const { text, reasoning, error, result } = await run([
      { wait: 100 },
      { write: ': keep-alive\n\n' },
      { wait: 100 },
      { write: frame({ reasoning_content: 'hmm' }) },
      { wait: 100 },
      { write: frame({ tool_calls: [{ index: 0, function: { name: 't', arguments: '{' } }] }) },
      { wait: 100 },
      { write: ': keep-alive\n\n' },
      { wait: 100 },
      { write: frame({ content: 'listo' }, { finish_reason: 'stop' }) },
      { write: 'data: [DONE]\n\n' },
    ]);
    expect(error).toBeNull();
    expect(text).toBe('listo');
    expect(reasoning).toBe('hmm');
    expect(result!.finishReason).toBe('stop');
  });

  test('reasoning only is reported, with how much, instead of an empty answer', async () => {
    const { error, reasoning } = await run([
      { write: frame({ reasoning_content: 'abcde' }) },
      { write: frame({ reasoning: 'fghij' }, { finish_reason: 'length' }) },
      { write: 'data: [DONE]\n\n' },
    ]);
    expect(reasoning).toBe('abcdefghij');
    expect(error!.kind).toBe('empty');
    expect(error!.message).toContain('solo produjo razonamiento');
    expect(error!.message).toContain('10 caracteres');
    expect(error!.message).toContain('length');
  });

  test('an error object inside a 200 is surfaced', async () => {
    const { error } = await run([
      { write: 'data: {"error":{"message":"upstream exploded","type":"server_error"}}\n\n' },
      { write: 'data: [DONE]\n\n' },
    ]);
    expect(error!.kind).toBe('provider-error');
    expect(error!.message).toContain('error dentro del stream');
    expect(error!.message).toContain('upstream exploded');
  });

  test('event: error is surfaced', async () => {
    const { error } = await run([{ write: 'event: error\ndata: {"message":"sin capacidad"}\n\n' }, { close: true }]);
    expect(error!.kind).toBe('provider-error');
    expect(error!.message).toContain('sin capacidad');
  });

  test('a plain JSON error body inside a 200 is surfaced', async () => {
    const { error } = await run([{ write: '{"error":{"message":"cuota agotada"}}' }, { close: true }]);
    expect(error!.message).toContain('cuota agotada');
  });

  test('a stream that closes with nothing says so', async () => {
    const { error } = await run([{ close: true }]);
    expect(error!.kind).toBe('empty');
    expect(error!.message).toContain('cerró sin nada');
  });

  test('a normal answer completes and reports the finish reason', async () => {
    const { text, error, result } = await run([
      { write: frame({ content: 'ho' }) },
      { write: frame({ content: 'la' }, { finish_reason: 'stop' }) },
      { write: 'data: [DONE]\n\n' },
    ]);
    expect(error).toBeNull();
    expect(text).toBe('hola');
    expect(result!.finishReason).toBe('stop');
  });

  test('a non-2xx answer keeps its body as the message', async () => {
    let caught: unknown;
    try {
      await guardedChatStream({
        fetch: async () => new Response('modelo desconocido', { status: 404 }),
        limits: MS,
        onText: () => {},
      });
    } catch (error) {
      caught = error;
    }
    expect((caught as Error).message).toContain('modelo desconocido');
  });
});
