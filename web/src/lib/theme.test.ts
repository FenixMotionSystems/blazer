import { describe, expect, test } from 'bun:test';
import { readFileSync } from 'node:fs';
import { DEFAULT_DESIGN } from './design';
import {
  FENIX_AGENT_BUBBLE,
  FENIX_AGENT_EDGE,
  FENIX_BACKGROUND,
  FENIX_BLUE,
  FENIX_BUBBLE_TEXT,
  FENIX_CARD_INK,
  FENIX_RED,
  FENIX_SELECTION,
  FENIX_USER_BUBBLE,
  FENIX_USER_EDGE,
  FENIX_WINE_CARD,
  THEMES,
  THEME_STORAGE_KEY,
  accentFollowsDesign,
  contrastRatio,
  isDarkTheme,
  loadTheme,
  nextTheme,
  parseTheme,
  relativeLuminance,
  saveTheme,
  themeAccent,
  themeClassName,
  type Theme,
} from './theme';

/** Un color puesto encima de otro con alfa, como lo pinta el navegador
 *  (`color-mix` al 40 % sobre una superficie opaca). */
function over(color: string, alpha: number, under: string): string {
  const channels = (hex: string) => [1, 3, 5].map((at) => parseInt(hex.slice(at, at + 2), 16));
  const [top, bottom] = [channels(color), channels(under)];
  const mixed = top.map((value, at) => Math.round(value * alpha + bottom[at] * (1 - alpha)));
  return `#${mixed.map((value) => value.toString(16).padStart(2, '0')).join('')}`;
}

/** A Storage that only answers for what it was seeded with. */
function fakeStorage(seed: Record<string, string> = {}) {
  const data = new Map(Object.entries(seed));
  return {
    data,
    getItem: (key: string) => data.get(key) ?? null,
    setItem: (key: string, value: string) => void data.set(key, value),
  };
}

describe('parseTheme', () => {
  test('sin nada guardado el tema es el de siempre', () => {
    expect(parseTheme(null)).toBe('dark');
    expect(parseTheme(undefined)).toBe('dark');
    expect(parseTheme('')).toBe('dark');
  });

  test('los tres temas guardados se leen tal cual', () => {
    for (const theme of THEMES) expect(parseTheme(theme)).toBe(theme);
  });

  test('lo que no es un tema cae al de siempre', () => {
    // `'FENIX'` y `'Fénix'` no son el valor guardado: el guardado es el id.
    for (const bad of ['nope', 'FENIX', 'Fénix', 'dark ', ' light', 'auto']) {
      expect(parseTheme(bad)).toBe('dark');
    }
  });
});

describe('nextTheme', () => {
  test('el selector da la vuelta a los tres y vuelve al principio', () => {
    expect(nextTheme('dark')).toBe('light');
    expect(nextTheme('light')).toBe('fenix');
    expect(nextTheme('fenix')).toBe('dark');
  });

  test('pasa por todos, sin saltarse ni repetir ninguno', () => {
    const seen: Theme[] = ['dark'];
    for (let i = 0; i < THEMES.length - 1; i += 1) seen.push(nextTheme(seen[seen.length - 1]));
    expect([...seen].sort()).toEqual([...THEMES].sort());
  });
});

describe('themeClassName', () => {
  test('el tema de siempre no necesita clase y los otros sí', () => {
    expect(themeClassName('dark')).toBe('');
    expect(themeClassName('light')).toBe('light');
    expect(themeClassName('fenix')).toBe('fenix');
  });
});

describe('isDarkTheme', () => {
  test('Fénix es base oscura; claro no lo es', () => {
    expect(isDarkTheme('dark')).toBe(true);
    expect(isDarkTheme('fenix')).toBe(true);
    expect(isDarkTheme('light')).toBe(false);
  });
});

describe('themeAccent', () => {
  test('oscuro y claro siguen el acento elegido en Diseño', () => {
    expect(themeAccent(DEFAULT_DESIGN, 'dark')).toBe('#9b87ff');
    expect(themeAccent(DEFAULT_DESIGN, 'light')).toBe('#7059f0');
  });

  test('Fénix usa su rojo, elija lo que elija Diseño', () => {
    expect(themeAccent(DEFAULT_DESIGN, 'fenix')).toBe(FENIX_RED);
    expect(FENIX_RED).toBe('#fb7185');
    expect(themeAccent({ ...DEFAULT_DESIGN, accent: 'teal' }, 'fenix')).toBe('#fb7185');
  });
});

