// El tema de la web, como preferencia. Lógica pura (sin Svelte): la lee el
// store, la aplica +layout.svelte sobre <html> y la escribe app.html antes del
// primer pintado con la misma clave.
//
// Tres temas, todos con el mismo esqueleto: `dark` y `light` son los de siempre
// y `fenix` es una base oscura con acentos rojo y azul puros (ver app.css).

import { accentFor, type DesignPrefs } from '$lib/design';

export type Theme = 'dark' | 'light' | 'fenix';

/** El orden del selector: cada clic pasa al siguiente y el último vuelve al
 *  primero. Oscuro y claro siguen pegados, que es como se cambia hoy. */
export const THEMES: Theme[] = ['dark', 'light', 'fenix'];

/** Misma clave en lib/stores/app.svelte.ts y en app.html. */
export const THEME_STORAGE_KEY = 'blazer_theme_v1';

/** Los dos colores del detalle de Fénix: el rojo que escriben los enlaces, las
 *  viñetas y los iconos activos, y el azul que marca lo resaltado y el foco.
 *  Los dos aclarados, no puros: sobre #0c0c0f llegan a 7,1:1 y 7,7:1, y aun así
 *  no encandilan. Los puros (#ff0000, #0000ff) se quedaron en el borde del
 *  cuadro de chat, que es lo único del tema que sigue en carne viva. */
export const FENIX_RED = '#fb7185';
export const FENIX_BLUE = '#60a5fa';

/** La base del tema, la misma que `:root` en app.css. */
export const FENIX_BACKGROUND = '#0c0c0f';

/** Las dos burbujas: azul medianoche para el usuario, rojo vino para el agente.
 *  Superficies grandes, así que oscuras y poco saturadas. El texto es
 *  `FENIX_BUBBLE_TEXT` (`--text` en app.css), a 11,6:1 y 13,1:1. */
export const FENIX_USER_BUBBLE = '#172554';
export const FENIX_AGENT_BUBBLE = '#3b0f1a';
export const FENIX_BUBBLE_TEXT = '#e4e4ed';

/** Las tarjetas de acción («Nuevo chat», los botones principales): el mismo
 *  vino oscuro de la burbuja del agente, con tinta blanca. El vino no se lee
 *  como texto sobre el fondo, así que pinta la tarjeta y el texto va encima. */
export const FENIX_WINE_CARD = FENIX_AGENT_BUBBLE;
export const FENIX_CARD_INK = '#ffffff';

/** El filo de 1 px de cada burbuja: el mismo color un punto más claro, lo justo
 *  para que la pieza tenga contorno sin encenderse (1,5:1 y 1,4:1 contra su
 *  propio relleno). */
export const FENIX_USER_EDGE = '#2a3f8f';
export const FENIX_AGENT_EDGE = '#6b1d2c';

/** El azul de la selección de texto y del `<mark>`, que se pinta al 40 %. */
export const FENIX_SELECTION = '#1d4ed8';

/** Un canal de sRGB a luz lineal, como lo mide WCAG 2.1. */
function linearChannel(value: number): number {
  const channel = value / 255;
  return channel <= 0.03928 ? channel / 12.92 : ((channel + 0.055) / 1.055) ** 2.4;
}

/** La luminancia relativa de un `#rrggbb`. */
export function relativeLuminance(hex: string): number {
  const at = (from: number) => linearChannel(parseInt(hex.slice(from, from + 2), 16));
  return 0.2126 * at(1) + 0.7152 * at(3) + 0.0722 * at(5);
}

/** El contraste entre dos `#rrggbb`, de 1:1 a 21:1. Sirve para comprobar que un
 *  texto se lee encima de una burbuja sin tener que mirarlo. */
export function contrastRatio(a: string, b: string): number {
  const [light, dark] = [relativeLuminance(a), relativeLuminance(b)].sort((x, y) => y - x);
  return (light + 0.05) / (dark + 0.05);
}

/** El siguiente del selector. */
export function nextTheme(current: Theme): Theme {
  const at = THEMES.indexOf(current);
  return THEMES[(at + 1) % THEMES.length];
}

/** Lo guardado, si es un tema. Cualquier otra cosa cae al de siempre. */
export function parseTheme(raw: string | null | undefined): Theme {
  return THEMES.includes(raw as Theme) ? (raw as Theme) : 'dark';
}

/** La clase que lleva <html>. El tema de siempre no lleva ninguna: los estilos
 *  base son suyos. */
export function themeClassName(theme: Theme): string {
  return theme === 'dark' ? '' : theme;
}

/** ¿Se pinta sobre la paleta oscura? Fénix sí. Lo usan el canvas y el acento. */
export function isDarkTheme(theme: Theme): boolean {
  return theme !== 'light';
}

/** El acento que toca a un tema. Oscuro y claro respetan el color elegido en
 *  Diseño; Fénix tiene el suyo y no se negocia. */
export function themeAccent(prefs: DesignPrefs, theme: Theme): string {
  if (theme === 'fenix') return FENIX_RED;
  return accentFor(prefs, theme === 'light' ? 'light' : 'dark');
}

/** Does the colour picked in the accent section reach the screen with this
 *  theme? With Fénix it does not: its red rules. The Design section asks this to
 *  say so instead of offering seven colours that do nothing (lot 172). */
export function accentFollowsDesign(theme: Theme): boolean {
  return theme !== 'fenix';
}

type ReadableStorage = Pick<Storage, 'getItem'>;
type WritableStorage = Pick<Storage, 'setItem'>;

/** El tema guardado, o `dark`. Un almacenamiento bloqueado no es un error. */
export function loadTheme(storage: ReadableStorage | undefined | null): Theme {
  if (!storage) return 'dark';
  try {
    return parseTheme(storage.getItem(THEME_STORAGE_KEY));
  } catch {
    return 'dark';
  }
}

/** Recuerda la elección. Modo privado o almacenamiento lleno: se queda en memoria. */
export function saveTheme(theme: Theme, storage: WritableStorage | undefined | null): void {
  if (!storage) return;
  try {
    storage.setItem(THEME_STORAGE_KEY, theme);
  } catch {
    /* nada que hacer: la elección vale para esta pestaña */
  }
}
