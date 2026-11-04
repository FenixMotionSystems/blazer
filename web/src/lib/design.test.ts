import { describe, test, expect } from 'bun:test';
import { ACCENTS, ACCENT_IDS, DEFAULT_DESIGN, accentFor, fontStepCss, parseDesign } from './design';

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
      fontStep: 0,
    });
  });

  test('sin fontStep guardado el tamaño de letra es el de siempre', () => {
    expect(parseDesign('{"accent":"blue"}').fontStep).toBe(0);
  });

  test('fontStep admite enteros dentro del rango y descarta el resto', () => {
    expect(parseDesign('{"fontStep":1}').fontStep).toBe(1);
    expect(parseDesign('{"fontStep":-2}').fontStep).toBe(-2);
    expect(parseDesign('{"fontStep":4}').fontStep).toBe(4);
    for (const bad of ['5', '-3', '1.5', '"2"', 'null', 'true']) {
      expect(parseDesign(`{"fontStep":${bad}}`).fontStep).toBe(0);
    }
  });
});

describe('fontStepCss', () => {
  test('is px so it can be added to any px size', () => {
    expect(fontStepCss({ ...DEFAULT_DESIGN, fontStep: 0 })).toBe('0px');
    expect(fontStepCss({ ...DEFAULT_DESIGN, fontStep: 3 })).toBe('3px');
    expect(fontStepCss({ ...DEFAULT_DESIGN, fontStep: -1 })).toBe('-1px');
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
