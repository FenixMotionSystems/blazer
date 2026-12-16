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
  VoiceMeter,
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
function tone(seconds: number, rate = 16000, amplitude = 0.4, hz = 220): Float32Array {
  const out = new Float32Array(Math.round(seconds * rate));
  for (let i = 0; i < out.length; i++) out[i] = Math.sin((2 * Math.PI * hz * i) / rate) * amplitude;
  return out;
}

/** RMS de una señal: el nivel que el oído (y el modelo) perciben. */
function rms(samples: Float32Array): number {
  let sum = 0;
  for (const s of samples) sum += s * s;
  return Math.sqrt(sum / Math.max(1, samples.length));
}

/** Energía en una banda: correlación con el tono a `hz` (Goertzel de juguete). */
function toneLevel(samples: Float32Array, rate: number, hz: number): number {
  let re = 0;
  let im = 0;
  for (let i = 0; i < samples.length; i++) {
    const phase = (2 * Math.PI * hz * i) / rate;
    re += samples[i] * Math.cos(phase);
    im -= samples[i] * Math.sin(phase);
  }
  // La amplitud de un seno de amplitud A da 2·|X|/N ≈ A.
  return (2 * Math.hypot(re, im)) / samples.length;
}

/** Ruido uniforme determinista en [−amp, amp]: fondo de micro, no un tono. */
function noise(seconds: number, rate = 16000, amp = 0.02): Float32Array {
  const out = new Float32Array(Math.round(seconds * rate));
  let seed = 123456789;
  for (let i = 0; i < out.length; i++) {
    seed = (seed * 1103515245 + 12345) & 0x7fffffff;
    out[i] = ((seed / 0x7fffffff) * 2 - 1) * amp;
  }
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
  test('recorta el silencio de delante y de detrás dejando 0,2 s a cada lado', () => {
    const core = tone(1);
    const input = withSilence(core, 0.5, 0.5);
    const trimmed = trimSilence(input, 16000);
    // 1 s de voz + 0,2 s de margen a cada lado (las ventanas son de 0,1 s y
    // este caso cae exacto en los bordes).
    expect(trimmed.length).toBe(core.length + Math.round(0.2 * 16000) * 2);
  });

  test('medio segundo de ruido de fondo al 2 % delante de una voz al 40 % se recorta', () => {
    const input = new Float32Array(32000);
    input.set(noise(0.5, 16000, 0.02), 0);
    input.set(tone(1, 16000, 0.4), 8000);
    input.set(noise(0.5, 16000, 0.02), 24000);
    const trimmed = trimSilence(input, 16000);
    // Solo queda la voz y sus márgenes: el ruido de los extremos no sobrevive
    // entero (si quedara dentro, serían los 2 s completos).
    expect(trimmed.length).toBeLessThan(24000);
    expect(trimmed.length).toBeGreaterThan(16000);
    // Y el principio recortado es ruido flojo, no la voz a pleno nivel.
    expect(rms(trimmed.slice(0, 1600))).toBeLessThan(rms(trimmed.slice(4800, 6400)));
  });

  test('con la voz pegada al borde no recorta nada de más', () => {
    const core = tone(0.5);
    const trimmed = trimSilence(core, 16000);
    expect(trimmed.length).toBe(core.length);
  });

  test('un silencio puro queda vacío (sin voz que recortar)', () => {
    const trimmed = trimSilence(new Float32Array(16000), 16000);
    expect(trimmed.length).toBe(0);
  });
});

