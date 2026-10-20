import { describe, test, expect } from 'bun:test';
import {
  parseSessionModelMap,
  rememberSessionModel,
  forgetSessionModel,
  pickSessionModelToApply,
  SESSION_MODEL_LIMIT,
  type SessionModelMap,
} from './sessionModel';

describe('parseSessionModelMap', () => {
  test('vacío, roto o no-objeto: mapa vacío', () => {
    expect(parseSessionModelMap(null)).toEqual({});
    expect(parseSessionModelMap('')).toEqual({});
    expect(parseSessionModelMap('{no json')).toEqual({});
    expect(parseSessionModelMap('[1,2]')).toEqual({});
    expect(parseSessionModelMap('"x"')).toEqual({});
  });
  test('descarta entradas inválidas y conserva las buenas', () => {
    const raw = JSON.stringify({
      a: { providerId: 'p', model: 'm' },
      b: { model: '  n ' },
      c: { providerId: 'p' },
      d: null,
      e: 'texto',
      f: { providerId: '', model: '' },
    });
    expect(parseSessionModelMap(raw)).toEqual({
      a: { providerId: 'p', model: 'm' },
      b: { model: 'n' },
    });
  });
});

describe('rememberSessionModel / forgetSessionModel', () => {
  test('guarda y sobrescribe sin mutar el mapa original', () => {
    const base: SessionModelMap = { s1: { providerId: 'p', model: 'old' } };
    const next = rememberSessionModel(base, 's1', { providerId: 'p', model: 'new' });
    expect(next).toEqual({ s1: { providerId: 'p', model: 'new' } });
    expect(base).toEqual({ s1: { providerId: 'p', model: 'old' } });
  });
  test('la sesión tocada pasa al final', () => {
    let map: SessionModelMap = {};
    map = rememberSessionModel(map, 'a', { model: 'x' });
    map = rememberSessionModel(map, 'b', { model: 'y' });
    map = rememberSessionModel(map, 'a', { model: 'z' });
    expect(Object.keys(map)).toEqual(['b', 'a']);
  });
  test('ignora id vacío, ref vacía o modelo vacío', () => {
    const base: SessionModelMap = {};
    expect(rememberSessionModel(base, '', { model: 'm' })).toBe(base);
    expect(rememberSessionModel(base, null, { model: 'm' })).toBe(base);
    expect(rememberSessionModel(base, 's', null)).toBe(base);
    expect(rememberSessionModel(base, 's', { model: '  ' })).toBe(base);
  });
  test('tope: se caen las sesiones más antiguas', () => {
    let map: SessionModelMap = {};
    for (let i = 0; i < SESSION_MODEL_LIMIT + 5; i++) map = rememberSessionModel(map, `s${i}`, { model: 'm' });
    const ids = Object.keys(map);
    expect(ids.length).toBe(SESSION_MODEL_LIMIT);
    expect(ids[0]).toBe('s5');
    expect(ids.at(-1)).toBe(`s${SESSION_MODEL_LIMIT + 4}`);
  });
  test('forget quita la sesión; si no existe devuelve el mismo mapa', () => {
    const base: SessionModelMap = { a: { model: 'x' }, b: { model: 'y' } };
    expect(forgetSessionModel(base, 'a')).toEqual({ b: { model: 'y' } });
    expect(forgetSessionModel(base, 'zz')).toBe(base);
  });
});

describe('pickSessionModelToApply', () => {
  const server = { providerId: 'p1', model: 'ornith' };
  const cur = { providerId: 'p2', model: 'mimo' };

  test('sin recuerdo: nada', () => {
    expect(pickSessionModelToApply(undefined, cur, true, null)).toBeNull();
  });
  test('server: aplica si difiere', () => {
    expect(pickSessionModelToApply(server, cur, true, null)).toEqual(server);
    expect(pickSessionModelToApply(server, { providerId: 'p1', model: 'mimo' }, true, null)).toEqual(server);
  });
  test('server: no hace nada si ya está seleccionado', () => {
    expect(pickSessionModelToApply(server, { providerId: 'p1', model: 'ornith' }, true, null)).toBeNull();
  });
  test('server: proveedor desaparecido, nada', () => {
    expect(pickSessionModelToApply(server, cur, true, ['p2'])).toBeNull();
    expect(pickSessionModelToApply(server, cur, true, ['p1', 'p2'])).toEqual(server);
  });
  test('recuerdo de otro modo no se aplica', () => {
    expect(pickSessionModelToApply({ model: 'm' }, cur, true, null)).toBeNull();
    expect(pickSessionModelToApply(server, { model: 'mimo' }, false, null)).toBeNull();
  });
  test('directo: compara solo el modelo', () => {
    expect(pickSessionModelToApply({ model: 'm' }, { model: 'm' }, false, null)).toBeNull();
    expect(pickSessionModelToApply({ model: 'm' }, { model: 'n' }, false, null)).toEqual({ model: 'm' });
  });
});
