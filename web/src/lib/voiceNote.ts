// Nota de voz del compositor web (lote 233): lo puro, sin navegador.
//
// El destino es un WAV mono de 16 kHz y 16 bits — el mismo que produce
// `audio_convert.rs` en el servidor (OUT_RATE) — porque es lo que todo modelo
// que admite audio lee y lo que la subida ya sabe clasificar. El componente
// (`ChatInput.svelte`) captura el micro con MediaRecorder, decodifica el
// resultado y llama aquí; el remuestreo, el recorte, el nivel y la
// codificación viven en este módulo para poder probarlos sin navegador.
//
// Por qué captura de muestras y no `OfflineAudioContext`: el remuestreo que
// hace falta es de un solo canal ya mezclado a mono, y el sinc ventana
// Blackman de abajo es el mismo algoritmo que usa el servidor
// (`audio_convert::resample`): lineal sin filtro metería ecos de agudos
// (aliasing) al bajar de 48 kHz, y este lo evita cortando al 95 % del Nyquist
// menor, nunca por encima de 7 kHz. `OfflineAudioContext` resamplea con más
// calidad, pero mezclaría canales y frecuencia dentro del navegador, sin
// dejar una función pura que probar en `bun test`.

/** La frecuencia de salida: la de `audio_convert::OUT_RATE` en el servidor. */
export const OUTPUT_RATE = 16_000;

/** El tope de la grabación: el mismo de `audio_convert::MAX_SECONDS` (10 min). */
export const MAX_VOICE_SECONDS = 600;

/** Por debajo de esto no hay una frase que enviar: ~0,3 s de pulso accidental. */
export const MIN_VOICE_SECONDS = 0.3;

/** Margen que el recorte deja a cada lado de la voz: 0,2 s. */
const TRIM_MARGIN_SECONDS = 0.2;

/** Ventana del recorte: la RMS se mide en trozos de 0,1 s. */
const TRIM_WINDOW_SECONDS = 0.1;

/** Hay voz donde la RMS de la ventana supera este tanto de la ventana más fuerte. */
const VOICE_WINDOW_FRACTION = 0.15;

/** Suelo de silencio: por debajo, el p99,9 original no guarda voz que valga. */
const SILENCE_P999_FLOOR = 0.002;

/** Ganancia máxima al subir el nivel: un micro flojísimo no se inventa. */
const MAX_GAIN = 40;

/** Por qué una nota no salió, para que el compositor lo diga en su idioma. */
export type VoiceNoteErrorKind = 'silence' | 'too-short';

export class VoiceNoteError extends Error {
  readonly kind: VoiceNoteErrorKind;
  constructor(kind: VoiceNoteErrorKind) {
    super(kind === 'silence' ? 'no voice was recorded' : 'the recording is too short');
    this.name = 'VoiceNoteError';
    this.kind = kind;
  }
}

/** El valor absoluto en el percentil 99,9 de las muestras (0 si no hay nada). */
export function percentile999(samples: Float32Array): number {
  if (samples.length === 0) return 0;
  const magnitudes = new Float32Array(samples.length);
  for (let i = 0; i < samples.length; i++) magnitudes[i] = Math.abs(samples[i]);
  magnitudes.sort();
  const index = Math.min(
    magnitudes.length - 1,
    Math.max(0, Math.floor(0.999 * magnitudes.length)),
  );
  return magnitudes[index];
}

/**
 * ¿Hay voz en estas muestras? Relativo, no un umbral fijo de pico: un micro
 * flojo tiene la voz entera por debajo de 0,01 y un clic la supera sin decir
 * nada. Hay voz si el p99,9 original pasa el suelo de silencio — lo pico que
 * quede por encima de 0,002 no es silencio digital ni un zumbido de fondo.
 */
export function hasVoice(samples: Float32Array): boolean {
  return percentile999(samples) >= SILENCE_P999_FLOOR;
}

/**
 * Recorta el silencio de delante y de detrás midiendo la energía RMS en
 * ventanas de 0,1 s: hay voz donde la RMS supera el 15 % de la ventana más
 * fuerte, y se dejan 0,2 s de margen a cada lado. Un clic en una ventana no
 * recorta nada por sí solo (su energía se diluye en los 0,1 s), y un fondo de
 * ruido constante queda por debajo del 15 % de la voz. Sin ventana de voz
 * devuelve vacío: `prepareVoiceNote` ya decidió si era silencio.
 */