describe('accentFollowsDesign', () => {
  test('oscuro y claro pintan el acento elegido en Diseño', () => {
    expect(accentFollowsDesign('dark')).toBe(true);
    expect(accentFollowsDesign('light')).toBe(true);
  });

  // Fénix has its own red and blue: the Design accent never reaches the
  // screen, so the section has to say so instead of offering seven colours that
  // do nothing (lot 172, «el Fénix no aparece en el selector de colores»).
  test('Fénix manda sobre el acento, y la sección lo cuenta', () => {
    expect(accentFollowsDesign('fenix')).toBe(false);
  });
});

describe('loadTheme / saveTheme', () => {
  test('lo guardado se recuerda', () => {
    expect(loadTheme(fakeStorage({ [THEME_STORAGE_KEY]: 'fenix' }))).toBe('fenix');
    expect(loadTheme(fakeStorage({ [THEME_STORAGE_KEY]: 'light' }))).toBe('light');
  });

  test('sin almacenamiento o con almacenamiento roto, el de siempre', () => {
    expect(loadTheme(undefined)).toBe('dark');
    const broken = {
      getItem: () => {
        throw new Error('bloqueado');
      },
    };
    expect(loadTheme(broken)).toBe('dark');
  });

  test('elegir un tema lo deja escrito para la próxima vez', () => {
    const storage = fakeStorage();
    saveTheme('fenix', storage);
    expect(storage.data.get(THEME_STORAGE_KEY)).toBe('fenix');
    expect(loadTheme(storage)).toBe('fenix');
    saveTheme('dark', storage);
    expect(loadTheme(storage)).toBe('dark');
  });

  test('un almacenamiento que revienta al guardar no tumba la elección', () => {
    const broken = {
      setItem: () => {
        throw new Error('lleno');
      },
    };
    expect(() => saveTheme('light', broken)).not.toThrow();
  });
});

describe('app.html', () => {
  // The reload of a Fenix or light tab used to paint the default dark theme
  // first: the class arrives with the app, one frame later. Same guard as the
  // language one (appHtmlLang.test.ts): the page is born in the saved theme.
  const html = readFileSync(new URL('../app.html', import.meta.url), 'utf8');

  test('nace con el tema guardado, antes del primer pintado', () => {
    expect(html).toContain(`localStorage.getItem('${THEME_STORAGE_KEY}')`);
    expect(html).toContain('document.documentElement.className');
    expect(html).toContain("'fenix'");
  });
});

