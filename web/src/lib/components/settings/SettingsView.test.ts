// Ajustes, entero, con una sección que revienta.
//
// La prueba de la barrera usa una fixture; esta usa la pantalla de verdad: el
// modal de Ajustes monta la sección MCP con dos servidores del mismo nombre —la
// lista los pinta con el nombre como clave— y lo que tiene que pasar es que el
// fallo se quede en la sección, con «Reintentar», mientras la barra de
// navegación y el resto de la app siguen en pie. Sin barrera, SvelteKit pintaba
// su «500 Internal Error» y no quedaba nada (07-12).

import { test, expect, describe, beforeEach, afterEach, spyOn } from 'bun:test';
import { mount, flushSync, stubFetch, target } from '$lib/testing/svelte-client';
import SettingsView from './SettingsView.svelte';
import { app } from '$lib/stores/app.svelte';
import { conn } from '$lib/stores/connection.svelte';
import { settingsData } from '$lib/stores/settingsData.svelte';
import capsBody from './sections/__fixtures__/capabilities.json';
import diagnosticsBody from './sections/__fixtures__/diagnostics.json';
import searchKeysBody from './sections/__fixtures__/search-keys.json';

describe('Ajustes con una sección que lanza', () => {
  beforeEach(() => {
    stubFetch();
    app.locale = 'es';
    conn.config.mode = 'server';
    app.modal = { type: 'settings', section: 'mcp' } as never;
    settingsData.mcpOverview = {
      servers: [
        { name: 'mismo', display: 'on', toolCount: 1, connected: true },
        { name: 'mismo', display: 'on', toolCount: 1, connected: true },
      ],
    } as never;
    settingsData.mcpLoading = false;
    settingsData.mcpError = null;
  });

  test('el fallo se queda en la sección y la navegación sigue viva', () => {
    const logged = spyOn(console, 'error').mockImplementation(() => {});
    try {
      mount(SettingsView, { target: target(), props: {} });
      flushSync();
      const html = document.body.innerHTML;
      expect(html).toContain('Algo ha fallado en esta sección');
      expect(html).toContain('Reintentar');
      // La barra de secciones sigue ahí: se puede salir de la rota.
      expect(html).toContain('Capacidades');
      expect(html).toContain('Memoria');
      // Y el error quedó en consola, con el nombre de la sección.
      expect(logged.mock.calls.some((call) => String(call[0]).includes('mcp'))).toBe(true);
    } finally {
      logged.mockRestore();
    }
  });
});

describe('Huecos de llama-server, solo donde hay un llama-server de casa', () => {
  beforeEach(() => {
    stubFetch();
    app.locale = 'es';
    conn.config.mode = 'server';
    app.modal = { type: 'settings', section: 'providers' } as never;
  });

  function renderWith(provider: Record<string, unknown>): string {
    conn.backend = {
      providers: [
        {
          id: 'x',
          label: 'X',
          provider: 'llamacpp',
          source: 'cloud',
          baseUrl: 'https://x',
          models: [],
          apiKeyConfigured: true,
          chatSelectable: true,
          configured: true,
          ...provider,
        },
      ],
    } as never;
    mount(SettingsView, { target: target(), props: {} });
    flushSync();
    return document.body.innerHTML;
  }

  test('un llama.cpp de casa lo enseña, y uno de internet no', () => {
    expect(renderWith({ id: 'local', source: 'local' })).toContain('Huecos de llama-server');

    document.body.innerHTML = '';
    expect(renderWith({ id: 'remoto', source: 'cloud' })).not.toContain('Huecos de llama-server');
  });
});

describe('Capacidades con la respuesta real del servidor', () => {
  // Las fixtures son las respuestas de un blazer-server de verdad a
  // /api/capabilities, /api/diagnostics y /api/tools/search-keys. Antes del
  // arreglo de la liga de SecretInput (lote 249) esta pantalla caía entera en
  // «Algo ha fallado en esta sección» con exactamente estos datos.
  //
  // El estado que se presta aquí se devuelve al acabar: conn.caps con un
  // payload real cambia lo que pintan los componentes de los ficheros
  // siguientes (ConnectorsSection dibuja caps.pieces como filas).
  let saved: { caps: unknown; backend: unknown; mode: unknown; modal: unknown; locale: unknown };

  beforeEach(() => {
    saved = {
      caps: conn.caps,
      backend: conn.backend,
      mode: conn.config.mode,
      modal: app.modal,
      locale: app.locale,
    };
    app.locale = 'es';
    conn.config.mode = 'server';
    app.modal = { type: 'settings', section: 'capabilities' } as never;
    conn.caps = capsBody as never;
    conn.backend = { providers: [] } as never;
    globalThis.fetch = (async (input: RequestInfo | URL) => {
      const url = String(input);
      if (url.includes('/api/diagnostics')) {
        return new Response(JSON.stringify(diagnosticsBody), { status: 200 });
      }
      if (url.includes('/api/tools/search-keys')) {
        return new Response(JSON.stringify(searchKeysBody), { status: 200 });
      }
      return new Response('{}', { status: 503 });
    }) as unknown as typeof fetch;
  });

  afterEach(() => {
    // Unmount first: no live component may repaint against restored state.
    (globalThis as any).__blazerUnmountAll?.();
    conn.caps = saved.caps as never;
    conn.backend = saved.backend as never;
    conn.config.mode = saved.mode as never;
    app.modal = saved.modal as never;
    app.locale = saved.locale as never;
    stubFetch();
  });

  test('la sección pinta y la barrera no salta', async () => {
    const logged = spyOn(console, 'error').mockImplementation(() => {});
    try {
      mount(SettingsView, { target: target(), props: {} });
      flushSync();
      for (let i = 0; i < 10; i++) {
        await new Promise((r) => setTimeout(r, 5));
        flushSync();
      }
      const html = document.body.innerHTML;
      expect(html).not.toContain('Algo ha fallado en esta sección');
      expect(html).toContain('Capacidades del server');
      expect(html).toContain('parallel');
      expect(html).toContain('Títulos');
      expect(logged.mock.calls.length).toBe(0);
    } finally {
      logged.mockRestore();
    }
  });
});
