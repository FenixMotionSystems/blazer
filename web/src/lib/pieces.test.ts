import { describe, expect, test } from 'bun:test';
import {
  pieceBlocker,
  pieceForCapability,
  pieceHeading,
  pieceLabel,
  pieceRestartLine,
  pieceStateWord,
  piecesFromCapabilities,
  pieceTurnsOn,
  pieceWantsRestart,
  type ServerPiece,
} from './pieces';

const COPY: Record<string, string> = {
  piecesStateOn: 'encendido',
  piecesStateOff: 'apagado',
  piecesStateBroken: 'caído',
  piecesStateNoKey: 'sin clave',
  piecesTurnsOn: 'Enciende: { $what }',
  piecesCapability_coder: 'el coder',
  piecesRestartDone: 'se reinició y volvió',
  piecesRestartFailed: 'lo intentamos reiniciar y no volvió',
  piecesRestartUnavailable: 'no se puede reiniciar desde aquí: falta { $env }',
};

/** The runner, as the server publishes it in `/api/capabilities`. */
const RUNNER: ServerPiece = {
  id: 'runner',
  kind: 'service',
  name: { es: 'Ejecutor en jaula', en: 'Sandboxed runner' },
  capabilities: ['coder', 'exec'],
  urlEnv: 'BLAZER_RUNNER_URL',
  restartEnv: 'BLAZER_RUNNER_RESTART_URL',
  address: 'http://blazer-runner:5100',
  state: 'broken',
  reason: 'no answer within 2 s at /health',
  restart: 'unavailable',
  canRestart: false,
  version: null,
  api: null,
  checkedAt: '2026-12-07T10:00:00Z',
};

describe('the pieces of the catalog', () => {
  test('a piece is named in the language of the screen', () => {
    expect(pieceLabel(RUNNER, 'es')).toBe('Ejecutor en jaula');
    expect(pieceLabel(RUNNER, 'en')).toBe('Sandboxed runner');
    // A card that only carries one of the two still reads.
    expect(pieceLabel({ ...RUNNER, name: { es: '', en: 'Sandboxed runner' } }, 'es')).toBe(
      'Sandboxed runner',
    );
    expect(pieceHeading({ ...RUNNER, version: '0.4.0' }, 'en')).toBe('Sandboxed runner 0.4.0');
  });

  test('each of the four states has its own word', () => {
    for (const [state, word] of [
      ['on', 'encendido'],
      ['off', 'apagado'],
      ['broken', 'caído'],
      ['no_key', 'sin clave'],
    ] as const) {
      expect(pieceStateWord({ ...RUNNER, state }, COPY)).toBe(word);
    }
    // An older server, or a state this build does not know, says itself.
    expect(pieceStateWord({ ...RUNNER, state: 'starting' as never }, COPY)).toBe('starting');
  });

  test('the row says what the piece turns on, in words when it has them', () => {
    // `coder` has a word; `exec` does not in this copy, so it says itself
    // rather than disappearing.
    expect(pieceTurnsOn(RUNNER, COPY)).toBe('Enciende: el coder, exec');
  });

  test('only a piece that is down and can be restarted offers the button', () => {
    expect(pieceWantsRestart(RUNNER)).toBe(false);
    expect(pieceWantsRestart({ ...RUNNER, canRestart: true })).toBe(true);
    // On is nothing to restart, and off never even had an address.
    expect(pieceWantsRestart({ ...RUNNER, state: 'on', canRestart: true })).toBe(false);
    expect(pieceWantsRestart({ ...RUNNER, state: 'off', canRestart: true })).toBe(false);
    // A piece that wants a key is alive: a restart is not what it needs.
    expect(pieceWantsRestart({ ...RUNNER, state: 'no_key', canRestart: true })).toBe(false);
  });

  test('what was done about a fall is said in the person’s words', () => {
    expect(pieceRestartLine({ ...RUNNER, restart: 'not_needed' }, COPY)).toBe(null);
    expect(pieceRestartLine({ ...RUNNER, restart: 'restarted' }, COPY)).toContain('se reinició');
    expect(pieceRestartLine({ ...RUNNER, restart: 'failed' }, COPY)).toContain('no volvió');
    const unavailable = pieceRestartLine({ ...RUNNER, restart: 'unavailable' }, COPY);
    expect(unavailable).toContain('BLAZER_RUNNER_RESTART_URL');
  });

  test('the piece that turns a capability on is the one that blocks it', () => {
    expect(pieceForCapability([RUNNER], 'coder')?.id).toBe('runner');
    expect(pieceForCapability([RUNNER], 'nothing-at-all')).toBe(null);
    expect(pieceForCapability(undefined, 'coder')).toBe(null);
  });

  test('a screen whose piece is down is blocked with the reason', () => {
    const blocked = pieceBlocker([RUNNER], 'coder', COPY);
    expect(blocked?.piece.id).toBe('runner');
    expect(blocked?.state).toBe('caído');
    expect(blocked?.detail).toBe('no answer within 2 s at /health');

    // On is not blocked, and a server that publishes no pieces at all — one
    // older than this screen — is not blocked either: nothing to say is not
    // the same as "it is down".
    expect(pieceBlocker([{ ...RUNNER, state: 'on' }], 'coder', COPY)).toBe(null);
    expect(pieceBlocker(undefined, 'coder', COPY)).toBe(null);
    expect(pieceBlocker([], 'coder', COPY)).toBe(null);
    // Nor is a capability no catalog piece carries.
    expect(pieceBlocker([RUNNER], 'mail', COPY)).toBe(null);

    // A piece with no reason still blocks: the state word is the reason.
    const off = pieceBlocker([{ ...RUNNER, state: 'off', reason: null }], 'coder', COPY);
    expect(off?.detail).toBe('apagado');
  });

  test('an older server’s capabilities carry no pieces, and that is not a failure', () => {
    expect(piecesFromCapabilities({ chat: true, coder: true })).toEqual([]);
    expect(
      piecesFromCapabilities({ chat: true, coder: true, pieces: [RUNNER] }).map((p) => p.id),
    ).toEqual(['runner']);
    // Anything that is not an array of rows is ignored rather than thrown on.
    expect(piecesFromCapabilities({ pieces: 'nope' } as never)).toEqual([]);
  });
});
