import { describe, test, expect } from 'bun:test';
import { mergeInFlightAssistant } from './streamResume';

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
