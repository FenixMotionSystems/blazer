// Mover una nota de memoria: General ↔ un proyecto.
//
// 09-12 (decisión Memoria 7). Ajustes → Memoria sabía abrir, editar y borrar una
// nota, y no sabía crearla ni cambiarla de sitio. Mover es guardar en el destino
// y borrar del origen, y el orden importa: al revés, un fallo a mitad deja la
// nota en ningún sitio. Aquí se fija ese orden y lo que se contesta cuando algo
// no sale.

import { beforeEach, describe, expect, test } from 'bun:test';
import { conn } from '$lib/stores/connection.svelte';
import { moveMemoryFile } from '$lib/stores/settingsData.svelte';

const ORIGIN = 'workspace';
const DEST = 'project:huerto';
const NAME = 'tomates.md';
const CONTENT = '# Tomates\nRiego por la mañana.';

/** The scope's segment in the URL: the colon of `project:<slug>` is encoded. */
const url = (scope: string, name: string) =>
  `/api/memory/${encodeURIComponent(scope)}/${encodeURIComponent(name)}`;

const ORIGIN_URL = url(ORIGIN, NAME);
const DEST_URL = url(DEST, NAME);

let calls: string[] = [];
let plan: (call: string) => Response;

function ok(body: unknown = {}): Response {
  return new Response(JSON.stringify(body), { status: 200 });
}

/** The happy path, with whatever one call is asked to do differently. */
function theServer(overrides: Record<string, Response> = {}): void {
  plan = (call: string) => {
    if (overrides[call]) return overrides[call];
    if (call === `GET ${DEST_URL}`) {
      // Nothing in the destination yet.
      return new Response('{}', { status: 404 });
    }
    if (call === 'GET /api/memory') return ok({ entries: [] });
    if (call === `GET ${ORIGIN_URL}`) return ok({ content: CONTENT });
    return ok();
  };
}

beforeEach(() => {
  calls = [];
  theServer();
  conn.config.mode = 'server';
  conn.config.serverUrl = 'http://localhost:8097';
  globalThis.fetch = (async (input: RequestInfo | URL, init?: RequestInit) => {
    const call = `${init?.method ?? 'GET'} ${String(input).replace('http://localhost:8097', '')}`;
    calls.push(call);
    return plan(call);
  }) as unknown as typeof fetch;
});

describe('mover una nota a un proyecto', () => {
  test('se guarda en el destino y luego se borra del origen', async () => {
    const outcome = await moveMemoryFile(ORIGIN, NAME, DEST);
    expect(outcome).toEqual({ ok: true });
    expect(calls).toEqual([
      `GET ${ORIGIN_URL}`,
      `GET ${DEST_URL}`,
      `PUT ${DEST_URL}`,
      'GET /api/memory',
      `DELETE ${ORIGIN_URL}`,
      'GET /api/memory',
    ]);
  });

  test('el contenido que viaja es el del origen, tal cual', async () => {
    let sent = '';
    globalThis.fetch = (async (input: RequestInfo | URL, init?: RequestInit) => {
      const call = `${init?.method ?? 'GET'} ${String(input).replace('http://localhost:8097', '')}`;
      calls.push(call);
      if (init?.method === 'PUT') {
        sent = String(init.body);
        return ok();
      }
      return plan(call);
    }) as unknown as typeof fetch;
    await moveMemoryFile(ORIGIN, NAME, DEST);
    expect(JSON.parse(sent)).toEqual({ content: CONTENT });
  });
});

describe('mover una nota cuando algo va mal', () => {
  test('si el destino ya tiene una nota con ese nombre, no se toca nada', async () => {
    theServer({ [`GET ${DEST_URL}`]: ok({ content: '# Otra nota' }) });
    const outcome = await moveMemoryFile(ORIGIN, NAME, DEST);
    expect(outcome).toEqual({ ok: false, reason: 'exists' });
    // Ni se escribió encima ni se borró el origen.
    expect(calls.some((call) => call.startsWith('PUT'))).toBe(false);
    expect(calls.some((call) => call.startsWith('DELETE'))).toBe(false);
  });

  test('si no se puede leer el origen, no se mueve nada', async () => {
    theServer({ [`GET ${ORIGIN_URL}`]: new Response('{}', { status: 404 }) });
    const outcome = await moveMemoryFile(ORIGIN, NAME, DEST);
    expect(outcome).toEqual({ ok: false, reason: 'read' });
    expect(calls.filter((call) => !call.startsWith('GET'))).toEqual([]);
  });

  test('si falla el guardado en el destino, el origen se queda como estaba', async () => {
    theServer({ [`PUT ${DEST_URL}`]: new Response('{}', { status: 500 }) });
    const outcome = await moveMemoryFile(ORIGIN, NAME, DEST);
    if (outcome.ok) throw new Error('el guardado falló y la respuesta dice que salió');
    expect(outcome.reason).toBe('write');
    expect(calls.some((call) => call.startsWith('DELETE'))).toBe(false);
  });

  test('si falla el borrado, la nota está en los dos sitios y se dice', async () => {
    theServer({ [`DELETE ${ORIGIN_URL}`]: new Response('{}', { status: 500 }) });
    const outcome = await moveMemoryFile(ORIGIN, NAME, DEST);
    if (outcome.ok) throw new Error('el borrado falló y la respuesta dice que salió');
    expect(outcome.reason).toBe('delete');
    // Lo que no puede pasar es que la nota desaparezca: se guardó, y el borrado
    // se intentó sin éxito.
    expect(calls).toContain(`PUT ${DEST_URL}`);
    expect(calls).toContain(`DELETE ${ORIGIN_URL}`);
  });

  test('si el servidor no dice si el destino está libre, no se escribe a ciegas', async () => {
    theServer({ [`GET ${DEST_URL}`]: new Response('{}', { status: 503 }) });
    const outcome = await moveMemoryFile(ORIGIN, NAME, DEST);
    expect(outcome).toEqual({ ok: false, reason: 'write' });
    expect(calls.some((call) => call.startsWith('PUT'))).toBe(false);
  });
});
