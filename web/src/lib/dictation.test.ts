import { describe, expect, test } from 'bun:test';
import { DictationJob, insertDictated, splitForDictation } from './dictation';

const RATE = 16_000;
/** `seconds` of a tone, with a silence where `quiet` says. */
function take(seconds: number, quiet: [number, number][] = []): Float32Array {
  const out = new Float32Array(Math.round(seconds * RATE));
  for (let i = 0; i < out.length; i++) {
    const at = i / RATE;
    const silent = quiet.some(([from, to]) => at >= from && at < to);
    out[i] = silent ? 0 : Math.sin(i / 5) * 0.4;
  }
  return out;
}

describe('a long take goes in pieces', () => {
  test('a short one is one piece', () => {
    expect(splitForDictation(take(12), RATE)).toHaveLength(1);
  });

  test('it is cut inside the pause, not in the middle of a word', () => {
    const pieces = splitForDictation(take(50, [[24, 24.6]]), RATE);
    expect(pieces).toHaveLength(2);
    const cut = pieces[0].length / RATE;
    expect(cut).toBeGreaterThan(24);
    expect(cut).toBeLessThan(24.6);
  });

  test('nothing is lost, and no piece is longer than the limit', () => {
    const whole = take(95);
    const pieces = splitForDictation(whole, RATE);
    expect(pieces.reduce((sum, piece) => sum + piece.length, 0)).toBe(whole.length);
    expect(Math.max(...pieces.map((piece) => piece.length / RATE))).toBeLessThanOrEqual(30);
  });
});

describe('the words land where the cursor was', () => {
  test('in an empty box', () => {
    expect(insertDictated('', 0, 0, ' hola ')).toEqual({ text: 'hola', cursor: 4 });
  });

  test('between words, with one space on each side', () => {
    expect(insertDictated('arregla de permisos', 7, 7, 'el test')).toEqual({
      text: 'arregla el test de permisos',
      cursor: 15,
    });
    expect(insertDictated('arregla ', 8, 8, 'el test')).toEqual({ text: 'arregla el test', cursor: 15 });
  });

  test('a comma after them stays stuck, and a selection is replaced', () => {
    expect(insertDictated('hola, adiós', 4, 4, 'a todos').text).toBe('hola a todos, adiós');
    expect(insertDictated('uno dos tres', 4, 7, 'cinco').text).toBe('uno cinco tres');
    // The ear closes every phrase with a full stop of its own.
    expect(insertDictated('Compra . Gracias', 7, 7, 'pan y leche.').text).toBe('Compra pan y leche. Gracias');
  });
});

describe('a piece that fails', () => {
  const pieces = [new Uint8Array([1]), new Uint8Array([2]), new Uint8Array([3])];

  test('is asked again alone: what was heard is kept', async () => {
    const asked: number[] = [];
    let broken = true;
    const send = async (wav: Uint8Array) => {
      asked.push(wav[0]);
      if (wav[0] === 2 && broken) throw new Error('sin red');
      return ['', 'uno', ' dos ', ''][wav[0]];
    };
    const job = new DictationJob(pieces);
    await expect(job.run(send)).rejects.toThrow('sin red');
    broken = false;
    expect(await job.run(send)).toBe('uno dos');
    expect(asked).toEqual([1, 2, 2, 3]);
  });
});
