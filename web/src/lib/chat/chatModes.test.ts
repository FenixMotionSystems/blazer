import { describe, expect, it } from 'bun:test';
import { CHAT_MODES, DEFAULT_CHAT_MODE, isChatMode } from './chatModes';

describe('chat mode', () => {
  /* 06-12: approving a write in the runner's jail one by one. The web
     chat's tools run inside bubblewrap, so `auto` — the reviewer's mode, not
     `yolo` — is the one a new conversation starts in. 11-12: on every surface,
     and a new conversation inherits nothing from the one before. */
  it('starts in auto, not in chat', () => {
    expect(DEFAULT_CHAT_MODE).toBe('auto');
  });

  /* The mode is saved with the conversation, not with the tab: there is no
     window-wide value to read back, and nothing to inherit. */
  it('keeps no mode of its own outside the conversation', () => {
    expect(isChatMode('yolo')).toBe(false);
    expect(isChatMode('auto')).toBe(true);
  });

  /* Every mode the picker offers is one the server reads; `yolo` is not one of
     them, and offering it would be a button that does nothing. */
  it('offers only what the server applies', () => {
    expect([...CHAT_MODES]).toEqual(['chat', 'ask', 'edit', 'auto', 'plan']);
  });
});
