/**
 * La nebulosa de «generando imagen»: la trama de puntos que ocupa el sitio de
 * la imagen que va a llegar, con una onda de luz cruzándola en diagonal.
 *
 * Todo lo que decide cómo se ve y cuándo se para vive aquí, sin Svelte y sin
 * lienzo, para poder probarlo sin navegador: `Nebula.svelte` se limita a
 * pintar lo que estas funciones devuelven.
 *
 * Los colores salen del tema, nunca de aquí: en Fénix son su rojo y su azul, y
 * en los demás el acento elegido en Diseño y su propia variante.
 */

import { ACCENTS, type DesignPrefs } from './design';
import { parseCallArgs } from './generationCard';
import { FENIX_BLUE, FENIX_RED, type Theme } from './theme';

const TAU = Math.PI * 2;

/** Cuánto tarda la nebulosa en irse cuando la llamada acaba. */
export const NEBULA_FADE_MS = 400;

/** Cuánto respira el campo entero, y cuánto lo despeina el ruido. Las dos se
 *  usan en el radio y en sus límites, para que no puedan discrepar. */
const BREATH_AMPLITUDE = 0.09;
const GRAIN_AMPLITUDE = 0.14;
/** Píxeles (y milisegundos) de una celda del ruido suave. */
const NOISE_CELL_PX = 30;
const NOISE_CELL_MS = 6000;

const clamp01 = (value: number): number => (value < 0 ? 0 : value > 1 ? 1 : value);

/** Los dos extremos de la diagonal, en `#rrggbb`. */
export interface NebulaPalette {
  /** Esquina de arriba a la izquierda. */
  from: string;
  /** Esquina de abajo a la derecha. */
  to: string;
}

function channel(value: number): number {
  const rounded = Math.round(value);
  return rounded < 0 ? 0 : rounded > 255 ? 255 : rounded;
}

/** `#rrggbb` → sus tres canales. Lo que no sea un hex de seis dígitos es el
 *  negro del tema: un token roto no puede dejar la tarjeta en blanco. */
export function parseHex(hex: string): [number, number, number] {
  const match = /^#?([0-9a-f]{6})$/i.exec(String(hex ?? '').trim());
  if (!match) return [0, 0, 0];
  const value = parseInt(match[1], 16);
  return [(value >> 16) & 0xff, (value >> 8) & 0xff, value & 0xff];
}

export function toHex(rgb: readonly [number, number, number]): string {
  return `#${rgb.map((c) => channel(c).toString(16).padStart(2, '0')).join('')}`;
}

/** Un color mezclado con otro: `t` de 0 (todo `a`) a 1 (todo `b`). */
export function mixHex(a: string, b: string, t: number): string {
  const amount = clamp01(t);
  const from = parseHex(a);
  const to = parseHex(b);
  return toHex([
    from[0] + (to[0] - from[0]) * amount,
    from[1] + (to[1] - from[1]) * amount,
    from[2] + (to[2] - from[2]) * amount,
  ]);
}

/**
 * Los dos colores que le tocan a un tema.
 *
 * Fénix tiene los suyos y no se negocian: el rojo del tema arriba a la
 * izquierda y el azul abajo a la derecha, los dos tokens de `theme.ts`. En
 * oscuro y claro, el acento de la persona y su propia variante (aclarada sobre
 * fondo oscuro, oscurecida sobre fondo claro), que es la misma familia que el
 * resto de la interfaz y se lee sobre el fondo del tema.
 */
export function nebulaPalette(theme: Theme, prefs: DesignPrefs): NebulaPalette {
  if (theme === 'fenix') return { from: FENIX_RED, to: FENIX_BLUE };
  const accent = ACCENTS[prefs.accent]?.[theme === 'light' ? 'light' : 'dark'] ?? ACCENTS.purple.dark;
  return theme === 'light'
    ? { from: accent, to: mixHex(accent, '#000000', 0.45) }
    : { from: accent, to: mixHex(accent, '#ffffff', 0.55) };
}

/** Lo lejos que está un punto del principio de la diagonal: 0 arriba a la
 *  izquierda, 1 abajo a la derecha. Es lo que elige cuál de los dos colores
 *  lleva. */
export function diagonalProgress(x: number, y: number, width: number, height: number): number {
  const span = width + height;
  if (!(span > 0)) return 0;
  return clamp01((x + y) / span);
}

