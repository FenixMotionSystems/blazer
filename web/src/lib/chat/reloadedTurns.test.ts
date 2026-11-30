import { describe, test, expect } from 'bun:test';
import { placeTurnArtifactsAtEnd, keepLocalIds } from './reloadedTurns';
import type { ChatMessage } from '../types';

// 30-11: live, an artifact's card moves to the turn's final answer; a reload
// put it back on the tool-call message, and the reload itself (fired by the
// session's new title) repainted every message because the server's ids are
// not the ones the live stream made up — the list is keyed by id.

const card = (id: string) => ({ id, name: `${id}.csv`, type: 'xls' as const });

const user = (id: string, content = 'hola'): ChatMessage => ({ id, role: 'user', content });
const assistant = (id: string, extra: Partial<ChatMessage> = {}): ChatMessage => ({
  id,
  role: 'assistant',
  content: '',
  done: true,
  ...extra,
});

describe('placeTurnArtifactsAtEnd', () => {
  test('moves a card from the tool-call message to the turn final answer', () => {
    const messages = [
      user('u1'),
      assistant('a1', { attachments: [card('frutas')] }),
      assistant('a2', { content: 'Listo.' }),
    ];
    const placed = placeTurnArtifactsAtEnd(messages);
    expect(placed[1].attachments ?? []).toEqual([]);
    expect(placed[2].attachments).toEqual([card('frutas')]);
  });

  test('keeps each turn cards inside that turn', () => {
    const messages = [
      user('u1'),
      assistant('a1', { attachments: [card('uno')] }),
      assistant('a2', { content: 'Listo.' }),
      user('u2'),
      assistant('a3', { attachments: [card('dos')] }),
      assistant('a4', { content: 'Hecho.' }),
    ];
    const placed = placeTurnArtifactsAtEnd(messages);
    expect(placed[2].attachments).toEqual([card('uno')]);
    expect(placed[5].attachments).toEqual([card('dos')]);
  });

  test('a cut turn with no later answer leaves the card where it is', () => {
    const messages = [user('u1'), assistant('a1', { attachments: [card('frutas')] })];
    const placed = placeTurnArtifactsAtEnd(messages);
    expect(placed[1].attachments).toEqual([card('frutas')]);
  });

  test('never moves what the user attached', () => {
    const messages = [
      user('u1'),
      { ...user('u1b'), attachments: [card('mio')] },
      assistant('a1', { content: 'Visto.' }),
    ];
    // A user message starts its own turn; its upload stays on it.
    const placed = placeTurnArtifactsAtEnd(messages);
    expect(placed[1].attachments).toEqual([card('mio')]);
    expect(placed[2].attachments ?? []).toEqual([]);
  });

  test('does not duplicate a card already on the final answer', () => {
    const messages = [
      user('u1'),
      assistant('a1', { attachments: [card('frutas')] }),
      assistant('a2', { content: 'Listo.', attachments: [card('frutas')] }),
    ];
    const placed = placeTurnArtifactsAtEnd(messages);
    expect(placed[2].attachments).toEqual([card('frutas')]);
  });
});

describe('keepLocalIds', () => {
  test('a reload of the open conversation keeps the ids already on screen', () => {
    const local = [user('local-u'), assistant('local-a1'), assistant('local-a2')];
    const reloaded = [user('srv-u'), assistant('srv-a1'), assistant('srv-a2', { content: 'x' })];
    const kept = keepLocalIds(local, reloaded);
    expect(kept.map((m) => m.id)).toEqual(['local-u', 'local-a1', 'local-a2']);
    // The content is the server's: only the identity is kept.
    expect(kept[2].content).toBe('x');
  });

  test('when the shapes differ the server snapshot wins untouched', () => {
    const local = [user('local-u'), assistant('local-a1')];
    const reloaded = [user('srv-u'), assistant('srv-a1'), user('srv-u2'), assistant('srv-a2')];
    expect(keepLocalIds(local, reloaded).map((m) => m.id)).toEqual([
      'srv-u',
      'srv-a1',
      'srv-u2',
      'srv-a2',
    ]);
  });

  test('roles out of step count as a different shape', () => {
    const local = [user('local-u'), assistant('local-a1')];
    const reloaded = [assistant('srv-a0'), assistant('srv-a1')];
    expect(keepLocalIds(local, reloaded).map((m) => m.id)).toEqual(['srv-a0', 'srv-a1']);
  });
});
