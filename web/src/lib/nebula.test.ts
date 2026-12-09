// La nebulosa de «generando imagen» (lotes 158 y 165), sin navegador.
//
// Lo que se prueba es lo que decide cómo se ve y cuándo se para: la nube de
// partículas (irregular, con grumos y claros), el viento que la mueve, la
// mezcla de los dos colores del tema, la condensación en la imagen y las tres
// condiciones que apagan el bucle. El lienzo en sí lo pinta `Nebula.svelte` con
// estas respuestas.

import { describe, expect, test } from 'bun:test';
import { DEFAULT_DESIGN, type DesignPrefs } from './design';
import {
  boxFor,
  condenseAmount,
  dotColor,
  mistPixels,
  nebulaCurl,
  nebulaField,
  nebulaMotion,
  nebulaPalette,
  parseAspect,
  particleAt,
  polarizeTint,
  presenceAt,
  requestedAspect,
  stillDot,
  wantsFrame,
  type NebulaParticle,
} from './nebula';
import {
  FENIX_BLUE,
  FENIX_RED,
  contrastRatio,
  themeAccent,
  type Theme,
} from './theme';

const ACCENTS: DesignPrefs['accent'][] = ['purple', 'blue', 'teal', 'green', 'orange', 'red', 'pink'];
const BG: Record<Theme, string> = { dark: '#0c0c0f', light: '#f4f5fa', fenix: '#0c0c0f' };
const BOX = { width: 420, height: 260 };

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
    // Un punto que no se distingue del fondo no es una nube: es nada.
    const themes: Theme[] = ['dark', 'light'];
    for (const theme of themes) {
      for (const accent of ACCENTS) {
        const palette = nebulaPalette(theme, prefs(accent));
        for (const colour of [palette.from, palette.to]) {
          expect(contrastRatio(colour, BG[theme])).toBeGreaterThan(3);
        }
      }
    }
    for (const colour of [FENIX_RED, FENIX_BLUE]) {
      expect(contrastRatio(colour, BG.fenix)).toBeGreaterThan(4.5);
    }
  });

  test('el color de una partícula va del primer extremo al segundo, y por el medio', () => {
    const palette = nebulaPalette('fenix', DEFAULT_DESIGN);
    expect(dotColor(palette, 0)).toBe(FENIX_RED);
    expect(dotColor(palette, 1)).toBe(FENIX_BLUE);
    const middle = dotColor(palette, 0.5);
    expect(middle).not.toBe(FENIX_RED);
    expect(middle).not.toBe(FENIX_BLUE);
    expect(middle).toMatch(/^#[0-9a-f]{6}$/);
    expect(dotColor(palette, -1)).toBe(FENIX_RED);
    expect(dotColor(palette, 7)).toBe(FENIX_BLUE);
  });

  test('a mitad de camino el color se va a uno de los dos, no se queda en gris', () => {
    // Rojo y azul a partes iguales dan gris: la nube empuja cada mezcla hacia
    // su extremo, y el gris queda sólo en la frontera exacta.
    expect(polarizeTint(0.5)).toBe(0.5);
    expect(polarizeTint(0.6)).toBeGreaterThan(0.6);
    expect(polarizeTint(0.4)).toBeLessThan(0.4);
    expect(polarizeTint(0.9)).toBeGreaterThanOrEqual(0.9);
    // Y no inventa colores fuera de la mezcla.
    expect(polarizeTint(-3)).toBe(0);
    expect(polarizeTint(9)).toBe(1);
  });
});

