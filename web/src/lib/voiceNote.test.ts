// voiceNote: la lógica pura de la nota de voz del compositor (lote 233).
//
// Recibir audio, recortar el silencio, subir el nivel si viene flojo y
// entregarlo como WAV mono de 16 kHz y 16 bits. Todo lo que no necesita un
// navegador vive aquí y se prueba sin navegador; el componente solo captura
// el micro y dibuja.

import { describe, expect, test } from 'bun:test';
import {
  MAX_VOICE_SECONDS,
  MIN_VOICE_SECONDS,
  OUTPUT_RATE,
  VoiceNoteError,
  encodeWav,
  formatElapsed,
  hasVoice,
  normalizeLevel,
  percentile999,
  prepareVoiceNote,
  resampleMono,
  trimSilence,
} from './voiceNote';

/** Un tono a `hz` durante `seconds`, con `leading`/`trailing` de silencio. */
function tone(seconds: number, rate = 16000, amplitude = 0.4): Float32Array {
  const out = new Float32Array(Math.round(seconds * rate));
  for (let i = 0; i < out.length; i++) out[i] = Math.sin((2 * Math.PI * 220 * i) / rate) * amplitude;
  return out;
}

function withSilence(core: Float32Array, leadSec: number, tailSec: number, rate = 16000): Float32Array {
  const lead = new Float32Array(Math.round(leadSec * rate));
  const tail = new Float32Array(Math.round(tailSec * rate));
  const joined = new Float32Array(lead.length + core.length + tail.length);
  joined.set(lead, 0);
  joined.set(core, lead.length);
  joined.set(tail, lead.length + core.length);
  return joined;
}

describe('trimSilence', () => {
  test('recorta el silencio de delante y de detrás dejando ~0,2 s', () => {
    const core = tone(1);
    const input = withSilence(core, 0.5, 0.5);
    const trimmed = trimSilence(input, 16000);
    // 1 s de voz + ~0,1 s a cada lado (la guarda se topa en el borde del array).
    expect(trimmed.length).toBeGreaterThan(core.length);
    expect(trimmed.length).toBeLessThanOrEqual(core.length + Math.round(0.1 * 16000) * 2);
    expect(trimmed.length).toBeGreaterThanOrEqual(core.length + Math.round(0.1 * 16000) * 2 - 2);
  });

  test('con la voz pegada al borde no recorta nada de más', () => {
    const core = tone(0.5);
    const trimmed = trimSilence(core, 16000);
    expect(trimmed.length).toBe(core.length);
  });

  test('un silencio puro queda casi vacío (sin voz que recortar)', () => {
    const trimmed = trimSilence(new Float32Array(16000), 16000);
    expect(trimmed.length).toBeLessThan(1600);
  });
});

describe('hasVoice y la duración mínima', () => {
  test('detecta voz por encima del umbral', () => {
    expect(hasVoice(tone(1))).toBe(true);
  });

  test('un silencio no es voz', () => {
    expect(hasVoice(new Float32Array(16000))).toBe(false);
  });

  test('una nota de menos de ~0,3 s se rechaza al prepararla', () => {
    expect(() => prepareVoiceNote(tone(0.1), 16000)).toThrow(VoiceNoteError);
    try {
      prepareVoiceNote(tone(0.1), 16000);
    } catch (e) {
      expect((e as VoiceNoteError).kind).toBe('too-short');
    }
  });

  test('sin voz se rechaza como silencio, no como nota corta', () => {
    try {
      prepareVoiceNote(new Float32Array(16000), 16000);
      throw new Error('debió rechazar el silencio');
    } catch (e) {
      expect((e as VoiceNoteError).kind).toBe('silence');
    }
  });
});

