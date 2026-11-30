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

  test('a refusal with no session goes to the form while a launch is in flight', () => {
    // The launch-failure arm used to send an empty session id; an older server
    // still does. Guessing "the chat" loses the message just the same.
    expect(
      coderLaunchErrorGoesToForm({
        launching: true,
        sessionId: 'draft-1',
        errorSessionId: '',
      })
    ).toBe(true);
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