export function trimSilence(samples: Float32Array, rate: number): Float32Array {
  if (samples.length === 0) return new Float32Array(0);
  const windowLength = Math.max(1, Math.round(TRIM_WINDOW_SECONDS * rate));
  const windows = Math.ceil(samples.length / windowLength);
  const energies = new Float32Array(windows);
  let strongest = 0;
  for (let w = 0; w < windows; w++) {
    const start = w * windowLength;
    const end = Math.min(samples.length, start + windowLength);
    let sum = 0;
    for (let i = start; i < end; i++) sum += samples[i] * samples[i];
    energies[w] = Math.sqrt(sum / Math.max(1, end - start));
    if (energies[w] > strongest) strongest = energies[w];
  }
  if (strongest <= 0) return new Float32Array(0);
  const threshold = strongest * VOICE_WINDOW_FRACTION;
  let firstWindow = -1;
  let lastWindow = -1;
  for (let w = 0; w < windows; w++) {
    if (energies[w] > threshold) {
      if (firstWindow < 0) firstWindow = w;
      lastWindow = w;
    }
  }
  if (firstWindow < 0) return new Float32Array(0);
  const margin = Math.round(TRIM_MARGIN_SECONDS * rate);
  const start = Math.max(0, firstWindow * windowLength - margin);
  const end = Math.min(samples.length, (lastWindow + 1) * windowLength + margin);
  return samples.slice(start, end);
}

/**
 * Sube el nivel cuando viene flojo: deja el percentil 99,9 del valor absoluto
 * en el 50 %, con un tope de ganancia de ×40 (un micro flojísimo no se
 * «inventa» subiendo sin límite). Nunca baja (un nivel ya alto queda como
 * está), nunca satura más allá del clamp a ±1 — un clic suelto recibe la
 * ganancia de la voz, no la suya: el p99,9 lo manda la voz, no una muestra —
 * y un silencio no se amplifica.
 */
export function normalizeLevel(samples: Float32Array): Float32Array {
  const level = percentile999(samples);
  if (level <= 0) return samples;
  const target = 0.5;
  if (level >= target) return samples;
  const gain = Math.min(target / level, MAX_GAIN, 1 / level);
  const out = new Float32Array(samples.length);
  for (let i = 0; i < samples.length; i++) {
    out[i] = Math.max(-1, Math.min(1, samples[i] * gain));
  }
  return out;
}

/**
 * Remuestreo mono por sinc ventana Blackman, el mismo algoritmo que
 * `audio_convert::resample` en el servidor: una tabla de `up` fases (una por
 * posición fraccionaria, del mcd de las dos frecuencias), cada una con
 * `2·half + 1` pesos. El corte va al 95 % del Nyquist menor, nunca por encima
 * de 7 kHz, con una transición de ~2 kHz. La tabla se construye una vez por
 * llamada: diez minutos de audio cuestan ~49 multiplicaciones por muestra de
 * salida, no un seno por tap, y la página no se cuelga. A la misma frecuencia
 * (o sin muestras) devuelve la entrada tal cual.
 */
export function resampleMono(
  samples: Float32Array,
  fromRate: number,
  toRate: number,
): Float32Array {
  if (fromRate === toRate || samples.length === 0) return samples;
  const divisor = gcd(fromRate, toRate);
  const up = Math.round(toRate / divisor);
  const down = Math.round(fromRate / divisor);

  const cutoffHz = Math.min((0.95 * Math.min(fromRate, toRate)) / 2, 7000);
  const cutoff = cutoffHz / fromRate;
  const half = Math.min(64, Math.max(8, Math.floor(fromRate / 2000)));
  const span = half + 1;
  const taps = 2 * half + 1;

  // Tabla de pesos por fase: `weights[phase * taps + tap]`.
  const weights = new Float32Array(up * taps);
  for (let phase = 0; phase < up; phase++) {
    const fraction = phase / up;
    for (let tap = 0; tap < taps; tap++) {
      const x = fraction + half - tap;
      const u = Math.PI * 2 * cutoff * x;
      const sinc = x === 0 ? 1 : Math.sin(u) / u;
      const a = (Math.PI * x) / span;
      const window = Math.abs(x) <= span ? 0.42 + 0.5 * Math.cos(a) + 0.08 * Math.cos(2 * a) : 0;
      weights[phase * taps + tap] = 2 * cutoff * sinc * window;
    }
  }

  const outLength = Math.round((samples.length * toRate) / fromRate);
  const out = new Float32Array(outLength);
  for (let index = 0; index < outLength; index++) {
    const position = index * down;
    const base = Math.floor(position / up);
    const phase = position % up;
    const kernelStart = phase * taps;
    let sum = 0;
    let weightSum = 0;
    for (let tap = 0; tap < taps; tap++) {
      const sampleIndex = base + tap - half;
      if (sampleIndex < 0 || sampleIndex >= samples.length) continue;
      const weight = weights[kernelStart + tap];
      sum += samples[sampleIndex] * weight;
      weightSum += weight;
    }
    // Normalizar por los pesos que sí cayeron mantiene los bordes y la ganancia
    // DC honestos sin un caso especial para ninguno de los dos.
    out[index] = Math.abs(weightSum) > 1e-9 ? sum / weightSum : 0;
  }
  return out;
}

