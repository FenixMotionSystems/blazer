import { describe, expect, it } from 'bun:test';
import {
  CHAT_MODE_STORAGE_KEY,
  CHAT_MODES,
  DEFAULT_CHAT_MODE,
  loadChatMode,
  saveChatMode,
} from './chatModes';

/** The two calls this file makes on `localStorage`, and nothing else. */
function fakeStorage(seed: Record<string, string> = {}) {
  const data = { ...seed };
  return {
    data,
    getItem: (key: string) => (key in data ? data[key] : null),
    setItem: (key: string, value: string) => { data[key] = value; },
    removeItem: (key: string) => { delete data[key]; },
  };
}

describe('chat mode', () => {
  /* 06-12: approving a write in the runner's jail one by one. The web
     chat's tools run inside bubblewrap, so `auto` — the reviewer's mode, not
     `yolo` — is the one a new conversation starts in. */
  it('starts in auto, not in chat', () => {
    expect(DEFAULT_CHAT_MODE).toBe('auto');
    expect(loadChatMode(fakeStorage())).toBe('auto');
  });

  it('remembers the mode this browser chose', () => {
    const storage = fakeStorage();
    saveChatMode('plan', storage);
    expect(storage.data[CHAT_MODE_STORAGE_KEY]).toBe('plan');
    expect(loadChatMode(storage)).toBe('plan');
  });

  /* A mode that no longer exists (or a hand-edited value) must not leave the
     chat sending a name the server folds back to `chat` in silence. */
  it('ignores a stored value that is not a mode', () => {
    expect(loadChatMode(fakeStorage({ [CHAT_MODE_STORAGE_KEY]: 'yolo' }))).toBe('auto');
    expect(loadChatMode(fakeStorage({ [CHAT_MODE_STORAGE_KEY]: '' }))).toBe('auto');
  });

  it('does not try to remember anything on the server', () => {
    expect(loadChatMode(null)).toBe('auto');
    expect(() => saveChatMode('ask', null)).not.toThrow();
  });

  /* Every mode the picker offers is one the server reads; `yolo` is not one of
     them, and offering it would be a button that does nothing. */
  it('offers only what the server applies', () => {
    expect([...CHAT_MODES]).toEqual(['chat', 'ask', 'edit', 'auto', 'plan']);
  });
});
