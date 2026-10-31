import { describe, test, expect } from 'bun:test';
import {
  rememberTemporaryChat,
  temporaryChatToReopen,
  forgetIfMissingTemporaryChat,
} from './temporaryChatResume';

function memoryStorage(): Pick<Storage, 'getItem' | 'setItem' | 'removeItem'> {
  const data = new Map<string, string>();
  return {
    getItem: (key) => data.get(key) ?? null,
    setItem: (key, value) => void data.set(key, value),
    removeItem: (key) => void data.delete(key),
  };
}

// 2026-10-31: a refresh lost a temporary chat whose agent was still working.
// The server now keeps it for a day; the page has to find its way back to it.
describe('temporaryChatResume', () => {
  test('the open temporary chat is reopened after a reload', () => {
    const storage = memoryStorage();
    rememberTemporaryChat(storage, 'temp-1');
    expect(temporaryChatToReopen(storage, ['saved-1'])).toBe('temp-1');
  });

  test('nothing to reopen once a saved chat is open, or the chat was listed', () => {
    const storage = memoryStorage();
    rememberTemporaryChat(storage, 'temp-1');
    rememberTemporaryChat(storage, null);
    expect(temporaryChatToReopen(storage, [])).toBeNull();

    rememberTemporaryChat(storage, 'temp-2');
    expect(temporaryChatToReopen(storage, ['temp-2'])).toBeNull();
  });

  test('a temporary chat the server already swept is forgotten quietly', () => {
    const storage = memoryStorage();
    rememberTemporaryChat(storage, 'temp-1');
    expect(forgetIfMissingTemporaryChat(storage, "Session 'other' not found")).toBe(false);
    expect(forgetIfMissingTemporaryChat(storage, "Session 'temp-1' not found")).toBe(true);
    expect(temporaryChatToReopen(storage, [])).toBeNull();
  });
});
