import { describe, test, expect } from 'bun:test';
import { appendBackgroundDelta, mergeInFlightAssistant } from './streamResume';
import type { ChatMessage } from '$lib/types';

type Msg = { id: string; role: string; content: string; done?: boolean };

const user = (id: string, content: string): Msg => ({ id, role: 'user', content, done: true });
const assistant = (id: string, content: string, done: boolean): Msg => ({ id, role: 'assistant', content, done });

describe('mergeInFlightAssistant', () => {
  test('returns the server snapshot untouched when the session is not generating', () => {
    const server = [user('u1', 'hola'), assistant('a1', 'respuesta', true)];
    const local = [user('u1', 'hola'), assistant('a2', 'parcial', false)];
    expect(mergeInFlightAssistant(server, local, false)).toEqual(server);
  });

  test('appends the trailing in-flight assistant to a snapshot ending in a user message', () => {
    const partial = assistant('a2', 'la respuesta va por aqu', false);
    const server = [user('u1', 'hola'), user('u2', 'sigue')];
    const local = [partial];
    expect(mergeInFlightAssistant(server, local, true)).toEqual([...server, partial]);
  });

  test('appends only the trailing partial, never earlier local messages', () => {
    const partial = assistant('a9', 'stream en curso', false);
    const server = [user('u1', 'hola')];
    const local = [user('u-local', 'duplicada'), partial];
    expect(mergeInFlightAssistant(server, local, true)).toEqual([...server, partial]);
  });

  test('keeps the snapshot when the local tail is a finished assistant message', () => {
    const server = [user('u1', 'hola')];
    const local = [assistant('a1', 'ya terminada', true)];
    expect(mergeInFlightAssistant(server, local, true)).toEqual(server);
  });

  test('keeps the snapshot when it already ends in an assistant message', () => {
    // While generating, a trailing server-side assistant message means the
    // snapshot is at least as fresh as the local buffer (e.g. a partial persist
    // on cancel) — appending would duplicate the reply.
    const server = [user('u1', 'hola'), assistant('a1', 'persistida', true)];
    const local = [assistant('a2', 'parcial vieja', false)];
    expect(mergeInFlightAssistant(server, local, true)).toEqual(server);
  });

  test('handles an empty local buffer', () => {
    const server = [user('u1', 'hola')];
    expect(mergeInFlightAssistant(server, [], true)).toEqual(server);
  });

  test('handles an empty snapshot with a live partial (session not yet persisted)', () => {
    const partial = assistant('a1', 'primeros tokens', false);
    expect(mergeInFlightAssistant([], [partial], true)).toEqual([partial]);
  });
});

describe('appendBackgroundDelta', () => {
  const fresh = (): ChatMessage => ({ id: 'new', role: 'assistant', content: '', timestamp: 't', done: false });

  test('creates an assistant reply when the buffer is empty', () => {
    const buf: ChatMessage[] = [];
    appendBackgroundDelta(buf, 'chunk', 'hola', fresh);
    expect(buf.length).toBe(1);
    expect(buf[0].content).toBe('hola');
  });

  test('extends the unfinished reply at the tail instead of starting a new bubble', () => {
    const buf: ChatMessage[] = [fresh()];
    appendBackgroundDelta(buf, 'chunk', 'ho', fresh);
    appendBackgroundDelta(buf, 'chunk', 'la', fresh);
    expect(buf.length).toBe(1);
    expect(buf[0].content).toBe('hola');
  });

  test('starts a new bubble after a finished reply, never writing into it', () => {
    const finished: ChatMessage = { ...fresh(), content: 'ya terminada', done: true };
    const buf: ChatMessage[] = [finished];
    appendBackgroundDelta(buf, 'chunk', 'nueva', fresh);
    expect(buf.length).toBe(2);
    expect(buf[0].content).toBe('ya terminada');
    expect(buf[1].content).toBe('nueva');
  });

  test('routes thinking into thinkingContent on the same reply, not into the answer', () => {
    const buf: ChatMessage[] = [];
    appendBackgroundDelta(buf, 'thinking', 'pien', fresh);
    appendBackgroundDelta(buf, 'thinking', 'so', fresh);
    expect(buf.length).toBe(1);
    expect(buf[0].isThinking).toBe(true);
    expect(buf[0].thinkingContent).toBe('pienso');
    expect(buf[0].content).toBe('');
  });

  test('marks thinking done once answer text follows it', () => {
    const buf: ChatMessage[] = [];
    appendBackgroundDelta(buf, 'thinking', 'razono', fresh);
    expect(buf[0].isThinkingDone).toBeUndefined();
    appendBackgroundDelta(buf, 'chunk', 'respuesta', fresh);
    expect(buf[0].isThinkingDone).toBe(true);
    expect(buf[0].content).toBe('respuesta');
  });
});