describe('la nube: los sitios, los tamaños y los colores', () => {
  test('la misma caja y la misma semilla dan la misma nube', () => {
    const a = nebulaField(BOX.width, BOX.height, { seed: 7 });
    const b = nebulaField(BOX.width, BOX.height, { seed: 7 });
    expect(a).toEqual(b);
    // Otra semilla, otra nube: la de la próxima espera no es un calco.
    const other = nebulaField(BOX.width, BOX.height, { seed: 8 });
    expect(other.map((p) => `${p.x},${p.y}`)).not.toEqual(a.map((p) => `${p.x},${p.y}`));
  });

  test('hay muchas partículas, pero acotadas: ni una trama vacía ni una piedra', () => {
    expect(nebulaField(420, 260).length).toBeGreaterThan(200);
    // Una caja diez veces mayor no trae diez veces más puntos.
    expect(nebulaField(4200, 2600).length).toBeLessThanOrEqual(1100);
    // Y una caja pequeña no se queda sin nada.
    expect(nebulaField(90, 60).length).toBeGreaterThanOrEqual(140);
  });

  test('la densidad se pide, no se adivina', () => {
    const sparse = nebulaField(600, 400, { density: 0.3 });
    const dense = nebulaField(600, 400, { density: 1.5 });
    expect(dense.length).toBeGreaterThan(sparse.length);
  });

  test('cabe en la caja y una caja sin tamaño no pinta nada', () => {
    const field = nebulaField(BOX.width, BOX.height);
    for (const particle of field) {
      expect(particle.x).toBeGreaterThanOrEqual(0);
      expect(particle.x).toBeLessThanOrEqual(BOX.width);
      expect(particle.y).toBeGreaterThanOrEqual(0);
      expect(particle.y).toBeLessThanOrEqual(BOX.height);
    }
    expect(nebulaField(0, 100)).toEqual([]);
    expect(nebulaField(100, 0)).toEqual([]);
  });

  test('no es una rejilla: ni los sitios ni las filas se repiten', () => {
    const field = nebulaField(BOX.width, BOX.height);
    // Una rejilla de 950 puntos tendría unas 31 columnas: 31 valores de `x` y
    // 31 de `y`, cada uno compartido por una fila entera. Aquí cada punto está
    // en su sitio.
    const grid = Math.sqrt(field.length);
    expect(new Set(field.map((p) => Math.round(p.x))).size).toBeGreaterThan(grid * 4);
    expect(new Set(field.map((p) => Math.round(p.y))).size).toBeGreaterThan(grid * 2);
  });

  test('los tamaños son desiguales: hay granos y hay alguna que se ve de lejos', () => {
    const sizes = nebulaField(BOX.width, BOX.height).map((p) => p.size);
    const smallest = Math.min(...sizes);
    const biggest = Math.max(...sizes);
    expect(smallest).toBeGreaterThan(0);
    expect(biggest).toBeGreaterThan(smallest * 2.5);
  });

  test('rojo y azul se mezclan por toda la nube, no en dos mitades fijas', () => {
    // El color de una partícula no sale de dónde está: la mitad izquierda y la
    // derecha llevan los dos extremos y la mezcla.
    const field = nebulaField(BOX.width, BOX.height, { seed: 3 });
    const left = field.filter((p) => p.x < BOX.width / 3).map((p) => p.tint);
    const right = field.filter((p) => p.x > (BOX.width * 2) / 3).map((p) => p.tint);
    for (const side of [left, right]) {
      expect(side.length).toBeGreaterThan(10);
      expect(Math.min(...side)).toBeLessThan(0.35);
      expect(Math.max(...side)).toBeGreaterThan(0.65);
      const mean = side.reduce((sum, value) => sum + value, 0) / side.length;
      expect(Math.abs(mean - 0.5)).toBeLessThan(0.25);
    }
  });
});

describe('el viento', () => {
  const particle = (): NebulaParticle => nebulaField(BOX.width, BOX.height)[0];

  test('el remolino da un desplazamiento finito y no nulo', () => {
    const [x, y] = nebulaCurl(200, 120, 1000);
    expect(Number.isFinite(x)).toBe(true);
    expect(Number.isFinite(y)).toBe(true);
    expect(Math.hypot(x, y)).toBeGreaterThan(0);
  });

  test('con el tiempo la nube se mueve, y no se va de la caja', () => {
    const field = nebulaField(BOX.width, BOX.height);
    let moved = 0;
    for (const p of field) {
      const a = particleAt(p, BOX.width, BOX.height, 1000);
      const b = particleAt(p, BOX.width, BOX.height, 1400);
      if (Math.hypot(a.x - b.x, a.y - b.y) > 0.5) moved += 1;
      for (const dot of [a, b]) {
        expect(dot.x).toBeGreaterThan(-BOX.width * 0.15);
        expect(dot.x).toBeLessThan(BOX.width * 1.15);
        expect(dot.y).toBeGreaterThan(-BOX.height * 0.15);
        expect(dot.y).toBeLessThan(BOX.height * 1.15);
      }
    }
    // Casi todas se han movido: un campo quieto no es una nube.
    expect(moved).toBeGreaterThan(field.length * 0.9);
  });

  test('el mismo instante da siempre lo mismo', () => {
    const p = particle();
    expect(particleAt(p, BOX.width, BOX.height, 1234)).toEqual(
      particleAt(p, BOX.width, BOX.height, 1234),
    );
  });

  test('hay zonas condensadas y zonas disueltas', () => {
    const values: number[] = [];
    for (let x = 0; x < BOX.width; x += 21) {
      for (let y = 0; y < BOX.height; y += 17) {
        values.push(presenceAt(x, y, 0));
      }
    }
    expect(Math.min(...values)).toBeLessThan(0.08);
    expect(Math.max(...values)).toBeGreaterThan(0.55);
  });

  test('unos brillos están encendidos y otros apagados a la vez', () => {
    const field = nebulaField(BOX.width, BOX.height);
    const alphas = field.map((p) => particleAt(p, BOX.width, BOX.height, 800).alpha);
    expect(Math.min(...alphas)).toBeLessThan(0.2);
    expect(Math.max(...alphas)).toBeGreaterThan(0.5);
  });

  test('sin movimiento queda la misma nube, quieta', () => {
    const field = nebulaField(BOX.width, BOX.height);
    const dots = field.map((p) => stillDot(p));
    expect(dots.map((d) => d.x)).toEqual(field.map((p) => p.x));
    expect(dots.map((d) => d.y)).toEqual(field.map((p) => p.y));
    // Los tamaños siguen siendo desiguales y nada depende del reloj.
    expect(new Set(dots.map((d) => d.radius)).size).toBeGreaterThan(3);
    expect(dots.every((d) => d.alpha > 0.3)).toBe(true);
  });
});

