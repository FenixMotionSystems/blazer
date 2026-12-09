/**
 * La nebulosa de «generando imagen» (lotes 158 y 165): la nube de partículas
 * que ocupa el sitio de la imagen que va a llegar.
 *
 * La primera versión era una rejilla de puntos con una onda cruzándola. Se
 * leía como una trama, no como algo formándose. Esta es lo contrario, y a
 * propósito: partículas de tamaño, color y sitio irregulares, que se
 * arremolinan con un ruido que evoluciona, en zonas que se condensan y se
 * disuelven, con brillos que aparecen y se apagan. Cuando llega la imagen, la
 * nube se condensa en ella (`NEBULA_CONDENSE_MS`).
 *
 * Nada de esto acumula estado: el sitio de cada partícula en un instante sale
 * de su ancla y del tiempo, así que se puede probar sin navegador y el
 * fotograma 1000 no depende de los 999 anteriores. `Nebula.svelte` se limita a
 * pintar lo que estas funciones devuelven.
 *
 * Los colores salen del tema, nunca de aquí: en Fénix son su rojo y su azul,
 * mezclados los dos por toda la nube (lo que se mueve es la mezcla, no una
 * frontera entre dos mitades), y en los demás el acento elegido en Diseño y su
 * propia variante.
 */

import { ACCENTS, type DesignPrefs } from './design';
import { parseCallArgs } from './generationCard';
import { FENIX_BLUE, FENIX_RED, type Theme } from './theme';

const TAU = Math.PI * 2;

/** Cuánto tarda la nube en condensarse en la imagen que llega. */
export const NEBULA_CONDENSE_MS = 720;

/** Píxeles de caja por partícula: una caja grande no lleva más densidad, lleva
 *  las mismas partículas más separadas. */
const PX_PER_PARTICLE = 115;
const MIN_PARTICLES = 140;
const MAX_PARTICLES = 1100;

/** Radianes del giro lento de la nube entera, y cada cuánto da la vuelta. */
const SWIRL_RADIANS = 0.1;
const SWIRL_PERIOD_MS = 15000;

/** Escala del ruido: cada cuántos píxeles cambia de valor, y cada cuánto
 *  tiempo. Un campo que cambia despacio se lee como algo que fluye. */
const FLOW_CELL_PX = 120;
const FLOW_CELL_MS = 5200;
/** Zonas que se condensan y se disuelven: más grandes y más lentas. */
const CLOUD_CELL_PX = 92;
const CLOUD_CELL_MS = 5600;
/** El parpadeo de un brillo: rápido y pequeño. */
const SPARK_CELL_PX = 70;
const SPARK_CELL_MS = 900;
/** Lo que tarda un color de la nube en mudar al otro. */
const TINT_CELL_PX = 130;
const TINT_CELL_MS = 11000;
/** Cuánto cambia el color con la posición y el tiempo: con esto, un rojo y un
 *  azul vecinos se mezclan en vez de repartirse el cuadro. */
const TINT_DRIFT = 0.5;

const clamp01 = (value: number): number => (value < 0 ? 0 : value > 1 ? 1 : value);

