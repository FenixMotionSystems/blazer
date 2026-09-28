// Silence limits and empty-stream diagnosis for a chat-completions stream the
// browser reads directly from a provider (web "direct mode").
//
// Mirrors `crates/blazer-common/src/stream_guard.rs`: the same two deadlines,
// the same defaults, the same diagnosis. Before this the fetch had no timeout
// and only `delta.content` counted, so a provider that stalled hung the turn
// forever, and one that streamed only reasoning, or an error object inside a
// 200, ended as an EMPTY answer with nothing said about it.
//
// Two deadlines, deliberately separate, and NO total timeout:
//   - first byte: from sending the request to the first thing that arrives. A
//     local llama.cpp sends nothing while it prefills a big prompt, which takes
//     minutes on a Tesla P100 or an MI50.
//   - silence: the longest gap between two arrivals once the stream started.
//     ANY bytes count: reasoning, tool-call deltas, keep-alive comments.
// A slow model that keeps producing is never cut, however long the answer.

export interface StreamLimits {
  firstByteMs: number;
  silenceMs: number;
}

/** Local and LAN: 15 min to the first byte (prefill), 5 min of silence. */
export const LOCAL_LIMITS: StreamLimits = { firstByteMs: 900_000, silenceMs: 300_000 };

/** Cloud: 5 min to the first byte (hidden reasoning is silent), 3 of silence. */
export const CLOUD_LIMITS: StreamLimits = { firstByteMs: 300_000, silenceMs: 180_000 };

export interface StreamLimitsInput {
  source?: string | null;
  baseUrl?: string | null;
  firstByteTimeoutSecs?: number | null;
  silenceTimeoutSecs?: number | null;
}

/** Loopback, private, link-local, `localhost`, `.local` and single-label hosts. */
export function isLocalEndpoint(baseUrl: string): boolean {
  let host: string;
  try {
    host = new URL(baseUrl.trim()).hostname.toLowerCase();
  } catch {
    return true;
  }
  host = host.replace(/^\[|\]$/g, '');
  const v4 = host.match(/^(\d{1,3})\.(\d{1,3})\.(\d{1,3})\.(\d{1,3})$/);
  if (v4) {
    const a = Number(v4[1]);
    const b = Number(v4[2]);
    return a === 127 || a === 10 || (a === 192 && b === 168) || (a === 172 && b >= 16 && b <= 31) || (a === 169 && b === 254);
  }
  if (host.includes(':')) return host === '::1';
  return host === 'localhost' || host.endsWith('.local') || !host.includes('.');
}

const usable = (secs: number | null | undefined): secs is number =>
  typeof secs === 'number' && Number.isFinite(secs) && secs > 0;

/**
 * Defaults by the provider's declared `source`; when it declared none, by the
 * address. Unknown falls on the generous side: cutting a slow model that was
 * working is worse than waiting for a dead one. Per-provider overrides (in
 * seconds) replace only what they set; zero or junk is ignored.
 */
export function streamLimitsFor(input: StreamLimitsInput = {}): StreamLimits {
  const source = input.source?.trim().toLowerCase();
  let base: StreamLimits;
  if (source) base = source === 'cloud' ? CLOUD_LIMITS : LOCAL_LIMITS;
  else if (input.baseUrl) base = isLocalEndpoint(input.baseUrl) ? LOCAL_LIMITS : CLOUD_LIMITS;
  else base = LOCAL_LIMITS;
  return {
    firstByteMs: usable(input.firstByteTimeoutSecs) ? input.firstByteTimeoutSecs * 1000 : base.firstByteMs,
    silenceMs: usable(input.silenceTimeoutSecs) ? input.silenceTimeoutSecs * 1000 : base.silenceMs,
  };
}

function describeDuration(ms: number): string {
  if (ms < 1000) return `${Math.round(ms)} ms`;
  const secs = ms / 1000;
  if (secs < 120) return `${Math.round(secs)} s`;
  return `${Math.round(secs / 60)} min`;
}

export type StreamGuardKind = 'first-byte' | 'silence' | 'provider-error' | 'empty';

/** Why a stream ended without an answer. `message` is meant for the user. */
export class StreamGuardError extends Error {
  readonly kind: StreamGuardKind;
  constructor(kind: StreamGuardKind, message: string) {
    super(message);
    this.name = 'StreamGuardError';
    this.kind = kind;
  }
}

/**
 * If this SSE frame carries an error, the text to show for it. Covers the
 * OpenAI shapes (`{"error":{"message":..,"type":..}}`, `{"error":"text"}`),
 * Anthropic's `event: error` frame, and any frame that follows an
 * `event: error` line, whatever its body looks like.
 */