describe('la condensación en la imagen', () => {
  test('va de 0 a 1 sin saltos y se posa en los extremos', () => {
    expect(condenseAmount(-1)).toBe(0);
    expect(condenseAmount(0)).toBe(0);
    expect(condenseAmount(1)).toBe(1);
    expect(condenseAmount(4)).toBe(1);
    expect(condenseAmount(0.5)).toBeCloseTo(0.5, 5);
    let previous = -1;
    for (let t = 0; t <= 1; t += 0.05) {
      const value = condenseAmount(t);
      expect(value).toBeGreaterThanOrEqual(previous);
      previous = value;
    }
  });

  test('al final las partículas se han ido al centro y no queda nada que pintar', () => {
    const field = nebulaField(BOX.width, BOX.height);
    for (const p of field) {
      const start = particleAt(p, BOX.width, BOX.height, 1000, 0);
      const end = particleAt(p, BOX.width, BOX.height, 1000, 1);
      expect(Math.abs(end.x - BOX.width / 2)).toBeLessThan(Math.abs(start.x - BOX.width / 2) + 1);
      expect(Math.abs(end.y - BOX.height / 2)).toBeLessThan(Math.abs(start.y - BOX.height / 2) + 1);
      expect(end.radius).toBeLessThan(start.radius);
      expect(end.radius).toBeCloseTo(0, 6);
      expect(end.alpha).toBeCloseTo(0, 6);
    }
  });

  test('la nube se apaga sin desaparecer de golpe', () => {
    // Una partícula que en ese instante está encendida: hay huecos, y en el
    // hueco no hay nada que apagar.
    const field = nebulaField(BOX.width, BOX.height);
    const p = field.find(
      (particle) => particleAt(particle, BOX.width, BOX.height, 1000, 0).alpha > 0.3,
    );
    if (!p) throw new Error('la nube no tiene ninguna partícula encendida');
    const half = particleAt(p, BOX.width, BOX.height, 1000, 0.5);
    const start = particleAt(p, BOX.width, BOX.height, 1000, 0);
    expect(half.alpha).toBeLessThan(start.alpha);
    expect(half.alpha).toBeGreaterThan(0);
    expect(half.radius).toBeGreaterThan(0);
  });
});

describe('la niebla', () => {
  const palette = nebulaPalette('fenix', DEFAULT_DESIGN);

  test('es una rejilla diminuta de RGBA, toda opaca o toda transparente', () => {
    const width = 70;
    const height = 40;
    const pixels = mistPixels(width, height, 0, palette);
    expect(pixels.length).toBe(width * height * 4);
    let clear = 0;
    let lit = 0;
    for (let i = 3; i < pixels.length; i += 4) {
      if (pixels[i] === 0) clear += 1;
      else lit += 1;
    }
    // Hay huecos (la nube tiene claros) y hay cuerpo (no es un vacío).
    expect(clear).toBeGreaterThan(width * height * 0.1);
    expect(lit).toBeGreaterThan(width * height * 0.2);
  });

  test('lleva los dos colores del tema, no uno', () => {
    const pixels = mistPixels(90, 60, 4000, palette);
    let warm = 0;
    let cool = 0;
    for (let i = 0; i < pixels.length; i += 4) {
      if (pixels[i + 3] < 8) continue;
      if (pixels[i] > pixels[i + 2]) warm += 1;
      else cool += 1;
    }
    expect(warm).toBeGreaterThan(20);
    expect(cool).toBeGreaterThan(20);
  });

  test('el mismo instante da la misma niebla, y otro instante no', () => {
    const a = mistPixels(60, 40, 1000, palette);
    const b = mistPixels(60, 40, 1000, palette);
    expect(a).toEqual(b);
    const later = mistPixels(60, 40, 9000, palette);
    expect(Array.from(later)).not.toEqual(Array.from(a));
  });

  test('una rejilla sin tamaño no pinta nada', () => {
    expect(mistPixels(0, 10, 0, palette).length).toBe(0);
    expect(mistPixels(10, 0, 0, palette).length).toBe(0);
  });
});

describe('la caja de la espera y de la imagen', () => {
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

  test('con reduced-motion queda la nube quieta', () => {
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
