import { describe, test, expect } from 'bun:test';
import {
  MAX_RECENTS,
  favoritesPlan,
  isFavorite,
  menuModels,
  parseFavoritesAnswer,
  parseModelList,
  pushRecent,
  sameModel,
  toggleFavorite,
  type ModelRef,
} from './modelFavorites';

const A: ModelRef = { provider: 'openai', model: 'gpt-a' };
const B: ModelRef = { provider: 'anthropic', model: 'claude-b' };
const C: ModelRef = { provider: 'local', model: 'c' };

describe('sameModel', () => {
  test('compara proveedor e id', () => {
    expect(sameModel(A, { ...A })).toBe(true);
    expect(sameModel(A, { provider: 'openai', model: 'other' })).toBe(false);
    expect(sameModel(A, { provider: 'other', model: 'gpt-a' })).toBe(false);
  });
});

describe('parseModelList', () => {
  test('null, undefined y cadena vacía dan lista vacía', () => {
    expect(parseModelList(null)).toEqual([]);
    expect(parseModelList(undefined)).toEqual([]);
    expect(parseModelList('')).toEqual([]);
  });

  test('JSON roto o que no es array da lista vacía', () => {
    expect(parseModelList('{not json')).toEqual([]);
    expect(parseModelList('{"provider":"x","model":"y"}')).toEqual([]);
  });

  test('descarta entradas sin provider/model string o vacíos', () => {
    const raw = JSON.stringify([
      A,
      null,
      42,
      'texto',
      { provider: 'x' },
      { provider: 1, model: 'y' },
      { provider: '', model: 'y' },
      { provider: 'x', model: '   ' },
      B,
    ]);
    expect(parseModelList(raw)).toEqual([A, B]);
  });

  test('duplicados fuera; se queda el primero', () => {
    const raw = JSON.stringify([A, B, { provider: 'openai', model: 'gpt-a', extra: true }]);
    expect(parseModelList(raw)).toEqual([A, B]);
  });
});

describe('toggleFavorite', () => {
  test('añade al final si no estaba', () => {
    const list = [A];
    const next = toggleFavorite(list, B);
    expect(next).toEqual([A, B]);
    expect(list).toEqual([A]);
  });

  test('quita si ya estaba, sin mutar la entrada', () => {
    const list = [A, B];
    const next = toggleFavorite(list, { ...A });
    expect(next).toEqual([B]);
    expect(list).toEqual([A, B]);
  });

  test('isFavorite refleja la pertenencia', () => {
    expect(isFavorite([A], A)).toBe(true);
    expect(isFavorite([A], B)).toBe(false);
  });
});

describe('pushRecent', () => {
  test('mueve al principio sin duplicar y sin mutar la entrada', () => {
    const list = [A, B, C];
    const next = pushRecent(list, { ...C });
    expect(next).toEqual([C, A, B]);
    expect(list).toEqual([A, B, C]);
  });

  test('añade al principio un modelo nuevo', () => {
    expect(pushRecent([A], B)).toEqual([B, A]);
  });

  test('recorta a MAX_RECENTS (5)', () => {
    expect(MAX_RECENTS).toBe(5);
    let list: ModelRef[] = [];
    for (let i = 0; i < 8; i++) list = pushRecent(list, { provider: 'p', model: `m${i}` });
    expect(list.length).toBe(5);
    expect(list[0]).toEqual({ provider: 'p', model: 'm7' });
    expect(list[4]).toEqual({ provider: 'p', model: 'm3' });
  });
});

describe('menuModels', () => {
  test('con favoritos muestra favoritos', () => {
    expect(menuModels([A], [B, C])).toEqual({ kind: 'favorites', items: [A] });
  });

  test('sin favoritos muestra recientes', () => {
    expect(menuModels([], [B, C])).toEqual({ kind: 'recents', items: [B, C] });
  });

  test('sin nada devuelve recientes vacíos', () => {
    expect(menuModels([], [])).toEqual({ kind: 'recents', items: [] });
  });
});

// Lote 206, decisión 5.3: los favoritos pasan al servidor y el navegador se
// queda como caché. Las dos mitades que deciden qué se hace con las dos listas
// viven aquí, lejos del fetch, para poder probarlas sin servidor.
describe('parseFavoritesAnswer', () => {
  test('lee la lista y si hay algo guardado', () => {
    expect(parseFavoritesAnswer({ favorites: [A, B], stored: true })).toEqual({
      favorites: [A, B],
      stored: true,
    });
  });

  test('descarta entradas inválidas como el resto de listas', () => {
    const answer = parseFavoritesAnswer({
      favorites: [A, { provider: '', model: 'x' }, { model: 'y' }, B, { ...A }],
      stored: true,
    });
    expect(answer?.favorites).toEqual([A, B]);
  });

  test('sin las dos mitades no se entiende: no puede pisar la caché', () => {
    expect(parseFavoritesAnswer(null)).toBeNull();
    expect(parseFavoritesAnswer({ favorites: [A] })).toBeNull();
    expect(parseFavoritesAnswer({ stored: true })).toBeNull();
    expect(parseFavoritesAnswer({ favorites: 'nada', stored: true })).toBeNull();
  });
});

describe('favoritesPlan', () => {
  test('con lista guardada, manda el servidor', () => {
    expect(favoritesPlan([A], { favorites: [B], stored: true })).toEqual({
      favorites: [B],
      upload: false,
    });
  });

  test('una lista vacía guardada a propósito borra la caché, no la resucita', () => {
    expect(favoritesPlan([A], { favorites: [], stored: true })).toEqual({
      favorites: [],
      upload: false,
    });
  });

  test('sin nada guardado, lo que el navegador recuerda se sube una vez', () => {
    expect(favoritesPlan([A, B], { favorites: [], stored: false })).toEqual({
      favorites: [A, B],
      upload: true,
    });
  });

  test('sin nada guardado y sin caché no hay nada que subir', () => {
    expect(favoritesPlan([], { favorites: [], stored: false })).toEqual({
      favorites: [],
      upload: false,
    });
  });
});