export function streamErrorInFrame(eventName: string | null, data: unknown): string | null {
  if (data === null || typeof data !== 'object') return null;
  const record = data as Record<string, unknown>;
  const announced = eventName?.trim().toLowerCase() === 'error';
  const typed = record.type === 'error';
  const error = record.error !== null && record.error !== undefined ? record.error : undefined;
  if (!announced && !typed && error === undefined) return null;
  const body = error ?? record;
  let text: string;
  if (typeof body === 'string') {
    text = body;
  } else if (typeof body === 'object' && body !== null) {
    const map = body as Record<string, unknown>;
    const message = typeof map.message === 'string' && map.message ? map.message : null;
    const rawKind = map.type ?? map.code;
    const kind = (typeof rawKind === 'string' || typeof rawKind === 'number') && String(rawKind) !== '' && rawKind !== 'error'
      ? String(rawKind)
      : null;
    text = message && kind ? `${message} (${kind})` : (message ?? kind ?? JSON.stringify(body));
  } else {
    text = String(body);
  }
  return text.slice(0, 500);
}

export function diagnoseEmptyStream(stream: { reasoningChars: number; finishReason?: string | null; detail?: string | null }): string {
  const finish = stream.finishReason?.trim() ? ` (motivo de fin: ${stream.finishReason.trim()})` : '';
  if (stream.reasoningChars > 0) {
    return `El modelo solo produjo razonamiento (${stream.reasoningChars} caracteres) y ninguna respuesta${finish}. `
      + 'Puede haber gastado todo su límite de salida pensando: reintenta, sube el límite de salida o baja el esfuerzo de razonamiento.';
  }
  const detail = stream.detail?.trim() ? `: ${stream.detail.trim().slice(0, 500)}` : '';
  return `El stream se cerró sin nada: ni texto, ni razonamiento, ni llamadas a herramientas${finish}${detail}`;
}

function stallError(kind: 'first-byte' | 'silence', limits: StreamLimits): StreamGuardError {
  if (kind === 'silence') {
    return new StreamGuardError(
      'silence',
      `El proveedor se quedó en silencio: no llegó nada en ${describeDuration(limits.silenceMs)} a mitad de la respuesta `
        + '(límite de silencio). La conexión probablemente está muerta; reintenta, o sube el límite de este proveedor si el modelo es solo lento.',
    );
  }
  return new StreamGuardError(
    'first-byte',
    `El proveedor no respondió en ${describeDuration(limits.firstByteMs)} (límite de primer byte). `
      + 'Un modelo local puede estar leyendo un prompt muy grande: sube el límite de este proveedor si es el caso; si no, está bloqueado, reintenta.',
  );
}

/**
 * Close out the assistant message a turn was streaming into when the turn ends
 * on an error: no stuck "thinking" spinner, and the message is done. A turn
 * that only reasoned leaves a bubble with thinking text and no answer, and the
 * error is shown beside it, not in it.
 */
export function settleStreamingMessage(
  message: { role?: string; isThinking?: boolean; done?: boolean } | null | undefined,
): void {
  if (!message || message.role !== 'assistant') return;
  message.isThinking = false;
  message.done = true;
}

export interface GuardedChatStreamOptions {
  /** Starts the request; must honour the signal so the guard can abort it. */
  fetch: (signal: AbortSignal) => Promise<Response>;
  limits: StreamLimits;
  onText: (chunk: string) => void;
  /** Reasoning / thinking deltas. They count as activity whether or not shown. */
  onReasoning?: (chunk: string) => void;
}

export interface GuardedChatStreamResult {
  finishReason: string | null;
}

const REASONING_KEYS = ['reasoning_content', 'reasoning_text', 'reasoning'] as const;

/**
 * Read a chat-completions SSE stream under the two deadlines, feeding text and
 * reasoning to the callbacks. Resolves when the stream finished with an
 * answer (text or tool calls); otherwise throws a {@link StreamGuardError}
 * that says which limit tripped, what error the provider sent inside the
 * stream, or why the answer came back empty. HTTP errors throw a plain Error
 * carrying the response body.
 */
