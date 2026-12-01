import { describe, test, expect } from 'bun:test';
import { isPlaceholderSessionTitle, recentSessions } from './sessionTitle';

describe('isPlaceholderSessionTitle', () => {
  test('the server placeholder counts whatever language the web is in', () => {
    // The server names an untitled chat "New conversation" in English; with the
    // web in Spanish that used to read as a real title and stuck in the header.
    expect(isPlaceholderSessionTitle('New conversation')).toBe(true);
    expect(isPlaceholderSessionTitle('Nueva conversación')).toBe(true);
    expect(isPlaceholderSessionTitle('Nuevo chat')).toBe(true);
    expect(isPlaceholderSessionTitle('  new conversation ')).toBe(true);
  });

  test('an empty title is a placeholder too', () => {
    expect(isPlaceholderSessionTitle('')).toBe(true);
    expect(isPlaceholderSessionTitle(undefined)).toBe(true);
  });

  test('a real title is not', () => {
    expect(isPlaceholderSessionTitle('Subtítulos en tiempo real')).toBe(false);
  });
});

describe('recentSessions', () => {
  const session = (id: string, messageCount: number | undefined, extra = {}) => ({
    id,
    title: id,
    lastAt: '2026-12-01T10:00:00.000Z',
    ...(messageCount === undefined ? {} : { messageCount }),
    ...extra,
  });

  test('a session nobody has written in is not listed', () => {
    // The socket opens a session and the server lists it before a single
    // message exists; PENDIENTES 21-11 describes "New conversation" sitting in
    // Recientes for exactly that reason.
    const listed = recentSessions([session('empty', 0), session('used', 4)], {
      activeId: null,
    });
    expect(listed.map((entry) => entry.id)).toEqual(['used']);
  });

  test('the empty session on screen stays listed while you type', () => {
    const listed = recentSessions([session('empty', 0), session('used', 4)], {
      activeId: 'empty',
    });
    expect(listed.map((entry) => entry.id)).toEqual(['empty', 'used']);
  });

  test('a session whose count is unknown is never hidden', () => {
    // Direct mode has no server count and older persisted entries carry none:
    // hiding a conversation that has content is worse than showing an empty one.
    const listed = recentSessions([session('unknown', undefined)], { activeId: null });
    expect(listed.map((entry) => entry.id)).toEqual(['unknown']);
  });

  test('a session inside a project is not a recent', () => {
    const listed = recentSessions(
      [session('in-project', 3), session('loose', 3), session('tagged', 3, { projectSlug: 'obra' })],
      { activeId: null, projectSessionIds: new Set(['in-project']) },
    );
    expect(listed.map((entry) => entry.id)).toEqual(['loose']);
  });
});
