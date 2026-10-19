// Preferencias de diseño de la web. Lógica pura (sin Svelte): se guarda en
// localStorage y se aplica al <html> desde +layout.svelte.

export type AccentId = 'purple' | 'blue' | 'teal' | 'green' | 'orange' | 'red' | 'pink';
/** 'favorites' = favoritos abajo en el cuadro; 'pill' = píldora arriba (lo de hoy). */
export type ModelPlacement = 'favorites' | 'pill';
/** 'card' = respuesta en tarjeta con avatar (lo de hoy); 'plain' = sobre el fondo. */
export type AnswerStyle = 'card' | 'plain';

export interface DesignPrefs {
  accent: AccentId;
  modelPlacement: ModelPlacement;
  answerStyle: AnswerStyle;
}

export const DEFAULT_DESIGN: DesignPrefs = {
  accent: 'purple',
  modelPlacement: 'pill',
  answerStyle: 'card',
};

export const ACCENT_IDS: AccentId[] = ['purple', 'blue', 'teal', 'green', 'orange', 'red', 'pink'];

/** dark = para fondo oscuro (brillante); light = para fondo claro (más oscuro). */
export const ACCENTS: Record<AccentId, { dark: string; light: string }> = {
  purple: { dark: '#9b87ff', light: '#7059f0' },
  blue: { dark: '#6ea8ff', light: '#2f6fe0' },
  teal: { dark: '#4fd1c5', light: '#0f9488' },
  green: { dark: '#5fd38a', light: '#16a34a' },
  orange: { dark: '#ffa45c', light: '#d9670b' },
  red: { dark: '#ff7a7a', light: '#dc2626' },
  pink: { dark: '#f78fd0', light: '#d0368f' },
};

export const DESIGN_STORAGE_KEY = 'blazer.design';

function isAccentId(value: unknown): value is AccentId {
  return typeof value === 'string' && (ACCENT_IDS as string[]).includes(value);
}

function isModelPlacement(value: unknown): value is ModelPlacement {
  return value === 'favorites' || value === 'pill';
}

function isAnswerStyle(value: unknown): value is AnswerStyle {
  return value === 'card' || value === 'plain';
}

/** Parsea las preferencias guardadas. Cada campo inválido o ausente cae a su
 *  valor por defecto sin afectar a los demás. */
export function parseDesign(raw: string | null | undefined): DesignPrefs {
  if (!raw) return { ...DEFAULT_DESIGN };
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch {
    return { ...DEFAULT_DESIGN };
  }
  if (typeof parsed !== 'object' || parsed === null) return { ...DEFAULT_DESIGN };
  const source = parsed as Record<string, unknown>;
  return {
    accent: isAccentId(source.accent) ? source.accent : DEFAULT_DESIGN.accent,
    modelPlacement: isModelPlacement(source.modelPlacement)
      ? source.modelPlacement
      : DEFAULT_DESIGN.modelPlacement,
    answerStyle: isAnswerStyle(source.answerStyle) ? source.answerStyle : DEFAULT_DESIGN.answerStyle,
  };
}

/** Color de acento (hex) para el tema dado. */
export function accentFor(prefs: DesignPrefs, theme: 'dark' | 'light'): string {
  return ACCENTS[prefs.accent][theme];
}
