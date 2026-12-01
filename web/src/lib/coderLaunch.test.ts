import { describe, expect, jest, test } from 'bun:test';
import {
  armCoderLaunchDeadline,
  coderLaunchErrorGoesToForm,
  CODER_LAUNCH_TIMEOUT_MS,
  type CoderLaunchWait,
} from './coderLaunch';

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
  // Long enough for a server that is thinking, short enough that the person is
  // still looking at the form when the button comes back.
  test('the deadline is seconds, not a blink and not a coffee', () => {
    expect(CODER_LAUNCH_TIMEOUT_MS).toBeGreaterThanOrEqual(5_000);
    expect(CODER_LAUNCH_TIMEOUT_MS).toBeLessThanOrEqual(30_000);
  });
});

// 2026-12-01, second pass: the deadline was compared with the system clock as
// well as timed. A clock that steps back (NTP, a laptop waking up, a VM) made
// the comparison false for ever, and nothing else ever tried: the button said
// "Lanzando…" with no way out. The timer is the only authority now.
describe('the launch deadline, as the button and the error see it', () => {
  const nobodyAnswered = () => 'Nadie contestó al lanzamiento.';

  function waiting(overrides: Partial<CoderLaunchWait> = {}): CoderLaunchWait {
    return { coderLaunching: true, coderLaunchError: null, pendingCoderForm: { prompt: 'x' }, ...overrides };
  }

  test('the button comes back and the reason is shown, with no answer', () => {
    jest.useFakeTimers();
    const wait = waiting();
    armCoderLaunchDeadline(wait, nobodyAnswered);
    // Still launching: the button is busy and no reason is painted.
    expect(wait.coderLaunching).toBe(true);
    expect(wait.coderLaunchError).toBeNull();

    jest.advanceTimersByTime(CODER_LAUNCH_TIMEOUT_MS);

    expect(wait.coderLaunching).toBe(false);
    expect(wait.coderLaunchError).toBe('Nadie contestó al lanzamiento.');
    expect(wait.pendingCoderForm).toBeNull();
    jest.useRealTimers();
  });

  test('a clock that steps back does not leave the form waiting for ever', () => {
    jest.useFakeTimers();
    const wait = waiting();
    // The machine's clock steps back an hour while the launch is in flight.
    // (Bun's fake timers do not move `Date.now`, so the clock is the spy.)
    let clock = 1_000_000;
    const spy = jest.spyOn(Date, 'now').mockImplementation(() => clock);
    armCoderLaunchDeadline(wait, nobodyAnswered);
    clock -= 60 * 60_000;

    jest.advanceTimersByTime(CODER_LAUNCH_TIMEOUT_MS);

    expect(wait.coderLaunching).toBe(false);
    expect(wait.coderLaunchError).toBe('Nadie contestó al lanzamiento.');
    spy.mockRestore();
    jest.useRealTimers();
  });

  test('an answer that arrived first is not overwritten by the deadline', () => {
    jest.useFakeTimers();
    const wait = waiting();
    armCoderLaunchDeadline(wait, nobodyAnswered);
    // `settleCoderLaunch` / `failCoderLaunch` already ended the wait.
    wait.coderLaunching = false;
    wait.coderLaunchError = null;

    jest.advanceTimersByTime(CODER_LAUNCH_TIMEOUT_MS);

    expect(wait.coderLaunchError).toBeNull();
    jest.useRealTimers();
  });
});
