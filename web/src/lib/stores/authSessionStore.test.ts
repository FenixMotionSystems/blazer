// El store de la sesión: lo que la pestaña hace con el token.
//
// Aquí no se prueba el servidor (eso lo hace `blazer-common` y `blazer-server`)
// sino que la pestaña se lo cuente: al salir, el token se anula; y con la
// pestaña en uso, el token se renueva antes de que caduque.

import { test, expect, describe, beforeEach, afterEach } from 'bun:test';
import { auth, logout, renewNow, startSessionRenewal, stopSessionRenewal } from './auth.svelte';
import { conn } from './connection.svelte';

function calls(): Array<{ url: string; init: RequestInit | undefined }> {
  const seen: Array<{ url: string; init: RequestInit | undefined }> = [];
  globalThis.fetch = (async (url: string, init?: RequestInit) => {
    seen.push({ url, init });
    return new Response(JSON.stringify({ ok: true }), { status: 200 });
  }) as unknown as typeof fetch;
  return seen;
}

describe('cerrar sesión', () => {
  beforeEach(() => {
    conn.config.serverUrl = 'http://casa:8080';
    conn.config.apiToken = 'el-token';
    auth.gate = 'authed';
    startSessionRenewal();
  });

  afterEach(() => {
    stopSessionRenewal();
    conn.config.apiToken = '';
  });

  test('el servidor se entera antes de que la pestaña olvide el token', async () => {
    const seen = calls();
    await logout();

    expect(seen.length).toBe(1);
    expect(seen[0].url).toBe('http://casa:8080/api/auth/logout');
    expect((seen[0].init?.headers as Record<string, string>).authorization).toBe(
      'Bearer el-token',
    );
    expect(conn.config.apiToken).toBe('');
    expect(auth.gate).toBe('login');
  });

  test('si el servidor no contesta, la pestaña sale igual', async () => {
    globalThis.fetch = (async () => {
      throw new Error('sin red');
    }) as unknown as typeof fetch;
    await logout();
    expect(conn.config.apiToken).toBe('');
    expect(auth.gate).toBe('login');
  });
});

describe('renovar mientras se usa', () => {
  beforeEach(() => {
    conn.config.serverUrl = 'http://casa:8080';
    conn.config.apiToken = 'el-token';
    auth.gate = 'authed';
  });

  afterEach(() => {
    stopSessionRenewal();
    conn.config.apiToken = '';
  });

  test('renovar deja el token nuevo en el navegador', async () => {
    const seen: Array<{ url: string; init: RequestInit | undefined }> = [];
    globalThis.fetch = (async (url: string, init?: RequestInit) => {
      seen.push({ url, init });
      return new Response(JSON.stringify({ token: 'renovado' }), { status: 200 });
    }) as unknown as typeof fetch;

    await renewNow();

    expect(seen.length).toBe(1);
    expect(seen[0].url).toBe('http://casa:8080/api/auth/refresh');
    expect(conn.config.apiToken).toBe('renovado');
  });

  test('si el servidor ya no acepta el token, la pestaña pide entrar', async () => {
    globalThis.fetch = (async () => new Response('{}', { status: 401 })) as unknown as typeof fetch;

    await renewNow();

    expect(auth.gate).toBe('login');
  });
});