describe('percentile999 y normalizeLevel', () => {
  test('el percentil 99,9 del valor absoluto', () => {
    const samples = new Float32Array([0.1, -0.2, 0.3, -1, 0.5, 0.25]);
    // Con 6 muestras el 99,9 cae en el máximo tras ordenar.
    expect(percentile999(samples)).toBeCloseTo(1, 5);
    expect(percentile999(new Float32Array(10))).toBe(0);
  });

  test('un nivel flojo se sube hasta dejar el p99,9 al 50 %', () => {
    const quiet = tone(1, 16000, 0.05);
    const before = percentile999(quiet);
    const out = normalizeLevel(quiet);
    expect(percentile999(out)).toBeCloseTo(0.5, 1);
    expect(percentile999(out)).toBeGreaterThan(before);
    // Nunca satura: ningún valor pasa de 1 en magnitud (de hecho el pico queda ≤ ~0,5·pico/p999).
    for (const s of out) expect(Math.abs(s)).toBeLessThanOrEqual(1);
  });

  test('un nivel ya fuerte no se baja', () => {
    const loud = tone(1, 16000, 0.9);
    const out = normalizeLevel(loud);
    expect(percentile999(out)).toBeCloseTo(percentile999(loud), 3);
  });

  test('un silencio no se amplifica', () => {
    const out = normalizeLevel(new Float32Array(8000));
    expect([...out].every((s) => s === 0)).toBe(true);
  });
});

describe('resampleMono', () => {
  test('remuestrea 48 kHz → 16 kHz conservando la duración', () => {
    const input = tone(1, 48000);
    const out = resampleMono(input, 48000, OUTPUT_RATE);
    expect(out.length).toBeCloseTo(16000, -2);
    expect(hasVoice(out)).toBe(true);
  });

  test('a la misma frecuencia devuelve las mismas muestras', () => {
    const input = tone(0.5, 16000);
    const out = resampleMono(input, 16000, 16000);
    expect(out.length).toBe(input.length);
    expect(out[100]).toBeCloseTo(input[100], 5);
  });
});

describe('encodeWav', () => {
  test('cabecera WAV mono de 16 kHz y 16 bits', () => {
    const bytes = encodeWav(tone(0.5));
    const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    const text = (off: number, len: number) =>
      Array.from(bytes.slice(off, off + len)).map((b) => String.fromCharCode(b)).join('');
    expect(text(0, 4)).toBe('RIFF');
    expect(text(8, 4)).toBe('WAVE');
    expect(text(12, 4)).toBe('fmt ');
    expect(view.getUint16(20, true)).toBe(1); // PCM
    expect(view.getUint16(22, true)).toBe(1); // mono
    expect(view.getUint32(24, true)).toBe(16000); // 16 kHz
    expect(view.getUint16(34, true)).toBe(16); // 16 bits
    expect(text(36, 4)).toBe('data');
    // 44 de cabecera + 2 bytes por muestra.
    expect(bytes.length).toBe(44 + 8000 * 2);
  });
});

describe('prepareVoiceNote', () => {
  test('recorta, nivela y codifica de una vez', () => {
    const input = withSilence(tone(1, 48000, 0.05), 0.3, 0.3, 48000);
    const bytes = prepareVoiceNote(input, 48000);
    const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    const samples = Math.round((bytes.length - 44) / 2);
    // 1 s de voz + ~0,2 s de guarda, a 16 kHz.
    expect(samples).toBeGreaterThan(16000);
    expect(samples).toBeLessThan(21000);
    expect(view.getUint32(24, true)).toBe(OUTPUT_RATE);
    // El nivel quedó subido: hay muestras con magnitud alta.
    let peak = 0;
    for (let i = 0; i < samples; i++) peak = Math.max(peak, Math.abs(view.getInt16(44 + i * 2, true)));
    expect(peak).toBeGreaterThan(6000);
  });

  test('el tope de 10 minutos recorta antes de codificar (MAX_SECONDS del servidor)', () => {
    expect(MAX_VOICE_SECONDS).toBe(600);
    expect(MIN_VOICE_SECONDS).toBeCloseTo(0.3, 5);
    const long = tone(MAX_VOICE_SECONDS + 120, 16000);
    const bytes = prepareVoiceNote(long, 16000);
    const samples = Math.round((bytes.length - 44) / 2);
    expect(samples).toBeLessThanOrEqual(MAX_VOICE_SECONDS * OUTPUT_RATE);
  });
});

describe('formatElapsed', () => {
  test('m:ss con los topes en minutos', () => {
    expect(formatElapsed(0)).toBe('0:00');
    expect(formatElapsed(65)).toBe('1:05');
    expect(formatElapsed(600)).toBe('10:00');
  });
});
