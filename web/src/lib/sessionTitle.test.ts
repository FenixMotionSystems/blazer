import { describe, test, expect } from 'bun:test';
import { isPlaceholderSessionTitle } from './sessionTitle';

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
