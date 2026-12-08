import { describe, expect, test } from 'bun:test';
import { readFileSync } from 'node:fs';
import { DEFAULT_DESIGN } from './design';
import {
  FENIX_AGENT_BUBBLE,
  FENIX_BACKGROUND,
  FENIX_BUBBLE_TEXT,
  FENIX_RED,
  FENIX_USER_BUBBLE,
  THEMES,
  THEME_STORAGE_KEY,
  contrastRatio,
  isDarkTheme,
  loadTheme,
  nextTheme,
  parseTheme,
  saveTheme,
  themeAccent,
  themeClassName,
  type Theme,
} from './theme';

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

  test('Fénix usa su rojo puro, elija lo que elija Diseño', () => {
    expect(themeAccent(DEFAULT_DESIGN, 'fenix')).toBe(FENIX_RED);
    expect(FENIX_RED).toBe('#ff0000');
    expect(themeAccent({ ...DEFAULT_DESIGN, accent: 'teal' }, 'fenix')).toBe('#ff0000');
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

describe('las burbujas de Fénix', () => {
  // Los colores están escritos también en app.css (el CSS no importa del TS),
  // así que el test guarda los valores que la hoja repite, no la hoja.
  test('el texto se lee en las dos: 4,5:1 o más', () => {
    expect(contrastRatio(FENIX_BUBBLE_TEXT, FENIX_USER_BUBBLE)).toBeGreaterThanOrEqual(4.5);
    expect(contrastRatio(FENIX_BUBBLE_TEXT, FENIX_AGENT_BUBBLE)).toBeGreaterThanOrEqual(4.5);
  });

  test('son oscuras, y se despegan del fondo lo justo para verse', () => {
    for (const bubble of [FENIX_USER_BUBBLE, FENIX_AGENT_BUBBLE]) {
      const againstBg = contrastRatio(bubble, FENIX_BACKGROUND);
      expect(againstBg).toBeGreaterThan(1.25);
      expect(againstBg).toBeLessThan(3);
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

