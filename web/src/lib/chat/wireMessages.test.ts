import { describe, expect, test } from 'bun:test';
import { mapWireMessages, type WireChatMessage } from './wireMessages';

// 09-12: the red card «No se ha podido enviar» was the live `error` frame and
// nothing else, so it died with the tab that saw it. The server keeps the
// failed turn in the transcript now and sends it back as a message of its own
// kind; the reloaded chat paints the same card, on the message that asked.
const TURN_FAILED = 'turn_failed';

/// The two sentences a cut turn is worded with here (`$lib/chat/cutMarks`).
const CUT = {
  provider: '_[Turno cortado: el proveedor falló.]_',
  outputLimit: '_[Turno cortado: se agotó la salida.]_',
};

function clock(timestamp: string): string {
  return timestamp.slice(11, 16);
}

function wire(overrides: Partial<WireChatMessage> & { role: WireChatMessage['role'] }): WireChatMessage {
  return {
    id: overrides.id ?? `${overrides.role}-1`,
    role: overrides.role,
    content: overrides.content ?? '',
    timestamp: overrides.timestamp ?? '2026-12-09T10:00:00Z',
    kind: overrides.kind ?? null,
    thinking: overrides.thinking ?? null,
    tools: overrides.tools ?? [],
    attachments: overrides.attachments ?? [],
  };
}

describe('a failed turn the server kept in the transcript', () => {
  test('lands on the message that asked, where the retry lives', () => {
    const messages = mapWireMessages(
      [
        wire({ role: 'user', content: 'mira el fichero' }),
        wire({
          role: 'assistant',
          content: 'HTTP 400 Bad Request: messages: roles must alternate',
          kind: TURN_FAILED,
        }),
      ],
      clock,
      CUT,
    );

    expect(messages).toHaveLength(1);
    expect(messages[0].role).toBe('user');
    expect(messages[0].content).toBe('mira el fichero');
    expect(messages[0].errorText).toBe(
      'HTTP 400 Bad Request: messages: roles must alternate',
    );
  });

  test('a failure after half an answer lands on the answer, not on the question', () => {
    const messages = mapWireMessages(
      [
        wire({ role: 'user', content: 'y el segundo?' }),
        wire({ role: 'assistant', content: 'El segundo es' }),
        wire({ role: 'assistant', content: 'the provider closed the stream', kind: TURN_FAILED }),
      ],
      clock,
      CUT,
    );

    expect(messages).toHaveLength(2);
    expect(messages[0].errorText).toBeUndefined();
    expect(messages[1].content).toBe('El segundo es');
    expect(messages[1].errorText).toBe('the provider closed the stream');
  });

  test('a card with nothing before it is still shown, never dropped', () => {
    const messages = mapWireMessages(
      [wire({ role: 'assistant', content: 'the turn died before it started', kind: TURN_FAILED })],
      clock,
      CUT,
    );

    expect(messages).toHaveLength(1);
    expect(messages[0].errorText).toBe('the turn died before it started');
  });

  test('two failed attempts keep one card each', () => {
    const messages = mapWireMessages(
      [
        wire({ id: 'u1', role: 'user', content: 'hola' }),
        wire({ id: 'f1', role: 'assistant', content: 'no cabía', kind: TURN_FAILED }),
        wire({ id: 'u2', role: 'user', content: 'hola' }),
        wire({ id: 'f2', role: 'assistant', content: 'tampoco cabía', kind: TURN_FAILED }),
      ],
      clock,
      CUT,
    );

    expect(messages).toHaveLength(2);
    expect(messages[0].errorText).toBe('no cabía');
    expect(messages[1].errorText).toBe('tampoco cabía');
  });
});

// Lote 257: a reloaded conversation carries its compaction markers and its
// reasoning in the same wire shape the live path produces — the marker as
// {content: one-liner, compactionDetail: body} behind a <details>, the
// reasoning as isThinking/thinkingContent that MessageList paints folded
// until toggled.
describe('a reloaded compaction marker and reasoning', () => {
  test('the marker splits into the folded one-liner and the expandable detail', () => {
    const messages = mapWireMessages(
      [
        wire({
          role: 'system',
          content:
            '[Compactado:auto]\nSesión compactada · resumen · 25.7k → 491 tokens\nresumen largo\n\nMensajes: 90 → 12',
          kind: 'compaction',
        }),
      ],
      clock,
      CUT,
    );

    expect(messages).toHaveLength(1);
    expect(messages[0].kind).toBe('compaction');
    expect(messages[0].content).toBe('Sesión compactada · resumen · 25.7k → 491 tokens');
    expect(messages[0].compactionDetail).toContain('resumen largo');
    expect(messages[0].compactionDetail).toContain('Mensajes: 90 → 12');
  });

  test('a reloaded assistant turn carries its reasoning as isThinking + thinkingContent', () => {
    const messages = mapWireMessages(
      [
        wire({ role: 'user', content: 'hola' }),
        wire({
          role: 'assistant',
          content: 'respuesta',
          thinking: 'pensando en voz alta',
        }),
      ],
      clock,
      CUT,
    );

    expect(messages).toHaveLength(2);
    const answer = messages[1];
    expect(answer.isThinking).toBe(true);
    expect(answer.thinkingContent).toBe('pensando en voz alta');
    expect(answer.done).toBe(true);
  });
});