export async function guardedChatStream(options: GuardedChatStreamOptions): Promise<GuardedChatStreamResult> {
  const { limits } = options;
  const controller = new AbortController();
  let started = false;
  let stalled: 'first-byte' | 'silence' | null = null;
  let timer: ReturnType<typeof setTimeout> | undefined;

  const arm = () => {
    if (timer !== undefined) clearTimeout(timer);
    timer = setTimeout(() => {
      stalled = started ? 'silence' : 'first-byte';
      controller.abort();
    }, started ? limits.silenceMs : limits.firstByteMs);
  };
  // Re-throw as a stall when the abort was ours, whatever the runtime threw.
  const rethrow = (error: unknown): never => {
    if (stalled) throw stallError(stalled, limits);
    throw error;
  };

  arm();
  try {
    let response: Response;
    try {
      response = await options.fetch(controller.signal);
    } catch (error) {
      return rethrow(error);
    }

    if (!response.ok) {
      let body = '';
      try {
        body = await response.text();
      } catch (error) {
        return rethrow(error);
      }
      throw new Error(body || `HTTP ${response.status}`);
    }

    const reader = response.body?.getReader();
    if (!reader) throw new Error('Streaming no disponible en esta respuesta');

    const decoder = new TextDecoder();
    let buffer = '';
    let pendingEvent: string | null = null;
    let lastDetail = '';
    let emittedText = false;
    let sawToolCall = false;
    let reasoningChars = 0;
    let finishReason: string | null = null;
    let finished = false;

    const handleLine = (rawLine: string): void => {
      const line = rawLine.trim();
      if (!line.startsWith('data:')) {
        if (line.startsWith('event:')) pendingEvent = line.slice(6).trim();
        else if (line) lastDetail = line.slice(0, 500);
        return;
      }
      const eventName = pendingEvent;
      pendingEvent = null;
      const payload = line.slice(5).trim();
      if (payload === '[DONE]') {
        finished = true;
        return;
      }
      if (!payload) return;
      let parsed: unknown;
      try {
        parsed = JSON.parse(payload);
      } catch {
        // `event: error` with a body that is not JSON at all.
        if (eventName?.toLowerCase() === 'error') {
          throw new StreamGuardError('provider-error', `El proveedor mandó un error dentro del stream: ${payload.slice(0, 500)}`);
        }
        return;
      }
      // An error can arrive inside a 200: the status line was already sent
      // when the provider failed.
      const failure = streamErrorInFrame(eventName, parsed);
      if (failure) throw new StreamGuardError('provider-error', `El proveedor mandó un error dentro del stream: ${failure}`);
      lastDetail = payload.slice(0, 500);

      const choices = (parsed as { choices?: Array<Record<string, unknown>> }).choices;
      if (!Array.isArray(choices)) return;
      for (const choice of choices) {
        const delta = (choice.delta ?? {}) as Record<string, unknown>;
        for (const key of REASONING_KEYS) {
          const chunk = delta[key];
          if (typeof chunk === 'string' && chunk) {
            reasoningChars += chunk.length;
            options.onReasoning?.(chunk);
            break;
          }
        }
        const message = (choice.message ?? {}) as Record<string, unknown>;
        const content = typeof delta.content === 'string' && delta.content
          ? delta.content
          : typeof message.content === 'string' ? message.content : '';
        if (content) {
          emittedText = true;
          options.onText(content);
        }
        if (Array.isArray(delta.tool_calls) && delta.tool_calls.length > 0) sawToolCall = true;
        if (typeof choice.finish_reason === 'string' && choice.finish_reason) finishReason = choice.finish_reason;
      }
    };

    while (!finished) {
      let chunk: Awaited<ReturnType<typeof reader.read>>;
      try {
        chunk = await reader.read();
      } catch (error) {
        return rethrow(error);
      }
      // Anything at all is proof the provider is alive: a keep-alive comment,
      // a reasoning chunk, a tool-call fragment.
      started = true;
      arm();

      buffer += decoder.decode(chunk.value ?? new Uint8Array(), { stream: !chunk.done });
      let newline = buffer.indexOf('\n');
      while (newline !== -1 && !finished) {
        const line = buffer.slice(0, newline);
        buffer = buffer.slice(newline + 1);
        handleLine(line);
        newline = buffer.indexOf('\n');
      }
      if (chunk.done) {
        // A last line with no trailing newline: a final frame, or a plain JSON
        // error body.
        if (buffer.trim() && !finished) {
          const rest = buffer.trim();
          buffer = '';
          if (rest.startsWith('data:') || rest.startsWith('event:')) {
            handleLine(rest);
          } else {
            lastDetail = rest.slice(0, 500);
          }
        }
        break;
      }
    }

    if (!emittedText && !sawToolCall) {
      // A plain JSON error body (no `data:` framing) inside a 200.
      try {
        const failure = streamErrorInFrame(null, JSON.parse(lastDetail));
        if (failure) throw new StreamGuardError('provider-error', `El proveedor mandó un error dentro del stream: ${failure}`);
      } catch (error) {
        if (error instanceof StreamGuardError) throw error;
      }
      throw new StreamGuardError('empty', diagnoseEmptyStream({ reasoningChars, finishReason, detail: lastDetail }));
    }
    return { finishReason };
  } finally {
    if (timer !== undefined) clearTimeout(timer);
    // Release the connection if we stopped reading early (an error frame, an
    // early [DONE]); a no-op once the stream has ended.
    if (!controller.signal.aborted) controller.abort();
  }
}
