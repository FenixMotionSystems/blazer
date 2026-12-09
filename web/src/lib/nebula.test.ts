// La nebulosa de «generando imagen» (lote 158), sin navegador.
//
// Lo que se prueba es lo que decide cómo se ve y cuándo se para: los dos
// colores del tema, el radio de cada punto según la onda, la rejilla, la caja
// que ocupa (el aspecto de la imagen pedida) y las tres condiciones que apagan
// el bucle. El lienzo en sí lo pinta `Nebula.svelte` con estas respuestas.

import { describe, expect, test } from 'bun:test';
import { DEFAULT_DESIGN, type DesignPrefs } from './design';
import {
  NEBULA_WAVE,
  boxFor,
  diagonalProgress,
  dotColor,
  dotGrid,
  dotRadius,
  dotRadiusBounds,
  nebulaMotion,
  nebulaPalette,
  parseAspect,
  requestedAspect,
  stillRadius,
  wantsFrame,
  wavePhase,
} from './nebula';
import {
  FENIX_BLUE,
  FENIX_RED,
  contrastRatio,
  relativeLuminance,
  themeAccent,
  type Theme,
} from './theme';

const ACCENTS: DesignPrefs['accent'][] = ['purple', 'blue', 'teal', 'green', 'orange', 'red', 'pink'];
const BG: Record<Theme, string> = { dark: '#0c0c0f', light: '#f4f5fa', fenix: '#0c0c0f' };

const prefs = (accent: DesignPrefs['accent']): DesignPrefs => ({ ...DEFAULT_DESIGN, accent });