describe('la paleta de Fénix', () => {
  // Los colores están escritos también en app.css (el CSS no importa del TS),
  // así que estos tests guardan los valores que la hoja repite, no la hoja.
  test('el texto se lee en las dos burbujas: 7:1 o más', () => {
    expect(contrastRatio(FENIX_BUBBLE_TEXT, FENIX_USER_BUBBLE)).toBeGreaterThanOrEqual(7);
    expect(contrastRatio(FENIX_BUBBLE_TEXT, FENIX_AGENT_BUBBLE)).toBeGreaterThanOrEqual(7);
  });

  test('los detalles se leen sobre el fondo: 4,5:1 o más', () => {
    expect(contrastRatio(FENIX_RED, FENIX_BACKGROUND)).toBeGreaterThanOrEqual(4.5);
    expect(contrastRatio(FENIX_BLUE, FENIX_BACKGROUND)).toBeGreaterThanOrEqual(4.5);
  });

  test('y también dentro de las burbujas, que es donde va el enlace', () => {
    for (const bubble of [FENIX_USER_BUBBLE, FENIX_AGENT_BUBBLE]) {
      expect(contrastRatio(FENIX_RED, bubble)).toBeGreaterThanOrEqual(4.5);
      expect(contrastRatio(FENIX_BLUE, bubble)).toBeGreaterThanOrEqual(4.5);
    }
  });

  test('son oscuras, y más apagadas que el detalle de su familia', () => {
    const pairs = [
      [FENIX_USER_BUBBLE, FENIX_BLUE],
      [FENIX_AGENT_BUBBLE, FENIX_RED],
    ];
    for (const [bubble, detail] of pairs) {
      const againstBg = contrastRatio(bubble, FENIX_BACKGROUND);
      expect(againstBg).toBeGreaterThan(1.15);
      expect(againstBg).toBeLessThan(3);
      // Una superficie grande va oscura: cuatro veces menos luz que su detalle.
      expect(relativeLuminance(bubble)).toBeLessThan(relativeLuminance(detail) / 4);
    }
  });

  test('las tarjetas de acción son vino oscuro con tinta blanca: 7:1 o más', () => {
    expect(contrastRatio(FENIX_CARD_INK, FENIX_WINE_CARD)).toBeGreaterThanOrEqual(7);
    expect(contrastRatio(FENIX_WINE_CARD, FENIX_BACKGROUND)).toBeLessThan(3);
  });

  test('app.css pinta «Nuevo chat» y las acciones principales con la tarjeta vino', () => {
    const css = readFileSync(new URL('../app.css', import.meta.url), 'utf8');
    const block = css.slice(css.indexOf('/* ─── Fénix: las tarjetas vino'));
    const rule = block.slice(0, block.indexOf('}') + 1);
    expect(rule).toContain(':root.fenix .new-btn');
    expect(rule).toContain(':root.fenix .btn-primary');
    expect(rule).toContain(`background: ${FENIX_WINE_CARD}`);
    expect(rule).toContain(`color: ${FENIX_CARD_INK}`);
  });

  test('el filo de 1 px se ve, y sigue siendo el color apagado de su familia', () => {
    const edges = [
      [FENIX_USER_EDGE, FENIX_USER_BUBBLE, FENIX_BLUE],
      [FENIX_AGENT_EDGE, FENIX_AGENT_BUBBLE, FENIX_RED],
    ];
    for (const [edge, bubble, detail] of edges) {
      expect(contrastRatio(edge, bubble)).toBeGreaterThan(1.3);
      expect(relativeLuminance(edge)).toBeLessThan(relativeLuminance(detail) / 2);
    }
  });

  test('la selección, al 40 %, deja el texto legible sobre cualquier superficie', () => {
    for (const under of [FENIX_BACKGROUND, FENIX_USER_BUBBLE, FENIX_AGENT_BUBBLE]) {
      expect(contrastRatio(FENIX_BUBBLE_TEXT, over(FENIX_SELECTION, 0.4, under))).toBeGreaterThanOrEqual(4.5);
    }
  });

  test('el usuario va en azul y el agente en rojo vino', () => {
    const channels = (hex: string) => [1, 3, 5].map((at) => parseInt(hex.slice(at, at + 2), 16));
    const [ur, ug, ub] = channels(FENIX_USER_BUBBLE);
    const [ar, ag, ab] = channels(FENIX_AGENT_BUBBLE);
    expect(Math.max(ur, ug, ub)).toBe(ub);
    expect(Math.max(ar, ag, ab)).toBe(ar);
    // Y ninguna de las dos es un color vivo: son oscuras.
    expect(ub).toBeLessThan(0x90);
    expect(ar).toBeLessThan(0xa0);
  });
});

describe('app.css', () => {
  const css = readFileSync(new URL('../app.css', import.meta.url), 'utf8');
  // El borde del cuadro de chat: la única casa del rojo y el azul puros. Se
  // recorta su bloque y se mira el resto, sin comentarios: la prosa sí puede
  // nombrar esos dos colores, las reglas de fuera no.
  const from = css.indexOf('Fénix: la luz que recorre el cuadro de chat');
  const to = css.indexOf('@media (prefers-reduced-motion', from);
  const withoutComments = (text: string) => text.replace(/\/\*[\s\S]*?\*\//g, '');

  test('el rojo y el azul puros solo quedan en el borde del cuadro y en enviar', () => {
    expect(from).toBeGreaterThan(0);
    expect(to).toBeGreaterThan(from);
    const sendRule = /:root\.fenix \.send-btn[^{]*\{[^}]*\}/g;
    const outside = withoutComments(css.slice(0, from) + css.slice(to));
    expect(outside.match(sendRule)?.some((rule) => rule.includes('#ff0000'))).toBe(true);
    const rest = outside.replace(sendRule, '');
    for (const pure of ['#ff0000', '#0000ff']) {
      expect(rest).not.toContain(pure);
      expect(withoutComments(css.slice(from, to))).toContain(pure);
    }
  });

  test('la hoja repite la paleta que guarda theme.ts', () => {
    for (const color of [
      FENIX_RED,
      FENIX_BLUE,
      FENIX_USER_BUBBLE,
      FENIX_AGENT_BUBBLE,
      FENIX_USER_EDGE,
      FENIX_AGENT_EDGE,
      FENIX_SELECTION,
    ]) {
      expect(css).toContain(color);
    }
  });
});

