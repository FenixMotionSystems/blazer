import { describe, expect, test } from 'bun:test';
import { coderLaunchErrorGoesToForm, CODER_LAUNCH_TIMEOUT_MS, launchIsStale } from './coderLaunch';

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

describe('a launch nobody answers does not keep the button busy', () => {
  // 2026-12-01: launching with the connection down left the button on
  // "Lanzando…" until the page was reloaded — the send is dropped by the
  // socket (`sendSocketMessage` does not queue a launch) and nothing gave up.
  test('the form gives up after the wait, not before', () => {
    expect(launchIsStale(1_000, 1_000 + CODER_LAUNCH_TIMEOUT_MS - 1)).toBe(false);
    expect(launchIsStale(1_000, 1_000 + CODER_LAUNCH_TIMEOUT_MS)).toBe(true);
    expect(launchIsStale(1_000, 1_000 + 10 * CODER_LAUNCH_TIMEOUT_MS)).toBe(true);
  });

  // Long enough for a server that is thinking, short enough that the person is
  // still looking at the form when the button comes back.
  test('the deadline is seconds, not a blink and not a coffee', () => {
    expect(CODER_LAUNCH_TIMEOUT_MS).toBeGreaterThanOrEqual(5_000);
    expect(CODER_LAUNCH_TIMEOUT_MS).toBeLessThanOrEqual(30_000);
  });
});
