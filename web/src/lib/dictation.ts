// Dictation in the web's composer (lote 240): the same take of a voice note,
// turned into words by the server (`POST /api/audio/transcribe`). Pure, so the
// component only records, asks and paints.

import { encodeWav, OUTPUT_RATE } from '$lib/voiceNote';

/** The longest piece sent in one request: the server gives a phrase a minute to
 *  be heard, and a long reading has to fit well inside. */
const PIECE_SECONDS = 30;
/** How far back from the limit a pause is looked for. */
const SEARCH_SECONDS = 12;
const WINDOW_SECONDS = 0.1;

/**
 * Cut a long take at its pauses. Each cut goes to the quietest tenth of a second
 * near the limit, so it falls between two words whenever there is a gap.
 */
export function splitForDictation(samples: Float32Array, rate: number = OUTPUT_RATE): Float32Array[] {
  const limit = PIECE_SECONDS * rate;
  const step = Math.max(1, Math.round(WINDOW_SECONDS * rate));
  const pieces: Float32Array[] = [];
  let start = 0;
  while (samples.length - start > limit) {
    let cut = start + limit;
    let quietest = Infinity;
    for (let at = start + limit - SEARCH_SECONDS * rate; at + step <= start + limit; at += step) {
      let energy = 0;
      for (let i = at; i < at + step; i++) energy += samples[i] * samples[i];
      if (energy < quietest) {
        quietest = energy;
        cut = at + Math.floor(step / 2);
      }
    }
    pieces.push(samples.slice(start, cut));
    start = cut;
  }
  pieces.push(samples.slice(start));
  return pieces;
}

/** The text of the box with the dictated words in it, and where the cursor ends. */
export function insertDictated(
  text: string,
  start: number,
  end: number,
  words: string,
): { text: string; cursor: number } {
  const before = text.slice(0, start);
  const after = text.slice(end);
  const closed = /^[.,;:!?]/.test(after);
  const said = closed ? words.trim().replace(/\.$/, '') : words.trim();
  if (!said) return { text, cursor: start };
  const left = before && !/\s$/.test(before) ? ' ' : '';
  const right = after && !/^[\s.,;:!?)\]]/.test(after) ? ' ' : '';
  return {
    text: before + left + said + right + after,
    cursor: before.length + left.length + said.length,
  };
}

/** A take being turned into words, piece by piece. It remembers the ones already
 *  heard, so a retry after a cut asks only for what is missing. */
export class DictationJob {
  private readonly heard: string[] = [];

  constructor(private readonly pieces: readonly Uint8Array[]) {}

  static from(samples: Float32Array): DictationJob {
    return new DictationJob(splitForDictation(samples).map((piece) => encodeWav(piece)));
  }

  async run(send: (wav: Uint8Array) => Promise<string>): Promise<string> {
    while (this.heard.length < this.pieces.length) {
      this.heard.push((await send(this.pieces[this.heard.length])).trim());
    }
    return this.heard.filter(Boolean).join(' ');
  }
}

/** Bytes to base64 without a string of millions of arguments. */
export function toBase64(bytes: Uint8Array): string {
  let binary = '';
  for (let i = 0; i < bytes.length; i += 0x8000) {
    binary += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
  }
  return btoa(binary);
}