/** El color de un punto según lo que haya avanzado por la diagonal. */
export function dotColor(palette: NebulaPalette, progress: number): string {
  return mixHex(palette.from, palette.to, progress);
}

/** El seno con el que se mide la onda: su fase en un punto, en radianes. */
export interface NebulaWave {
  /** Píxeles entre los centros de dos puntos. */
  spacing: number;
  /** Radio de un punto al que la onda ya dejó atrás. */
  rest: number;
  /** Cuánto crece un punto en la cresta. */
  crest: number;
  /** Crestas por diagonal: así una caja pequeña y una grande se parecen. */
  crests: number;
  /** Radianes por segundo que viaja la onda. */
  speed: number;
  /** Radianes por segundo del «respiro» de todo el campo. */
  breath: number;
}

export const NEBULA_WAVE: NebulaWave = {
  spacing: 7,
  rest: 0.9,
  crest: 1.45,
  crests: 2,
  speed: 1.6,
  breath: 0.5,
};

/** La fase (radianes) de la onda en un punto y un instante. */
export function wavePhase(
  x: number,
  y: number,
  width: number,
  height: number,
  timeMs: number,
  wave: NebulaWave = NEBULA_WAVE,
): number {
  const along = diagonalProgress(x, y, width, height);
  return along * TAU * wave.crests - (timeMs / 1000) * wave.speed;
}

/** Ruido de valor, interpolado: devuelve de −1 a 1, siempre el mismo para el
 *  mismo punto y el mismo instante, y casi el mismo para el punto de al lado. */
export function smoothNoise(
  x: number,
  y: number,
  timeMs: number,
  cellPx = NOISE_CELL_PX,
  cellMs = NOISE_CELL_MS,
): number {
  const lattice = (ix: number, iy: number, it: number): number => {
    const n = Math.sin(ix * 127.1 + iy * 311.7 + it * 74.7) * 43758.5453;
    return n - Math.floor(n);
  };
  const fade = (t: number): number => t * t * (3 - 2 * t);
  const fx = x / cellPx;
  const fy = y / cellPx;
  const ft = timeMs / cellMs;
  const x0 = Math.floor(fx);
  const y0 = Math.floor(fy);
  const t0 = Math.floor(ft);
  const ux = fade(fx - x0);
  const uy = fade(fy - y0);
  const ut = fade(ft - t0);
  const lerp = (a: number, b: number, t: number): number => a + (b - a) * t;
  const plane = (dt: number): number =>
    lerp(
      lerp(lattice(x0, y0, t0 + dt), lattice(x0 + 1, y0, t0 + dt), ux),
      lerp(lattice(x0, y0 + 1, t0 + dt), lattice(x0 + 1, y0 + 1, t0 + dt), ux),
      uy,
    );
  return lerp(plane(0), plane(1), ut) * 2 - 1;
}

/** El radio de un punto: crece al pasar la cresta de la onda, respira con el
 *  campo entero y el ruido lento le quita la pinta de cuadrícula. */
export function dotRadius(
  x: number,
  y: number,
  width: number,
  height: number,
  timeMs: number,
  wave: NebulaWave = NEBULA_WAVE,
): number {
  // Cubo, no cuadrado: media onda iluminada se lee como una niebla; la banda
  // estrecha es la que se ve viajar.
  const crest = (0.5 + 0.5 * Math.sin(wavePhase(x, y, width, height, timeMs, wave))) ** 3;
  const breath = 1 + BREATH_AMPLITUDE * Math.sin((timeMs / 1000) * wave.breath);
  const grain = 1 + GRAIN_AMPLITUDE * smoothNoise(x, y, timeMs);
  return (wave.rest + wave.crest * crest) * breath * grain;
}

/** Los límites entre los que cae cualquier radio: lo que usa el lienzo para
 *  agrupar puntos del mismo tamaño y lo que comprueba la prueba. */
export function dotRadiusBounds(wave: NebulaWave = NEBULA_WAVE): { min: number; max: number } {
  return {
    min: wave.rest * (1 - BREATH_AMPLITUDE) * (1 - GRAIN_AMPLITUDE),
    max: (wave.rest + wave.crest) * (1 + BREATH_AMPLITUDE) * (1 + GRAIN_AMPLITUDE),
  };
}

