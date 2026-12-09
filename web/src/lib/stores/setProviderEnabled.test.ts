// The one request the switch sends (lote 163).
//
// `POST /api/backend/set-provider-enabled` answers the WHOLE backend state, the
// same shape `GET /api/backend` does, so the list renders the server's answer
// instead of guessing what changed — the other backend calls (select,
// add-provider, remove-provider) store that snapshot the same way.

import { beforeEach, describe, expect, test } from 'bun:test';
import { stubFetch } from '$lib/testing/svelte-client';
import { conn, setProviderEnabled } from '$lib/stores/connection.svelte';

const SNAPSHOT = {
  activeProviderId: 'home-box',
  activeProviderLabel: 'home-box',
  activeModel: 'qwen4-35b-a3b',
  providers: [
    {
      id: 'home-box',
      label: 'home-box',
      models: ['qwen4-35b-a3b'],
      activeModel: 'qwen4-35b-a3b',
    },
    {
      id: 'old-cloud',
      label: 'old-cloud',
      models: ['legacy-chat-9'],
      activeModel: 'legacy-chat-9',
      enabled: false,
    },
  ],
  disabledRoutes: { vision: 'old-cloud' },
};

interface Asked {
  url: string;
  method: string;
  body: unknown;
}

let asked: Asked[] = [];

beforeEach(() => {
  stubFetch();
  asked = [];
  localStorage.clear();
  conn.config.mode = 'server';
  conn.config.serverUrl = 'http://localhost:8080';
  conn.config.apiToken = undefined;
  conn.backend = null;
});

/** Every request the store makes, so the background refreshes cannot hide the one under test. */
function serve(body: unknown, status = 200): void {
  globalThis.fetch = (async (input: RequestInfo | URL, init?: RequestInit) => {
    asked.push({
      url: String(input),
      method: init?.method ?? 'GET',
      body: typeof init?.body === 'string' ? JSON.parse(init.body) : null,
    });
    return new Response(JSON.stringify(body), {
      status,
      headers: { 'content-type': 'application/json' },
    });
  }) as unknown as typeof fetch;
}

/** The switch call itself, whichever order the background refreshes land in. */
function switchCall(): Asked | undefined {
  return asked.find((call) => call.url.includes('/api/backend/set-provider-enabled'));
}

describe('setProviderEnabled', () => {
  test('POSTs the pair the contract names and keeps the snapshot it answers', async () => {
    serve(SNAPSHOT);

    await setProviderEnabled('old-cloud', false);

    // The base URL is the connection's (`effectiveServerUrl`), not this test's
    // business; the path is what the contract fixes.
    expect(switchCall()?.url.endsWith('/api/backend/set-provider-enabled')).toBe(true);
    expect(switchCall()?.method).toBe('POST');
    expect(switchCall()?.body).toEqual({ providerId: 'old-cloud', enabled: false });
    // Off, together with the route the server already moved somewhere else.
    expect(conn.backend?.providers.find((provider) => provider.id === 'old-cloud')?.enabled).toBe(
      false,
    );
    expect(conn.backend?.disabledRoutes?.vision).toBe('old-cloud');
  });

  test('turning it on asks for true', async () => {
    serve(SNAPSHOT);

    await setProviderEnabled('old-cloud', true);

    expect(switchCall()?.body).toEqual({ providerId: 'old-cloud', enabled: true });
  });

  test('an error body is thrown as its sentence, not stored as a snapshot', async () => {
    serve({ error: 'no queda ningún proveedor encendido' });

    await expect(setProviderEnabled('home-box', false)).rejects.toThrow(
      'no queda ningún proveedor encendido',
    );
    expect(conn.backend).toBeNull();
  });

  test('a server that fails does not leave a half-written backend behind', async () => {
    serve({ providers: [] }, 500);

    await expect(setProviderEnabled('home-box', false)).rejects.toThrow();
    expect(conn.backend).toBeNull();
  });
});
