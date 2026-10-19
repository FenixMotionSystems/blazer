import { describe, test, expect } from 'bun:test';
import { ACCENTS, ACCENT_IDS, DEFAULT_DESIGN, accentFor, parseDesign } from './design';

describe('parseDesign', () => {
  test('null devuelve el valor por defecto', () => {
    expect(parseDesign(null)).toEqual(DEFAULT_DESIGN);
  });

  test('JSON roto devuelve el valor por defecto', () => {
    expect(parseDesign('{no es json')).toEqual(DEFAULT_DESIGN);
  });

  test('campos desconocidos caen a su default sin tirar el resto', () => {
    expect(parseDesign('{"accent":"blue","answerStyle":"nope"}')).toEqual({
      accent: 'blue',
      answerStyle: 'card',
      modelPlacement: 'pill',
    });
  });
});

describe('accentFor', () => {
  test('purple conserva los colores actuales', () => {
    expect(accentFor(DEFAULT_DESIGN, 'dark')).toBe('#9b87ff');
    expect(accentFor(DEFAULT_DESIGN, 'light')).toBe('#7059f0');
  });

  test('todos los acentos tienen dark y light en formato #rrggbb', () => {
    const hex = /^#[0-9a-f]{6}$/i;
    for (const id of ACCENT_IDS) {
      expect(ACCENTS[id].dark).toMatch(hex);
      expect(ACCENTS[id].light).toMatch(hex);
    }
  });
});
