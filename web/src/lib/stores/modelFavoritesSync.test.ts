// Los favoritos son los del servidor; el navegador es la caché.
//
// 09-12 (5.3). La estrella guardaba la lista en `localStorage` y en ningún otro
// sitio, así que el móvil y el otro PC enseñaban otra. Ahora la lista vive en el
// servidor y aquí solo se guarda lo último que este navegador vio, para pintar
// el chip antes de que el servidor conteste. Dos cosas tienen que cumplirse:
//
// - nadie pierde lo que ya tenía marcado: el primer navegador que encuentra la
//   lista vacía entrega la suya, una vez (la migración);
// - y a partir de ahí manda el servidor, incluso cuando su lista está vacía
//   porque el otro aparato la vació: la caché no resucita nada.

import { beforeEach, describe, expect, test } from 'bun:test';
import { installLocalStorage } from '$lib/testing/localStorage';
import { conn } from '$lib/stores/connection.svelte';
import { modelPrefs, syncModelFavorites } from '$lib/stores/modelFavorites.svelte';
import { FAVORITES_KEY, type ModelRef } from '$lib/modelFavorites';

const A: ModelRef = { provider: 'openrouter', model: 'ember' };
const B: ModelRef = { provider: 'local', model: 'ornith' };

let calls: string[] = [];
let bodies: unknown[] = [];
let answer: { favorites: ModelRef[]; stored: boolean };
let storage: ReturnType<typeof installLocalStorage>;

/** Un servidor que contesta lo que el caso diga. */
function serverSays(favorites: ModelRef[], stored: boolean): void {
  answer = { favorites, stored };
}

beforeEach(() => {
  calls = [];
  bodies = [];
  serverSays([], false);
  storage = installLocalStorage({ [FAVORITES_KEY]: JSON.stringify([A, B]) });
  modelPrefs.favorites = [A, B];
  globalThis.fetch = (async (input: RequestInfo | URL, init?: RequestInit) => {
    calls.push(`${init?.method ?? 'GET'} ${String(input)}`);
    if (init?.method === 'PUT') {
      bodies.push(JSON.parse(String(init.body)));
      return new Response(JSON.stringify(answer), { status: 200 });
    }
    return new Response(JSON.stringify(answer), { status: 200 });
  }) as unknown as typeof fetch;
  conn.config.mode = 'server';
  conn.config.serverUrl = 'http://localhost:8097';
  conn.status = 'connected';
});

describe('el primer navegador con una lista que el servidor no tiene', () => {
  test('se la entrega al servidor, y la sigue enseñando', async () => {
    await syncModelFavorites();
    expect(calls[0]).toBe('GET http://localhost:8097/api/model-favorites');
    expect(calls.filter((call) => call.startsWith('PUT'))).toHaveLength(1);
    expect(bodies[0]).toEqual({ favorites: [A, B] });
    expect(modelPrefs.favorites).toEqual([A, B]);
    expect(storage.data[FAVORITES_KEY]).toBe(JSON.stringify([A, B]));
  });
});

describe('cuando el servidor ya tiene la lista', () => {
  test('manda la suya: la caché se cambia por ella y no se sube nada', async () => {
    serverSays([B], true);
    await syncModelFavorites();
    expect(modelPrefs.favorites).toEqual([B]);
    expect(calls.some((call) => call.startsWith('PUT'))).toBe(false);
    expect(storage.data[FAVORITES_KEY]).toBe(JSON.stringify([B]));
  });

  test('una lista vacía guardada a propósito no se resucita desde la caché', async () => {
    serverSays([], true);
    await syncModelFavorites();
    expect(modelPrefs.favorites).toEqual([]);
    expect(calls.some((call) => call.startsWith('PUT'))).toBe(false);
  });
});

describe('un servidor que no contesta', () => {
  test('deja la caché como estaba, sin inventarse una lista', async () => {
    globalThis.fetch = (async () => {
      throw new Error('sin servidor');
    }) as unknown as typeof fetch;
    await syncModelFavorites();
    expect(modelPrefs.favorites).toEqual([A, B]);
    expect(storage.data[FAVORITES_KEY]).toBe(JSON.stringify([A, B]));
  });
});
