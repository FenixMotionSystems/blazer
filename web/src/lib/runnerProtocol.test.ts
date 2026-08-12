import { describe, test, expect } from 'bun:test';
import { parseRunEvent, describeRejection, runMessages } from './runnerProtocol';

describe('parseRunEvent — what must never be mistaken for a run', () => {
  test('chat traffic on the same socket is not run output', () => {
    // These frames share the connection. Coercing one into stdout would print
    // arbitrary server text into the run panel.
    expect(parseRunEvent({ type: 'token', content: 'hola' })).toBeNull();
    expect(parseRunEvent({ type: 'run', id: 'x' })).toBeNull();
    expect(parseRunEvent('run.stdout')).toBeNull();
    expect(parseRunEvent(null)).toBeNull();
  });

  test('output with no run id is dropped, not guessed at', () => {
    // Runs overlap; unattributable output would land in the wrong transcript.
    expect(parseRunEvent({ type: 'run.stdout', data: 'hola' })).toBeNull();
    expect(parseRunEvent({ type: 'run.exit', code: 0 })).toBeNull();
  });

  test('stdout without a data field is dropped rather than printed as empty', () => {
    expect(parseRunEvent({ type: 'run.stdout', id: 'r1' })).toBeNull();
  });
});

describe('parseRunEvent — the happy shapes', () => {
  test('stdout and stderr keep their stream apart', () => {
    expect(parseRunEvent({ type: 'run.stdout', id: 'r1', data: '4\n' })).toEqual({
      type: 'stdout',
      id: 'r1',
      text: '4\n',
    });
    expect(parseRunEvent({ type: 'run.stderr', id: 'r1', data: 'boom' })).toEqual({
      type: 'stderr',
      id: 'r1',
      text: 'boom',
    });
  });

  test('exit carries everything the panel needs to stop waiting', () => {
    expect(
      parseRunEvent({
        type: 'run.exit',
        id: 'r1',
        code: 0,
        elapsed_ms: 89,
        truncated: false,
        stopped: false,
      }),
    ).toEqual({ type: 'exit', id: 'r1', code: 0, elapsedMs: 89, truncated: false, stopped: false });
  });

  test('a signal-killed run reports no code rather than a reassuring zero', () => {
    // The runner sends no code when the process died of a signal. Defaulting to
    // 0 would render as success.
    const event = parseRunEvent({ type: 'run.exit', id: 'r1', elapsed_ms: 12 });
    expect(event).toMatchObject({ type: 'exit', code: null });
  });

  test('langs describes the server, so it needs no run id', () => {
    expect(parseRunEvent({ type: 'run.langs', langs: ['python', 'bash', 'node'] })).toEqual({
      type: 'langs',
      langs: ['python', 'bash', 'node'],
    });
  });

  test('a language the client does not know is filtered out, not shown', () => {
    // Offering a button for something we cannot build a request for is worse
    // than not offering it.
    expect(parseRunEvent({ type: 'run.langs', langs: ['python', 'brainfuck'] })).toEqual({
      type: 'langs',
      langs: ['python'],
    });
  });
});

describe('parseRunEvent — refusals', () => {
  test('every known reason survives the trip', () => {
    for (const reason of ['auth', 'lang', 'rate', 'busy', 'unavailable']) {
      expect(parseRunEvent({ type: 'run.rejected', id: 'r1', reason })).toMatchObject({
        type: 'rejected',
        reason,
      });
    }
  });

  test('an unknown reason is still a refusal', () => {
    // Dropping it would leave the panel waiting for output that never comes.
    expect(parseRunEvent({ type: 'run.rejected', id: 'r1', reason: 'novel' })).toMatchObject({
      type: 'rejected',
      id: 'r1',
    });
  });
});

describe('describeRejection', () => {
  test('unavailable reads as a fallback, not as a failure', () => {
    // No snippet runner deployed is the normal state on a plain install, and
    // the browser engines still work. Alarming about it would be wrong.
    const text = describeRejection('unavailable');
    expect(text).toContain('navegador');
    expect(text.toLowerCase()).not.toContain('error');
  });

  test('every reason has a sentence — none falls through to undefined', () => {
    for (const reason of ['auth', 'lang', 'rate', 'busy', 'unavailable'] as const) {
      expect(describeRejection(reason).length).toBeGreaterThan(10);
    }
  });
});

describe('runMessages', () => {
  test('start matches the wire names the server deserialises', () => {
    // The server uses snake_case with serde renames; a camelCase field here
    // would be silently dropped and the run would fail for no visible reason.
    expect(runMessages.start('r1', 's1', 'python', 'print(1)', 30)).toEqual({
      type: 'run.start',
      id: 'r1',
      session_id: 's1',
      lang: 'python',
      code: 'print(1)',
      timeout_s: 30,
    });
  });

  test('an omitted timeout is absent rather than sent as undefined', () => {
    expect(runMessages.start('r1', null, 'bash', 'echo hi')).not.toHaveProperty('timeout_s');
  });

  test('stop and stdin carry the id they act on', () => {
    expect(runMessages.stop('r1')).toEqual({ type: 'run.stop', id: 'r1' });
    expect(runMessages.stdin('r1', '5\n')).toEqual({ type: 'run.stdin', id: 'r1', data: '5\n' });
  });
});
