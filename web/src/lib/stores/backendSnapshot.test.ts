// Lo que el selector de modelos pinta sale de `conn.backend`, la foto que da
// `GET /api/backend`. Guardar los datos de un modelo tiene que volver a pedir
// la foto — y pedirla al servidor, no al proveedor: la lista de modelos no ha
// cambiado, los datos de uno sí (Ember, 08-12: la tarjeta decía audio, vídeo,
// herramientas y razonamiento «sí» y el selector solo pintaba el ojo).

import { beforeEach, describe, expect, test } from 'bun:test';
import { stubFetch } from '$lib/testing/svelte-client';
import { conn, fetchBackendState } from '$lib/stores/connection.svelte';

const MODEL = 'meta/muse-ember-1.1:free';

beforeEach(() => {
  stubFetch();
  localStorage.clear();
  conn.config.mode = 'server';
  conn.config.serverUrl = 'http://localhost:8080';
  conn.backend = null;
});

describe('la foto que lee el selector', () => {
  test('volver a pedirla trae las capacidades que se acaban de guardar', async () => {
    let asked = '';
    globalThis.fetch = (async (input: RequestInfo | URL) => {
      asked = String(input);
      const body = {
        activeProviderId: 'openrouter',
        providers: [
          {
            id: 'openrouter',
            label: 'OpenRouter',
            models: [MODEL],
            activeModel: MODEL,
            modelCapabilities: {
              [MODEL]: ['vision', 'audio', 'video', 'tools', 'reasoning'],
            },
          },
        ],
      };
      return new Response(JSON.stringify(body), { status: 200 });
    }) as unknown as typeof fetch;

    await fetchBackendState();

    expect(asked).toContain('/api/backend');
    expect(conn.backend?.providers[0]?.modelCapabilities?.[MODEL]).toEqual([
      'vision',
      'audio',
      'video',
      'tools',
      'reasoning',
    ]);
  });
});