/** Los dos extremos de la mezcla, en `#rrggbb`. */
export interface NebulaPalette {
  /** El primer color del tema. */
  from: string;
  /** El segundo. */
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
 * Los dos colores de la nube en un tema.
 *
 * Fénix tiene los suyos y no se negocian: su rojo y su azul, los dos tokens de
 * `theme.ts`. En oscuro y claro, el acento de la persona y su propia variante
 * (aclarada sobre fondo oscuro, oscurecida sobre fondo claro), que es la misma
 * familia que el resto de la interfaz y se lee sobre el fondo del tema.
 */
export function nebulaPalette(theme: Theme, prefs: DesignPrefs): NebulaPalette {
  if (theme === 'fenix') return { from: FENIX_RED, to: FENIX_BLUE };
  const accent = ACCENTS[prefs.accent]?.[theme === 'light' ? 'light' : 'dark'] ?? ACCENTS.purple.dark;
  return theme === 'light'
    ? { from: accent, to: mixHex(accent, '#000000', 0.45) }
    : { from: accent, to: mixHex(accent, '#ffffff', 0.55) };
}

/** El color de una partícula según lo que se haya metido en la mezcla: 0 el
 *  primero del tema, 1 el segundo, y todo lo de en medio existe. */
export function dotColor(palette: NebulaPalette, tint: number): string {
  return mixHex(palette.from, palette.to, tint);
}

/**
 * Lleva una mezcla hacia uno de los dos colores.
 *
 * A mitad de camino, el rojo y el azul de Fénix dan gris, y una nube gris no
 * es su nube: con esto los grumos son rojos o azules, y el gris queda sólo en
 * el borde donde se tocan.
 */
export function polarizeTint(tint: number): number {
  return clamp01(0.5 + (clamp01(tint) - 0.5) * 1.7);
}

// ── Ruido ───────────────────────────────────────────────────────────────────

/** Ruido de valor entero: el mismo número para las mismas coordenadas, en
 *  cualquier máquina, y sin `Math.sin` (que es lo que hace caro el ruido de
 *  toda la vida y lo que lo hace distinto de una GPU a otra). */
function hash3(ix: number, iy: number, it: number): number {
  let h = Math.imul(ix | 0, 374761393) ^ Math.imul(iy | 0, 668265263) ^ Math.imul(it | 0, 1274126177);
  h = Math.imul(h ^ (h >>> 13), 1274126177);
  h ^= h >>> 16;
  return (h >>> 0) / 4294967295;
}

const fade = (t: number): number => t * t * (3 - 2 * t);
const lerp = (a: number, b: number, t: number): number => a + (b - a) * t;

/**
 * Ruido de valor tridimensional, interpolado: de −1 a 1, el mismo para el
 * mismo punto y el mismo instante, y casi el mismo para el punto de al lado.
 * Es el potencial del que sale el remolino.
 */
export function smoothNoise(x: number, y: number, t: number): number {
  const x0 = Math.floor(x);
  const y0 = Math.floor(y);
  const t0 = Math.floor(t);
  const ux = fade(x - x0);
  const uy = fade(y - y0);
  const ut = fade(t - t0);
  const plane = (dt: number): number =>
    lerp(
      lerp(hash3(x0, y0, t0 + dt), hash3(x0 + 1, y0, t0 + dt), ux),
      lerp(hash3(x0, y0 + 1, t0 + dt), hash3(x0 + 1, y0 + 1, t0 + dt), ux),
      uy,
    );
  return lerp(plane(0), plane(1), ut) * 2 - 1;
}

/**
 * El remolino en un punto: el rotacional del potencial, en píxeles de
 * desplazamiento. Un campo de velocidades así no converge ni diverge — no hay
 * nada que absorba las partículas —, y justo por eso la nube se arremolina en
 * vez de caer hacia un punto.
 */
export function nebulaCurl(x: number, y: number, timeMs: number): [number, number] {
  const nx = x / FLOW_CELL_PX;
  const ny = y / FLOW_CELL_PX;
  const nt = timeMs / FLOW_CELL_MS;
  const eps = 0.6;
  const dy = (smoothNoise(nx, ny + eps, nt) - smoothNoise(nx, ny - eps, nt)) / (2 * eps);
  const dx = (smoothNoise(nx + eps, ny, nt) - smoothNoise(nx - eps, ny, nt)) / (2 * eps);
  return [dy, -dx];
}

// ── El campo de partículas ──────────────────────────────────────────────────

/**
 * Una partícula: dónde vive cuando no sopla nada, cuánto la mueve el viento y
 * de qué color es. Nada de esto cambia con el tiempo; lo que cambia lo calcula
 * `particleAt`.
 */
export interface NebulaParticle {
  /** Su sitio de reposo, en píxeles de la caja. */
  x: number;
  y: number;
  /** Radio de reposo, en píxeles: las hay diminutas y las hay gordas. */
  size: number;
  /** Su sitio en la mezcla de los dos colores, 0 a 1. */
  tint: number;
  /** Desfase propio: dos vecinas no respiran a la vez. */
  phase: number;
  /** Cuántos píxeles la aparta el remolino. */
  drift: number;
  /** Radianes por milisegundo de su parpadeo. */
  twinkle: number;
}

/** El generador de siempre: pequeña, determinista y con semilla. */
function mulberry32(seed: number): () => number {
  let a = seed >>> 0;
  return () => {
    a = (a + 0x6d2b79f5) >>> 0;
    let t = a;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

export interface NebulaFieldOptions {
  /** Semilla: la misma caja y la misma semilla dan la misma nube. */
  seed?: number;
  /** Partículas por cada 100 000 píxeles cuadrados. */
  density?: number;
}

/**
 * Las partículas de una caja.
 *
 * Los anclajes salen de una rejilla con dos pasos de desorden: cada partícula
 * se aparta dentro de su celda y además el campo entero se deforma con ruido,
 * que es lo que convierte una retícula con ruido encima en una nube con
 * grumos y claros. Los tamaños siguen una cola larga (muchas pequeñas, unas
 * pocas grandes) y el color de cada una es suyo.
 */
export function nebulaField(
  width: number,
  height: number,
  options: NebulaFieldOptions = {},
): NebulaParticle[] {
  const particles: NebulaParticle[] = [];
  if (!(width > 0) || !(height > 0)) return particles;
  const { seed = 1, density = 1 } = options;
  const rnd = mulberry32(seed);
  const count = Math.round(
    Math.min(
      MAX_PARTICLES,
      Math.max(
        MIN_PARTICLES,
        ((width * height) / PX_PER_PARTICLE) * (density > 0 ? density : 1),
      ),
    ),
  );
  const columns = Math.max(1, Math.round(Math.sqrt((count * width) / height)));
  const rows = Math.max(1, Math.ceil(count / columns));
  const cellWidth = width / columns;
  const cellHeight = height / rows;
  const cell = Math.min(cellWidth, cellHeight);
  // Lo que el ruido puede mover un anclaje: casi una celda, para que dos
  // partículas puedan acercarse sin que la nube se deshaga en una línea.
  const warp = cell * 0.55;

  for (let i = 0; i < columns; i += 1) {
    for (let j = 0; j < rows; j += 1) {
      if (particles.length >= count) break;
      const jitterX = (rnd() - 0.5) * cellWidth * 0.95;
      const jitterY = (rnd() - 0.5) * cellHeight * 0.95;
      const homeX = (i + 0.5) * cellWidth + jitterX;
      const homeY = (j + 0.5) * cellHeight + jitterY;
      // El campo se deforma con dos ruidos de frecuencia distinta y sin
      // tiempo: el dibujo de la nube es suyo, no del reloj.
      const warpX = smoothNoise(homeX / (width * 0.5), homeY / (height * 0.5), 3.1) * warp;
      const warpY = smoothNoise(homeX / (width * 0.5) + 7.7, homeY / (height * 0.5) + 1.3, 8.6) * warp;
      const x = Math.min(width - 1, Math.max(1, homeX + warpX));
      const y = Math.min(height - 1, Math.max(1, homeY + warpY));
      // Cola larga: casi todas son granos, y de vez en cuando sale una que se
      // ve desde lejos. Un tamaño único se lee como una trama; todas grandes,
      // como pompas de jabón.
      const big = rnd();
      const size = (0.3 + 1.5 * big * big) * Math.max(0.55, Math.min(1.45, cell * 0.15));
      particles.push({
        x,
        y,
        size,
        // Sin sesgo hacia un lado: el color de cada partícula es suyo, y su
        // vecina tiene otro.
        tint: rnd(),
        phase: rnd() * TAU,
        drift: cell * (0.55 + 0.9 * rnd()),
        twinkle: (0.5 + 1.6 * rnd()) / 1000,
      });
    }
  }
  return particles;
}

/** Lo que hay que pintar de una partícula en un instante. */
export interface NebulaDotState {
  x: number;
  y: number;
  radius: number;
  /** 0 a 1, ya con la condensación aplicada. */
  alpha: number;
  /** Su sitio en la mezcla de colores, 0 a 1. */
  tint: number;
}

/**
 * Cuánto está condensada la nube: 0 entera, 1 convertida en la imagen.
 * La curva arranca despacio y termina despacio — la nube se posa, no choca.
 */
export function condenseAmount(reveal: number): number {
  const t = clamp01(reveal);
  return t * t * (3 - 2 * t);
}

/** La presencia de una zona: 0 disuelta, 1 condensada. Lo que hace que haya
 *  huecos con nada y grumos con todo, en vez de una nube uniforme. */
export function presenceAt(x: number, y: number, timeMs: number): number {
  const raw = smoothNoise(x / CLOUD_CELL_PX, y / CLOUD_CELL_PX, timeMs / CLOUD_CELL_MS);
  // smoothstep: el centro de la zona está lleno, el borde se apaga del todo.
  return clamp01((raw + 0.2) / 0.9);
}

/**
 * El estado de una partícula en un instante, con la condensación ya aplicada.
 *
 * `reveal` va de 0 (nube entera) a 1 (convertida en la imagen): las partículas
 * se van al centro, encogen y se apagan. El componente lo mueve con el reloj
 * durante `NEBULA_CONDENSE_MS`.
 */
export function particleAt(
  particle: NebulaParticle,
  width: number,
  height: number,
  timeMs: number,
  reveal = 0,
): NebulaDotState {
  const [curlX, curlY] = nebulaCurl(particle.x, particle.y, timeMs);
  let x = particle.x + curlX * particle.drift;
  let y = particle.y + curlY * particle.drift;

  // Un giro lento de toda la nube alrededor de su centro. Sin él cada punto
  // vibra en su sitio y no hay nada que se lea como algo que fluye.
  const angle =
    SWIRL_RADIANS * Math.sin((timeMs / SWIRL_PERIOD_MS) * TAU + particle.phase * 0.15);
  const cos = Math.cos(angle);
  const sin = Math.sin(angle);
  const midX = width / 2;
  const midY = height / 2;
  const offX = x - midX;
  const offY = y - midY;
  x = midX + offX * cos - offY * sin;
  y = midY + offX * sin + offY * cos;

  // La mezcla de colores viaja por la nube: rojos y azules que se cruzan, no
  // dos mitades.
  const tintDrift =
    smoothNoise(x / TINT_CELL_PX, y / TINT_CELL_PX, timeMs / TINT_CELL_MS) * TINT_DRIFT;
  const tint = polarizeTint(clamp01(particle.tint + tintDrift));

  const presence = presenceAt(x, y, timeMs);
  // Un brillo que aparece y se apaga: el parpadeo mueve el radio y la
  // transparencia a la vez, que es lo que lo hace parecer luz.
  const spark = 0.5 + 0.5 * smoothNoise(x / SPARK_CELL_PX, y / SPARK_CELL_PX, timeMs / SPARK_CELL_MS + particle.phase);
  const life = 0.25 + 0.75 * spark;

  const k = condenseAmount(reveal);
  const pull = 0.92 * k;
  x += (midX - x) * pull;
  y += (midY - y) * pull;

  return {
    x,
    y,
    radius: particle.size * (0.5 + 0.8 * presence) * (0.75 + 0.45 * life) * (1 - k),
    alpha: presence * life * (1 - k),
    tint,
  };
}

/**
 * La nube con el movimiento apagado (`prefers-reduced-motion`): las mismas
 * partículas, en su sitio de reposo, todas igual de encendidas. La forma
 * irregular se queda; lo que no hay es viento.
 */
export function stillDot(particle: NebulaParticle): NebulaDotState {
  return {
    x: particle.x,
    y: particle.y,
    radius: particle.size,
    alpha: 0.62,
    tint: particle.tint,
  };
}

// ── La niebla ───────────────────────────────────────────────────────────────

/** Cuántos píxeles de caja es un píxel de niebla: se pinta pequeña y el
 *  navegador la estira, que es lo que la deja suave. */
export const MIST_SCALE = 6;
/** Lo opaca que llega a ser la niebla donde la zona está condensada. */
const MIST_OPACITY = 0.62;
/** Escalones de color de la niebla: la mezcla es continua, la tabla no. */
const MIST_TINTS = 32;

/**
 * El cuerpo de la nube: presencia y color de cada célula de una rejilla
 * diminuta, en RGBA. Los puntos son las chispas; esto es el gas que hay
 * detrás, y es lo que hace que la caja parezca una difusión formándose y no
 * confeti sobre negro.
 *
 * Se calcula a baja resolución a propósito: estirada con suavizado, una
 * rejilla basta y cuesta una vigésima parte que pintarla al tamaño real.
 */
export function mistPixels(
  mistWidth: number,
  mistHeight: number,
  timeMs: number,
  palette: NebulaPalette,
): Uint8ClampedArray<ArrayBuffer> {
  const pixels: Uint8ClampedArray<ArrayBuffer> = new Uint8ClampedArray(
    Math.max(0, mistWidth) * Math.max(0, mistHeight) * 4,
  );
  if (!(mistWidth > 0) || !(mistHeight > 0)) return pixels;
  const tints: [number, number, number][] = Array.from({ length: MIST_TINTS }, (_, index) =>
    parseHex(dotColor(palette, index / (MIST_TINTS - 1))),
  );
  for (let y = 0; y < mistHeight; y += 1) {
    for (let x = 0; x < mistWidth; x += 1) {
      const boxX = x * MIST_SCALE;
      const boxY = y * MIST_SCALE;
      const presence = presenceAt(boxX, boxY, timeMs);
      // La niebla no llega a los bordes de la caja: se apaga antes, y así la
      // nube tiene silueta en vez de terminar en un corte recto.
      const toEdge = Math.min(
        boxX,
        mistWidth * MIST_SCALE - boxX,
        boxY,
        mistHeight * MIST_SCALE - boxY,
      );
      const edge = clamp01(toEdge / 26);
      const alpha = Math.pow(presence, 1.6) * MIST_OPACITY * edge;
      const index = (y * mistWidth + x) * 4;
      if (alpha <= 0.004) continue;
      const tintDrift =
        smoothNoise(boxX / TINT_CELL_PX, boxY / TINT_CELL_PX, timeMs / TINT_CELL_MS) * TINT_DRIFT;
      const tint = Math.min(
        MIST_TINTS - 1,
        Math.max(0, Math.round(polarizeTint(0.5 + tintDrift) * (MIST_TINTS - 1))),
      );
      const [r, g, b] = tints[tint];
      pixels[index] = r;
      pixels[index + 1] = g;
      pixels[index + 2] = b;
      pixels[index + 3] = Math.round(alpha * 255);
    }
  }
  return pixels;
}

// ── La caja, el movimiento y los fotogramas ─────────────────────────────────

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

/** La caja de la espera y de la imagen: el rectángulo del aspecto pedido, lo
 *  más grande que quepa en el hueco y nunca una estampa. */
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
 * fotograma; con `prefers-reduced-motion` queda la nube quieta, sin viento.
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
