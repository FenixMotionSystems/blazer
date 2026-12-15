// Nota de voz del compositor web (lote 233): lo puro, sin navegador.
//
// El destino es un WAV mono de 16 kHz y 16 bits — el mismo que produce
// `audio_convert.rs` en el servidor (OUT_RATE) — porque es lo que todo modelo
// que admite audio lee y lo que la subida ya sabe clasificar. El componente
// (`ChatInput.svelte`) captura el micro con MediaRecorder, decodifica el
// resultado y llama aquí; el recorte, el nivel y la codificación viven en este
// módulo para poder probarlos sin navegador.
//
// Por qué una captura de muestras y no `OfflineAudioContext`: el remuestreo
// que hace falta es de un solo canal ya mezclado a mono, y un lineal con
// interpolación basta para voz a 16 kHz (es lo mismo que hace el servidor al
// convertir una adjunta). `OfflineAudioContext` resamplea con más calidad,
// pero mezclaría canales y frecuencia dentro del navegador, sin dejar una
// función pura que probar en `bun test`.

/** La frecuencia de salida: la de `audio_convert::OUT_RATE` en el servidor. */
export const OUTPUT_RATE = 16_000;

/** El tope de la grabación: el mismo de `audio_convert::MAX_SECONDS` (10 min). */
export const MAX_VOICE_SECONDS = 600;

/** Por debajo de esto no hay una frase que enviar: ~0,3 s de pulso accidental. */
export const MIN_VOICE_SECONDS = 0.3;

/** Guarda que el recorte deja a cada lado de la voz: ~0,1 s (0,2 s en total). */
const GUARD_SECONDS = 0.1;

/** Umbral de «hay voz»: el pico absoluto que separa el silencio del habla. */
const VOICE_PEAK_THRESHOLD = 0.01;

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

/** ¿Hay voz en estas muestras? Un pico por encima del umbral basta. */
export function hasVoice(samples: Float32Array): boolean {
  for (const sample of samples) {
    if (Math.abs(sample) > VOICE_PEAK_THRESHOLD) return true;
  }
  return false;
}

/**
 * Recorta el silencio de delante y de detrás, dejando ~0,1 s de guarda a cada
 * lado de la primera y de la última muestra que supera el umbral de voz. Sin
 * voz devuelve casi nada: no hay dónde recortar y `prepareVoiceNote` lo dirá.
 */
export function trimSilence(samples: Float32Array, rate: number): Float32Array {
  let first = -1;
  let last = -1;
  for (let i = 0; i < samples.length; i++) {
    if (Math.abs(samples[i]) > VOICE_PEAK_THRESHOLD) {
      if (first < 0) first = i;
      last = i;
    }
  }
  if (first < 0) return new Float32Array(0);
  const guard = Math.round(GUARD_SECONDS * rate);
  const start = Math.max(0, first - guard);
  const end = Math.min(samples.length, last + 1 + guard);
  return samples.slice(start, end);
}

/**
 * Sube el nivel cuando viene flojo: deja el percentil 99,9 del valor absoluto
 * en el 50 %. Nunca baja (un nivel ya alto queda como está), nunca satura
 * (guardar el pico bajo 1 es consecuencia de llevar el p99,9 al 50 %, pero el
 * factor se topa igualmente) y un silencio no se amplifica.
 */
export function normalizeLevel(samples: Float32Array): Float32Array {
  const level = percentile999(samples);
  if (level <= 0) return samples;
  const target = 0.5;
  if (level >= target) return samples;
  const gain = Math.min(target / level, 1 / level);
  const out = new Float32Array(samples.length);
  for (let i = 0; i < samples.length; i++) {
    out[i] = Math.max(-1, Math.min(1, samples[i] * gain));
  }
  return out;
}

/** Remuestreo lineal de un canal ya mono. A la misma frecuencia, identidad. */
export function resampleMono(
  samples: Float32Array,
  fromRate: number,
  toRate: number,
): Float32Array {
  if (fromRate === toRate || samples.length === 0) return samples;
  const ratio = fromRate / toRate;
  const length = Math.max(1, Math.floor(samples.length / ratio));
  const out = new Float32Array(length);
  for (let i = 0; i < length; i++) {
    const position = i * ratio;
    const base = Math.floor(position);
    const next = Math.min(base + 1, samples.length - 1);
    const fraction = position - base;
    out[i] = samples[base] * (1 - fraction) + samples[next] * fraction;
  }
  return out;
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
 * remuestrea a 16 kHz, recorta el silencio, nivela y codifica. Rechaza el
 * silencio y lo demasiado corto con `VoiceNoteError`, para que el compositor
 * lo diga en vez de enviar un archivo vacío. El tope de 10 minutos se aplica
 * antes de mirar el nivel: lo que pasa del tope no entra.
 */
export function prepareVoiceNote(samples: Float32Array, rate: number): Uint8Array {
  if (!hasVoice(samples)) throw new VoiceNoteError('silence');
  const resampled = resampleMono(samples, rate, OUTPUT_RATE);
  const capped = resampled.slice(0, MAX_VOICE_SECONDS * OUTPUT_RATE);
  const trimmed = trimSilence(capped, OUTPUT_RATE);
  if (!hasVoice(trimmed)) throw new VoiceNoteError('silence');
  if (trimmed.length / OUTPUT_RATE < MIN_VOICE_SECONDS) {
    throw new VoiceNoteError('too-short');
  }
  return encodeWav(normalizeLevel(trimmed));
}

/** El reloj de la grabación: `m:ss`, con el tope en `10:00`. */
export function formatElapsed(seconds: number): string {
  const whole = Math.max(0, Math.floor(seconds));
  const minutes = Math.floor(whole / 60);
  const rest = whole % 60;
  return `${minutes}:${String(rest).padStart(2, '0')}`;
}
