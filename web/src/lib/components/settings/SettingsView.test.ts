// Ajustes, entero, con una sección que revienta.
//
// La prueba de la barrera usa una fixture; esta usa la pantalla de verdad: el
// modal de Ajustes monta la sección MCP con dos servidores del mismo nombre —la
// lista los pinta con el nombre como clave— y lo que tiene que pasar es que el
// fallo se quede en la sección, con «Reintentar», mientras la barra de
// navegación y el resto de la app siguen en pie. Sin barrera, SvelteKit pintaba
// su «500 Internal Error» y no quedaba nada (07-12).

import { test, expect, describe, beforeEach, spyOn } from 'bun:test';
import { mount, flushSync, stubFetch, target } from '$lib/testing/svelte-client';
import SettingsView from './SettingsView.svelte';
import { app } from '$lib/stores/app.svelte';
import { conn } from '$lib/stores/connection.svelte';
import { settingsData } from '$lib/stores/settingsData.svelte';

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