describe('hasVoice y la duración mínima', () => {
  test('detecta voz por encima del umbral', () => {
    expect(hasVoice(tone(1))).toBe(true);
  });

  test('un silencio no es voz', () => {
    expect(hasVoice(new Float32Array(16000))).toBe(false);
  });

  test('una voz entera por debajo de 0,01 de pico SÍ es voz (el umbral fijo la perdía)', () => {
    expect(hasVoice(tone(1, 16000, 0.008))).toBe(true);
    expect(rms(tone(1, 16000, 0.008))).toBeLessThan(0.01);
  });

  test('ruido de 0,001 no es voz: el suelo de silencio manda', () => {
    expect(hasVoice(noise(1, 16000, 0.001))).toBe(false);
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

  test('silencio digital y ruido de 0,001 se rechazan como silencio', () => {
    for (const samples of [new Float32Array(16000), noise(1, 16000, 0.001)]) {
      try {
        prepareVoiceNote(samples, 16000);
        throw new Error('debió rechazar el silencio');
      } catch (e) {
        expect((e as VoiceNoteError).kind).toBe('silence');
      }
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

  test('tope de ×40: una voz a 0,008 sale a 0,32 o al tope, nunca por encima', () => {
    const input = tone(1, 16000, 0.008);
    const p999 = percentile999(input);
    const out = normalizeLevel(input);
    const outP999 = percentile999(out);
    // Sin el tope iría al 50 %, que pediría ×62,5: el tope lo deja en ×40.
    expect(outP999 / p999).toBeLessThanOrEqual(40.001);
    expect(outP999).toBeCloseTo(Math.min(0.5, p999 * 40), 1);
    for (const s of out) expect(Math.abs(s)).toBeLessThanOrEqual(0.33);
  });

  test('un clic suelto no impide subir el volumen de la voz', () => {
    // Voz floja (pico 0,05) y un único clic a 0,9 al principio: el p99,9 es de
    // la voz, no del clic, así que la ganancia es la de la voz.
    const input = tone(1, 16000, 0.05);
    input[100] = 0.9;
    const out = normalizeLevel(input);
    expect(percentile999(out)).toBeCloseTo(0.5, 1);
    // El clic queda recortado a ±1 por el clamp, sin saturar la voz entera.
    expect(Math.abs(out[100])).toBeLessThanOrEqual(1);
  });
});

describe('resampleMono', () => {
  test('un tono de 1 kHz a 48 kHz conserva tono y nivel al bajar a 16 kHz', () => {
    const input = tone(1, 48000, 0.4, 1000);
    const out = resampleMono(input, 48000, OUTPUT_RATE);
    expect(out.length).toBeCloseTo(16000, -2);
    expect(toneLevel(out, OUTPUT_RATE, 1000)).toBeGreaterThan(0.34);
    expect(rms(out)).toBeCloseTo(rms(input), 1);
  });

  test('un tono de 12 kHz casi desaparece (el lineal lo deja como alias a 4 kHz)', () => {
    const input = tone(1, 48000, 0.4, 12000);
    const out = resampleMono(input, 48000, OUTPUT_RATE);
    // Lo que queda del tono original a 12 kHz no puede medirse a 16 kHz: lo
    // que importa es que no aparece un alias audible a 4 kHz (12 kHz plegado).
    expect(toneLevel(out, OUTPUT_RATE, 4000)).toBeLessThan(0.04);
    expect(rms(out)).toBeLessThan(0.03);
  });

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

  test('10 minutos a 48 kHz se remuestrean sin cuelgue (tabla por fase)', () => {
    const input = tone(60, 48000, 0.4, 1000);
    const start = performance.now();
    const out = resampleMono(input, 48000, OUTPUT_RATE);
    const elapsed = performance.now() - start;
    expect(out.length).toBeCloseTo(60 * 16000, -3);
    // Un minuto no puede tardar segundos enteros en JS: la tabla de pesos por
    // fase deja el coste en ~49 MACs por muestra de salida, no en un seno por tap.
    expect(elapsed).toBeLessThan(3000);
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
  test('una voz con pico 0,008 se acepta y sale al nivel bueno (o al tope de ×40)', () => {
    const input = tone(1, 16000, 0.008);
    const bytes = prepareVoiceNote(input, 16000);
    const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    const samples = Math.round((bytes.length - 44) / 2);
    let peak = 0;
    for (let i = 0; i < samples; i++) peak = Math.max(peak, Math.abs(view.getInt16(44 + i * 2, true)));
    // ×40 sobre 0,008 ≈ 0,32: muy por encima del 0,008 de entrada (≈262).
    expect(peak).toBeGreaterThan(6000);
    expect(peak).toBeLessThan(12000);
  });

  test('recorta, nivela y codifica de una vez', () => {
    const input = withSilence(tone(1, 48000, 0.05), 0.3, 0.3, 48000);
    const bytes = prepareVoiceNote(input, 48000);
    const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    const samples = Math.round((bytes.length - 44) / 2);
    // 1 s de voz + 0,2 s de margen a cada lado, a 16 kHz (1,4 s en total).
    expect(samples).toBeGreaterThan(16000);
    expect(samples).toBeLessThan(23000);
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

describe('la onda mientras se graba (lote 234)', () => {
  const tone = (amplitude: number) =>
    Float32Array.from({ length: 1024 }, (_, i) => Math.sin(i / 4) * amplitude);

  test('el silencio no levanta la onda y la voz sí', () => {
    const meter = new VoiceMeter();
    expect(meter.level(new Float32Array(1024))).toBe(0);
    expect(meter.level(tone(0.0005))).toBeLessThan(0.15);
    expect(meter.level(tone(0.3))).toBeGreaterThan(0.9);
  });

  test('con un micro flojo la voz también se ve', () => {
    const meter = new VoiceMeter();
    expect(meter.level(tone(0.01))).toBeGreaterThan(0.6);
  });

  test('nunca se sale de 0 a 1, ni con muestras vacías', () => {
    const meter = new VoiceMeter();
    expect(meter.level(new Float32Array(0))).toBe(0);
    for (const amplitude of [2, 0.1, 5]) {
      const level = meter.level(tone(amplitude));
      expect(level).toBeGreaterThanOrEqual(0);
      expect(level).toBeLessThanOrEqual(1);
    }
  });
});
