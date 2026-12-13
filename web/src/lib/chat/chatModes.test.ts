import { describe, expect, it } from 'bun:test';
import { agentProfileChatMode, CHAT_MODES, DEFAULT_CHAT_MODE, isChatMode, profileChatMode } from './chatModes';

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

// Decision of 13-12-2026 (tanda A4): «perfil siempre overridea… hay una
// jerarquía de mando». What the chip paints is the mode the turn will run
// with, so a profile that names one is what the chip shows.
describe('the mode an agent profile names', () => {
  it('reads the wire names the server stores', () => {
    expect(profileChatMode('ask')).toBe('ask');
    expect(profileChatMode('plan')).toBe('plan');
    expect(profileChatMode('accept_edits')).toBe('edit');
    expect(profileChatMode('bypass_permissions')).toBe('auto');
  });

  /* The picker does not offer `yolo` — the server would fold that name into
     `chat` — but a profile may carry it, and the server applies it. The chip
     says so rather than painting a mode that is not the one running. */
  it('shows a profile mode the picker never offers', () => {
    expect(profileChatMode('yolo')).toBe('yolo');
    expect(profileChatMode('swarm')).toBe('swarm');
  });

  it('a profile that names no mode decides nothing', () => {
    expect(profileChatMode('default')).toBeNull();
    expect(profileChatMode('')).toBeNull();
    expect(profileChatMode(null)).toBeNull();
    expect(profileChatMode(undefined)).toBeNull();
  });

  /* The listing carries the mode of every agent of the project; the chat's
     own agent is the one that speaks. */
  it('picks the mode of the chat\u2019s own agent', () => {
    const agents = [
      { slug: 'revisor', permissionMode: 'ask' },
      { slug: 'constructor', permissionMode: 'default' },
    ];
    expect(agentProfileChatMode(agents, 'revisor')).toBe('ask');
    expect(agentProfileChatMode(agents, 'constructor')).toBeNull();
    expect(agentProfileChatMode(agents, 'no-existe')).toBeNull();
    expect(agentProfileChatMode(undefined, 'revisor')).toBeNull();
  });
});