function gcd(a: number, b: number): number {
  let x = Math.round(a);
  let y = Math.round(b);
  while (y !== 0) {
    const rest = x % y;
    x = y;
    y = rest;
  }
  return Math.max(1, x);
}

/** Codifica mono de 16 bits en un WAV (cabecera PCM estándar de 44 bytes). */
export function encodeWav(samples: Float32Array, rate: number = OUTPUT_RATE): Uint8Array {
  const bytesPerSample = 2;
  const blockAlign = bytesPerSample;
  const dataBytes = samples.length * bytesPerSample;
  const buffer = new ArrayBuffer(44 + dataBytes);
  const view = new DataView(buffer);
  const writeText = (offset: number, text: string) => {
    for (let i = 0; i < text.length; i++) view.setUint8(offset + i, text.charCodeAt(i));
  };
  writeText(0, 'RIFF');
  view.setUint32(4, 36 + dataBytes, true);
  writeText(8, 'WAVE');
  writeText(12, 'fmt ');
  view.setUint32(16, 16, true); // tamaño del subformato PCM
  view.setUint16(20, 1, true); // PCM
  view.setUint16(22, 1, true); // mono
  view.setUint32(24, rate, true);
  view.setUint32(28, rate * blockAlign, true); // byte rate
  view.setUint16(32, blockAlign, true);
  view.setUint16(34, 16, true); // bits por muestra
  writeText(36, 'data');
  view.setUint32(40, dataBytes, true);
  for (let i = 0; i < samples.length; i++) {
    const clamped = Math.max(-1, Math.min(1, samples[i]));
    view.setInt16(44 + i * bytesPerSample, Math.round(clamped * 32767), true);
  }
  return new Uint8Array(buffer);
}

/**
 * La nota entera, de las muestras crudas del micro al WAV que se sube:
 * remuestrea a 16 kHz, mide el nivel y lo sube (tope ×40), recorta el
 * silencio por energía relativa y codifica. El orden importa: primero el
 * nivel —con un micro flojo, el recorte relativo trabaja sobre una señal ya
 * audible— y después el recorte. Rechaza el silencio y lo demasiado corto
 * con `VoiceNoteError`, para que el compositor lo diga en vez de enviar un
 * archivo vacío. El tope de 10 minutos se aplica al remuestrear: lo que pasa
 * del tope no entra.
 */
export function prepareVoiceNote(samples: Float32Array, rate: number): Uint8Array {
  return encodeWav(prepareVoiceSamples(samples, rate));
}

/** Lo mismo sin codificar: las muestras a 16 kHz, que el dictado parte antes. */
export function prepareVoiceSamples(samples: Float32Array, rate: number): Float32Array {
  if (!hasVoice(samples)) throw new VoiceNoteError('silence');
  const resampled = resampleMono(samples, rate, OUTPUT_RATE);
  const capped = resampled.slice(0, MAX_VOICE_SECONDS * OUTPUT_RATE);
  const leveled = normalizeLevel(capped);
  const trimmed = trimSilence(leveled, OUTPUT_RATE);
  if (!hasVoice(trimmed)) throw new VoiceNoteError('silence');
  if (trimmed.length / OUTPUT_RATE < MIN_VOICE_SECONDS) {
    throw new VoiceNoteError('too-short');
  }
  return trimmed;
}

/** El reloj de la grabación: `m:ss`, con el tope en `10:00`. */
export function formatElapsed(seconds: number): string {
  const whole = Math.max(0, Math.floor(seconds));
  const minutes = Math.floor(whole / 60);
  const rest = whole % 60;
  return `${minutes}:${String(rest).padStart(2, '0')}`;
}

/** Por debajo de esto la onda no se estira: sería dibujar el ruido del micro. */
const METER_FLOOR_RMS = 0.005;

/** La altura de la onda mientras se graba, de 0 a 1.
 *
 *  Se mide contra lo más fuerte que se ha oído en esta toma, no contra el
 *  máximo del micro: con uno flojo (−50 dB) una escala fija dejaría la línea
 *  plana y parecería que no graba, cuando `normalizeLevel` sí lo va a rescatar. */
export class VoiceMeter {
  private loudest = METER_FLOOR_RMS;

  level(samples: Float32Array): number {
    if (samples.length === 0) return 0;
    let sum = 0;
    for (const sample of samples) sum += sample * sample;
    const rms = Math.sqrt(sum / samples.length);
    if (!Number.isFinite(rms)) return 0;
    this.loudest = Math.max(this.loudest, rms);
    return rms / this.loudest;
  }
}
