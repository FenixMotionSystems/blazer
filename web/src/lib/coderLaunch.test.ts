import { describe, expect, test } from 'bun:test';
import { coderLaunchErrorGoesToForm } from './coderLaunch';

// A launch is asked for by the Coder form, not by the chat: the session is a
// draft id no conversation owns. The server tags its refusal with that session
// ("connect a GitHub account first", broken request), and the chat then has
// nothing to show and nothing to retry — the message belongs back in the form,
// next to the button that asked for it (live 2026-11-30: the error vanished).

describe('coderLaunchErrorGoesToForm', () => {
  test('a refusal tagged with the draft session goes to the form', () => {
    expect(
      coderLaunchErrorGoesToForm({
        launching: true,
        sessionId: 'draft-1',
        errorSessionId: 'draft-1',
      })
    ).toBe(true);
  });

  // 2026-12-01: while a launch was in flight, ANY error without a session was
  // painted in the form — a socket-level error, another feature's complaint —
  // and the launch's own reason was pushed out by whatever arrived. The form
  // claims only what carries its draft session, which the server always tags
  // (see `coder_launch_refusal`); a message with no owner belongs to nobody.
  test('an error with no session is not the form\'s while it launches', () => {
    expect(
      coderLaunchErrorGoesToForm({
        launching: true,
        sessionId: 'draft-1',
        errorSessionId: '',
      })
    ).toBe(false);
    expect(
      coderLaunchErrorGoesToForm({
        launching: true,
        sessionId: 'draft-1',
        errorSessionId: '   ',
      })
    ).toBe(false);
  });

  test('another conversation\'s error stays in the chat', () => {
    expect(
      coderLaunchErrorGoesToForm({
        launching: true,
        sessionId: 'draft-1',
        errorSessionId: 'chat-9',
      })
    ).toBe(false);
  });

  test('nothing in flight: the chat keeps its errors', () => {
    expect(
      coderLaunchErrorGoesToForm({
        launching: false,
        sessionId: null,
        errorSessionId: '',
      })
    ).toBe(false);
  });
});