describe('los dos colores de la nebulosa', () => {
  test('en Fénix son el rojo y el azul del tema, elija lo que elija la persona', () => {
    for (const accent of ACCENTS) {
      expect(nebulaPalette('fenix', prefs(accent))).toEqual({ from: FENIX_RED, to: FENIX_BLUE });
    }
  });

  test('en el resto de temas, el acento de la app y su propia variante', () => {
    for (const accent of ACCENTS) {
      const dark = nebulaPalette('dark', prefs(accent));
      expect(dark.from).toBe(themeAccent(prefs(accent), 'dark'));
      expect(dark.to).not.toBe(dark.from);
      const light = nebulaPalette('light', prefs(accent));
      expect(light.from).toBe(themeAccent(prefs(accent), 'light'));
      expect(light.to).not.toBe(light.from);
    }
  });

  test('los dos extremos se ven sobre el fondo de su tema', () => {
    // Un punto que no se distingue del fondo no es una trama: es nada.
    const themes: Theme[] = ['dark', 'light'];
    for (const theme of themes) {
      for (const accent of ACCENTS) {
        const palette = nebulaPalette(theme, prefs(accent));
        for (const colour of [palette.from, palette.to]) {
          expect(contrastRatio(colour, BG[theme])).toBeGreaterThan(3);
        }
      }
    }
    // Y los de Fénix, sobre su base oscura.
    for (const colour of [FENIX_RED, FENIX_BLUE]) {
      expect(contrastRatio(colour, BG.fenix)).toBeGreaterThan(4.5);
    }
  });

  test('el color de un punto va del primer extremo al segundo por la diagonal', () => {
    const palette = nebulaPalette('fenix', DEFAULT_DESIGN);
    expect(dotColor(palette, 0)).toBe(FENIX_RED);
    expect(dotColor(palette, 1)).toBe(FENIX_BLUE);
    // A mitad de camino no es ninguno de los dos: es la mezcla.
    const middle = dotColor(palette, 0.5);
    expect(middle).not.toBe(FENIX_RED);
    expect(middle).not.toBe(FENIX_BLUE);
    expect(middle).toMatch(/^#[0-9a-f]{6}$/);
    // Fuera de rango no inventa colores.
    expect(dotColor(palette, -1)).toBe(FENIX_RED);
    expect(dotColor(palette, 7)).toBe(FENIX_BLUE);
  });
});

describe('la diagonal', () => {
  test('arriba a la izquierda es 0 y abajo a la derecha es 1', () => {
    expect(diagonalProgress(0, 0, 400, 300)).toBe(0);
    expect(diagonalProgress(400, 300, 400, 300)).toBe(1);
    // Un punto del medio va por la mitad, y nunca se sale de [0, 1].
    expect(diagonalProgress(200, 150, 400, 300)).toBeCloseTo(0.5, 5);
    expect(diagonalProgress(-50, -50, 400, 300)).toBe(0);
    expect(diagonalProgress(900, 900, 400, 300)).toBe(1);
  });
});

describe('la onda', () => {
  const size = { width: 420, height: 260 };

  test('la cresta del seno hace el punto más grande que el valle', () => {
    // La fase se mide sobre la diagonal: 0 en la esquina de arriba a la
    // izquierda. La cresta es fase π/2 (+2πk) y el valle π/2+π, y los dos se
    // buscan en la diagonal de esta caja.
    const diagonal = size.width + size.height;
    const pointAt = (rad: number) => {
      const along = rad / (2 * Math.PI * NEBULA_WAVE.crests); // 0..1 sobre la diagonal
      const travelled = along * diagonal;
      const x = Math.min(travelled, size.width);
      return { x, y: Math.max(0, travelled - size.width) };
    };
    const crest = pointAt(Math.PI / 2);
    const trough = pointAt(Math.PI / 2 + Math.PI);
    expect(wavePhase(crest.x, crest.y, size.width, size.height, 0)).toBeCloseTo(Math.PI / 2, 6);
    expect(wavePhase(trough.x, trough.y, size.width, size.height, 0)).toBeCloseTo(
      Math.PI / 2 + Math.PI,
      6,
    );
    const crestRadius = dotRadius(crest.x, crest.y, size.width, size.height, 0);
    const troughRadius = dotRadius(trough.x, trough.y, size.width, size.height, 0);
    expect(crestRadius).toBeGreaterThan(troughRadius * 1.5);
  });

  test('ningún punto desaparece ni se come la rejilla, con el tiempo que sea', () => {
    const { min, max } = dotRadiusBounds();
    expect(min).toBeGreaterThan(0);
    expect(max).toBeLessThan(NEBULA_WAVE.spacing / 2);
    for (let t = 0; t < 5000; t += 250) {
      for (let x = 0; x < size.width; x += 37) {
        for (let y = 0; y < size.height; y += 29) {
          const radius = dotRadius(x, y, size.width, size.height, t);
          expect(radius).toBeGreaterThanOrEqual(min);
          expect(radius).toBeLessThanOrEqual(max);
        }
      }
    }
  });

  test('la luz viaja hacia abajo y a la derecha', () => {
    // La misma cresta que estaba en `x` a los 0 ms está, 700 ms después, en un
    // punto más avanzado de la diagonal: la onda va hacia abajo y a la derecha,
    // a la velocidad que dice el pulso.
    const elapsed = 700;
    const shifted = ((NEBULA_WAVE.speed * (elapsed / 1000)) / (Math.PI * 2 * NEBULA_WAVE.crests)) *
      (size.width + size.height);
    expect(shifted).toBeGreaterThan(0);
    for (const x of [30, 120, 210]) {
      const y = 40;
      expect(wavePhase(x + shifted, y, size.width, size.height, elapsed)).toBeCloseTo(
        wavePhase(x, y, size.width, size.height, 0),
        6,
      );
    }
  });

  test('la misma entrada da siempre el mismo tamaño', () => {
    const a = dotRadius(123, 45, size.width, size.height, 1234);
    const b = dotRadius(123, 45, size.width, size.height, 1234);
    expect(a).toBe(b);
  });

  test('sin movimiento la trama se queda quieta, sin onda', () => {
    // El radio quieto no depende de nada: ni del tiempo, ni del punto. Un
    // tamaño distinto sin onda se lee como una mancha, no como la trama.
    const radius = stillRadius();
    expect(radius).toBe(NEBULA_WAVE.rest);
    // Y cabe en los mismos límites que el que se mueve.
    const { min, max } = dotRadiusBounds();
    expect(radius).toBeGreaterThanOrEqual(min);
    expect(radius).toBeLessThanOrEqual(max);
  });
});

describe('la rejilla', () => {
  test('cubre la caja, de margen a margen', () => {
    const dots = dotGrid(100, 70, 10);
    expect(dots.length).toBe(10 * 7);
    expect(dots[0]).toEqual({ x: 5, y: 5 });
    const last = dots[dots.length - 1];
    expect(last.x).toBeLessThan(100);
    expect(last.y).toBeLessThan(70);
    expect(last.x).toBeGreaterThan(94);
  });

  test('una caja sin tamaño o un paso imposible no pintan nada', () => {
    expect(dotGrid(0, 100, 7)).toEqual([]);
    expect(dotGrid(100, 0, 7)).toEqual([]);
    expect(dotGrid(100, 100, 0)).toEqual([]);
    expect(dotGrid(100, 100, -3)).toEqual([]);
  });

  test('la rejilla es fina: entre 6 y 8 px', () => {
    expect(NEBULA_WAVE.spacing).toBeGreaterThanOrEqual(6);
    expect(NEBULA_WAVE.spacing).toBeLessThanOrEqual(8);
  });
});

describe('la caja de la espera', () => {
  test('el aspecto de la petición manda', () => {
    expect(parseAspect('16:9')).toBeCloseTo(16 / 9, 5);
    expect(parseAspect('9:16')).toBeCloseTo(9 / 16, 5);
    expect(parseAspect('1:1')).toBe(1);
    expect(parseAspect('4:3')).toBeCloseTo(4 / 3, 5);
    expect(parseAspect('')).toBeNull();
    expect(parseAspect('grande')).toBeNull();
    expect(parseAspect(undefined)).toBeNull();
    expect(parseAspect('16:0')).toBeNull();
  });

  test('los argumentos de la llamada dicen el aspecto, en objeto o en texto', () => {
    expect(requestedAspect({ aspect_ratio: '16:9' })).toBeCloseTo(16 / 9, 5);
    expect(requestedAspect(JSON.stringify({ aspect_ratio: '9:16' }))).toBeCloseTo(9 / 16, 5);
    // Sin proporción, pero con tamaño: el mismo cociente.
    expect(requestedAspect({ width: 1024, height: 768 })).toBeCloseTo(4 / 3, 5);
    // Lo que no se sabe es 1:1, no una caja al azar.
    expect(requestedAspect({})).toBe(1);
    expect(requestedAspect(null)).toBe(1);
    expect(requestedAspect('{roto')).toBe(1);
  });

  test('la caja cabe en el hueco y no cambia de forma', () => {
    const square = boxFor(1, 360, 280);
    expect(square.width).toBe(square.height);
    expect(square.width).toBeLessThanOrEqual(360);
    const wide = boxFor(16 / 9, 360, 280);
    expect(wide.width / wide.height).toBeCloseTo(16 / 9, 2);
    expect(wide.width).toBeLessThanOrEqual(360);
    expect(wide.height).toBeLessThanOrEqual(280);
    const tall = boxFor(9 / 16, 360, 280);
    expect(tall.width / tall.height).toBeCloseTo(9 / 16, 2);
    expect(tall.height).toBeLessThanOrEqual(280);
    // Un aspecto imposible cae a 1:1 en vez de reventar.
    const broken = boxFor(Number.NaN, 360, 280);
    expect(broken.width).toBe(broken.height);
  });
});

describe('cuándo se para', () => {
  test('con la pestaña oculta no hay ni un fotograma', () => {
    expect(nebulaMotion({ reducedMotion: false, visible: false, onScreen: true })).toBe('idle');
    expect(nebulaMotion({ reducedMotion: true, visible: false, onScreen: true })).toBe('idle');
  });

  test('fuera de pantalla tampoco', () => {
    expect(nebulaMotion({ reducedMotion: false, visible: true, onScreen: false })).toBe('idle');
  });

  test('con reduced-motion queda la trama quieta', () => {
    expect(nebulaMotion({ reducedMotion: true, visible: true, onScreen: true })).toBe('still');
  });

  test('visible, en pantalla y con movimiento: corre', () => {
    expect(nebulaMotion({ reducedMotion: false, visible: true, onScreen: true })).toBe('running');
  });

  test('unos 30 fotogramas por segundo, no los 60 de la pantalla', () => {
    expect(wantsFrame(0, 16)).toBe(true); // el primero pinta siempre
    expect(wantsFrame(1000, 1010)).toBe(false);
    expect(wantsFrame(1000, 1033)).toBe(true);
    expect(wantsFrame(1000, 1200)).toBe(true);
  });
});
