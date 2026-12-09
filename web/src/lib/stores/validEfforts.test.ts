// Qué niveles de esfuerzo dice el servidor que acepta un modelo.
//
// Una respuesta vacía es una respuesta: nadie describe niveles para ese modelo,
// y el selector se queda con «Auto». Antes la web la cambiaba por una lista
// escrita a mano (`none/low/medium/high`), así que un modelo que ni el catálogo
// ni el endpoint describen enseñaba Bajo/Medio/Alto inventados (08-12).

import { beforeEach, describe, expect, test } from 'bun:test';
import { stubFetch } from '$lib/testing/svelte-client';
import { conn, fetchValidEfforts } from '$lib/stores/connection.svelte';

function answer(body: unknown, status = 200) {
  globalThis.fetch = (async () =>
    new Response(JSON.stringify(body), { status })) as unknown as typeof fetch;
}

beforeEach(() => {
  stubFetch();
  conn.config.mode = 'server';
  conn.config.serverUrl = 'http://localhost:8080';
});

describe('los niveles de esfuerzo de un modelo', () => {
  test('la lista del servidor llega tal cual', async () => {
    answer({ valid: ['none', 'high', 'max'] });
    expect(await fetchValidEfforts('deepseek', 'deepseek-v4-pro')).toEqual(['none', 'high', 'max']);
  });

  test('una lista vacía no se rellena con niveles inventados', async () => {
    answer({ valid: [] });
    expect(await fetchValidEfforts('opencode-go', 'glm-5.2')).toEqual([]);
  });

  test('si no hay respuesta, no se inventa nada: queda por saber', async () => {
    answer({ error: 'boom' }, 500);
    expect(await fetchValidEfforts('opencode-go', 'glm-5.2')).toBeNull();
  });
});
