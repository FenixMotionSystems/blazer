import { describe, test, expect } from 'bun:test';
import { coderMessagesToChat, coderIsCompacting } from './coderMessages';

// Design point E (2026-09-28, compaction redesign): the coder used to drop
// `Compacting`/`Compacted` events entirely (`_ => {}` in coder.rs), so a job
// that hit the compaction ladder went quiet with no line in the log. The
// server now forwards them as `[compacting]` and
// `[compacted:{rung}:{tokensBefore}:{tokensAfter}]` progress strings (same
// bracket-tag convention as `[tool:...]`/`[ask:...]`).
describe('coderIsCompacting', () => {
  test('false with no compaction events at all', () => {
    expect(coderIsCompacting(['[tool:bash] {}'])).toBe(false);
  });

  test('true right after a [compacting] with no matching finish yet', () => {
    expect(coderIsCompacting(['[tool:bash] {}', '[compacting]'])).toBe(true);
  });

  test('false again once the matching [compacted:...] lands', () => {
    expect(
      coderIsCompacting(['[compacting]', '[compacted:auto:182000:41000]']),
    ).toBe(false);
  });

  test('true again for a SECOND compaction later in the same job', () => {
    expect(
      coderIsCompacting([
        '[compacting]',
        '[compacted:auto:182000:41000]',
        '[tool:bash] {}',
        '[compacting]',
      ]),
    ).toBe(true);
  });
});

describe('coderMessagesToChat — compaction markers', () => {
  test('[compacting] renders no message — the spinner conveys it instead', () => {
    const messages = coderMessagesToChat(['[compacting]']);
    expect(messages).toHaveLength(0);
  });

  test('[compacted:auto:182000:41000] becomes a compaction marker naming the rung and tokens', () => {
    const messages = coderMessagesToChat(['[compacted:auto:182000:41000]']);
    const marker = messages.find((m) => m.id === 'coder-0');
    expect(marker?.kind).toBe('compaction');
    expect(marker?.content).toContain('182');
    expect(marker?.content).toContain('41');
  });

  test('[compacted:micro:...] and [compacted:emergency:...] are told apart in the content', () => {
    const micro = coderMessagesToChat(['[compacted:micro:90000:70000]'])[0];
    const emergency = coderMessagesToChat(['[compacted:emergency:200000:5000]'])[0];
    expect(micro.content).not.toEqual(emergency.content);
  });

  test('an unrelated tool marker is unaffected by the new patterns', () => {
    const messages = coderMessagesToChat(['[tool:bash] {"command":"ls"}']);
    expect(messages[0].kind).toBe('tool');
  });
});

// Live 2026-11-30: a job that failed said so only in the side panel, and only
// while it was open. The conversation is what the person reads, so the failure
// belongs in it, last, where the log stopped.
describe('coderMessagesToChat — the job error', () => {
  test('a failed job ends the conversation with its error', () => {
    const messages = coderMessagesToChat(
      ['[tool:bash] {"command":"ls"}', 'He encontrado el fallo.'],
      'Arregla la suma',
      { type: 'error', message: 'No GitHub account connected.' },
    );

    const last = messages.at(-1);
    expect(last?.kind).toBe('error');
    expect(last?.role).toBe('system');
    expect(last?.content).toBe('No GitHub account connected.');
  });

  test('a job that has not failed adds no error line', () => {
    const messages = coderMessagesToChat(['hola'], 'Arregla la suma', 'running');
    expect(messages.some((m) => m.kind === 'error')).toBe(false);
  });

  test('a done job adds no error line', () => {
    const messages = coderMessagesToChat(['hola'], 'Arregla la suma', { type: 'done' });
    expect(messages.some((m) => m.kind === 'error')).toBe(false);
  });
});
