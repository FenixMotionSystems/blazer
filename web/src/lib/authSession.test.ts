// Renovar mientras se usa, y salir de verdad.
//
// 19.4: el token se renovaba solo al cargar la página, así que una pestaña
// abierta siete días te echaba a la calle con la pestaña delante. 19.3: cerrar
// sesión borraba el token del navegador y nada más; copiado en otro sitio seguía
// valiendo.

import { test, expect, describe } from 'bun:test';
import {
  RENEW_IDLE_MS,
  renewalDue,
  renewSession,
  revokeSession,
} from './authSession';

describe('renovar el token mientras se usa la web', () => {
  test('con la pestaña a la vista y uso reciente, toca renovar', () => {
    const now = 1_000_000;
    expect(
      renewalDue({ visible: true, hasToken: true, lastActivity: now - 60_000, now }),
    ).toBe(true);
  });

  test('una pestaña en segundo plano no es alguien usando Blazer', () => {
    const now = 1_000_000;
    expect(
      renewalDue({ visible: false, hasToken: true, lastActivity: now, now }),
    ).toBe(false);
  });

  test('sin señales de vida en una hora, la sesión no se mantiene sola', () => {
    const now = 10_000_000;
    expect(
      renewalDue({
        visible: true,
        hasToken: true,
        lastActivity: now - RENEW_IDLE_MS - 1,
        now,
      }),
    ).toBe(false);
  });

  test('sin token no hay nada que renovar', () => {
    const now = 1_000_000;
    expect(
      renewalDue({ visible: true, hasToken: false, lastActivity: now, now }),
    ).toBe(false);
  });
});

describe('renovar contra el servidor', () => {
  test('guarda el token nuevo que contesta', async () => {
    const calls: Array<{ url: string; init: RequestInit | undefined }> = [];
    const fake = (async (url: string, init?: RequestInit) => {
      calls.push({ url, init });
      return new Response(JSON.stringify({ token: 'nuevo' }), { status: 200 });
    }) as unknown as typeof fetch;

    const answer = await renewSession('http://casa:8080', 'viejo', fake);
    expect(answer).toEqual({ token: 'nuevo', refused: false });
    expect(calls[0].url).toBe('http://casa:8080/api/auth/refresh');
    expect(calls[0].init?.method).toBe('POST');
    expect((calls[0].init?.headers as Record<string, string>).authorization).toBe('Bearer viejo');
  });

  test('un 401 dice que la sesión ya no vale', async () => {
    const fake = (async () => new Response('{}', { status: 401 })) as unknown as typeof fetch;
    expect(await renewSession('http://casa:8080', 'viejo', fake)).toEqual({
      token: null,
      refused: true,
    });
  });
});

describe('cerrar sesión de verdad', () => {
  test('dice al servidor qué token anular', async () => {
    const calls: Array<{ url: string; init: RequestInit | undefined }> = [];
    const fake = (async (url: string, init?: RequestInit) => {
      calls.push({ url, init });
      return new Response(JSON.stringify({ ok: true }), { status: 200 });
    }) as unknown as typeof fetch;

    expect(await revokeSession('http://casa:8080', 'el-token', fake)).toBe(true);
    expect(calls[0].url).toBe('http://casa:8080/api/auth/logout');
    expect(calls[0].init?.method).toBe('POST');
    expect((calls[0].init?.headers as Record<string, string>).authorization).toBe(
      'Bearer el-token',
    );
  });

  test('si la red falla, la pestaña se va igual', async () => {
    const fake = (async () => {
      throw new Error('sin red');
    }) as unknown as typeof fetch;
    expect(await revokeSession('http://casa:8080', 'el-token', fake)).toBe(false);
  });
});