/**
 * El radio con la onda apagada (`prefers-reduced-motion`): todos los puntos
 * iguales. La trama se queda, la luz no — y el grano tampoco, porque sin onda
 * un punto un poco más grande no se lee como movimiento sino como una mancha.
 */
export function stillRadius(wave: NebulaWave = NEBULA_WAVE): number {
  return wave.rest;
}

export interface NebulaDot {
  x: number;
  y: number;
}

/** Los centros de los puntos que cubren la caja, medio paso desde el borde. */
export function dotGrid(
  width: number,
  height: number,
  spacing: number = NEBULA_WAVE.spacing,
): NebulaDot[] {
  const dots: NebulaDot[] = [];
  if (!(spacing >= 1) || !(width > 0) || !(height > 0)) return dots;
  const columns = Math.floor(width / spacing);
  const rows = Math.floor(height / spacing);
  for (let i = 0; i < columns; i += 1) {
    for (let j = 0; j < rows; j += 1) {
      dots.push({ x: spacing * (i + 0.5), y: spacing * (j + 0.5) });
    }
  }
  return dots;
}

/** «16:9» → 1,77…; lo que no sea una proporción, `null`. */
export function parseAspect(value: unknown): number | null {
  if (typeof value !== 'string') return null;
  const match = /^\s*(\d+(?:\.\d+)?)\s*[:x/]\s*(\d+(?:\.\d+)?)\s*$/i.exec(value);
  if (!match) return null;
  const width = Number(match[1]);
  const height = Number(match[2]);
  if (!(width > 0) || !(height > 0)) return null;
  return width / height;
}

/**
 * La proporción que pide la llamada que está en marcha: su `aspect_ratio`, o
 * su `width` y `height`, y 1:1 cuando no dice ninguna de las dos cosas.
 *
 * Los argumentos llegan como el objeto que mandó el agente o como su JSON en
 * texto, según la superficie; las dos formas valen.
 */
export function requestedAspect(args: unknown, fallback = 1): number {
  const call = parseCallArgs(args);
  const ratio = parseAspect(call.aspect_ratio);
  if (ratio) return ratio;
  const width = Number(call.width);
  const height = Number(call.height);
  if (width > 0 && height > 0 && Number.isFinite(width) && Number.isFinite(height)) {
    return width / height;
  }
  return fallback;
}

/** La caja de la espera: el rectángulo del aspecto pedido, lo más grande que
 *  quepa en el hueco y nunca una estampa. */
export function boxFor(
  aspect: number,
  maxWidth: number,
  maxHeight: number,
  minWidth = 120,
): { width: number; height: number } {
  const ratio = Number.isFinite(aspect) && aspect > 0 ? aspect : 1;
  let width = Math.min(maxWidth, maxHeight * ratio);
  let height = width / ratio;
  if (height > maxHeight) {
    height = maxHeight;
    width = height * ratio;
  }
  if (width < minWidth) {
    width = Math.min(minWidth, maxWidth);
    height = width / ratio;
  }
  return { width: Math.round(width), height: Math.round(height) };
}

/** Qué hace el campo ahora mismo: correr, quedarse quieto o no gastar nada. */
export type NebulaMotion = 'running' | 'still' | 'idle';

export interface NebulaConditions {
  /** `prefers-reduced-motion: reduce`. */
  reducedMotion: boolean;
  /** La pestaña se ve (`document.hidden` en negativo). */
  visible: boolean;
  /** La caja está en pantalla (`IntersectionObserver`). */
  onScreen: boolean;
}

/**
 * Con la pestaña oculta o la caja fuera de la vista no se pinta ni un
 * fotograma; con `prefers-reduced-motion` queda la trama quieta, sin onda.
 */
export function nebulaMotion(conditions: NebulaConditions): NebulaMotion {
  if (!conditions.visible || !conditions.onScreen) return 'idle';
  return conditions.reducedMotion ? 'still' : 'running';
}

/** ¿Toca pintar este fotograma? `requestAnimationFrame` corre a la tasa de la
 *  pantalla y esto no necesita 60: unos 30 le sobran. */
export function wantsFrame(lastFrameMs: number, nowMs: number, fps = 30): boolean {
  if (!Number.isFinite(lastFrameMs) || lastFrameMs <= 0) return true;
  return nowMs - lastFrameMs >= 1000 / fps - 1;
}
