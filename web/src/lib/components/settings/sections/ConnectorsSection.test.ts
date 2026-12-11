// La pantalla de Conectores con un MCP que se llama como un conector de Blazer.
//
// `/api/connectors` manda una sola lista: los conectores propios (su `id`) y
// los servidores MCP (su `name`). Un `mcp.json` con un servidor llamado `mail`,
// `github` o `figma` producía dos filas con la misma clave y la lista se
// llevaba la app entera por delante (07-12). Las dos filas son cosas distintas
// y las dos tienen que verse.

import { test, expect, describe, beforeEach, spyOn } from 'bun:test';
import { mount, flushSync, target } from '$lib/testing/svelte-client';
import ConnectorsSection from './ConnectorsSection.svelte';
import { app } from '$lib/stores/app.svelte';

const connectors = [
  {
    kind: 'native',
    id: 'mail',
    name: 'Correo',
    description: 'Lista, busca y lee correos.',
    tools: ['mail_list'],
    enabled: true,
    origin: 'native',
    state: 'on',
    available: true,
  },
  {
    kind: 'mcp',
    name: 'mail',
    id: 'mail-mcp',
    origin: 'server',
    enabled: true,
    state: 'on',
    scope: 'server',
    asks: [],
    increases: [],
    tools: ['mail_send'],
  },
  {
    kind: 'native',
    id: 'github',
    name: 'GitHub',
    description: 'Repositorios, issues y pull requests.',
    tools: ['github_repo'],
    enabled: false,
    origin: 'native',
    state: 'off',
    available: true,
  },
];

function serve(body: unknown): void {
  globalThis.fetch = (async () =>
    new Response(JSON.stringify(body), {
      status: 200,
      headers: { 'content-type': 'application/json' },
    })) as unknown as typeof fetch;
}

/** Lets the section's own `onMount(loadConnectors)` settle: the effect runs on
 *  the first flush, its fetch lands a few microtasks later. */
async function settle(): Promise<void> {
  flushSync();
  await new Promise((resolve) => setTimeout(resolve, 0));
  flushSync();
  await new Promise((resolve) => setTimeout(resolve, 0));
  flushSync();
}

describe('la lista de Conectores', () => {
  beforeEach(() => {
    app.locale = 'es';
  });

  test('un MCP llamado como un conector propio no tumba la lista: se ven los dos', async () => {
    serve({ connectors });
    const errors = spyOn(console, 'error').mockImplementation(() => {});
    try {
      mount(ConnectorsSection, { target: target(), props: {} });
      await settle();
      const html = document.body.innerHTML;
      expect(html).not.toContain('Algo ha fallado en esta sección');
      // El conector propio y el MCP con su mismo nombre, cada uno con su fila.
      expect(html.match(/class="cx-row\b/g) ?? []).toHaveLength(3);
      expect(html).toContain('Correo');
      expect(html).toContain('mail_send');
    } finally {
      errors.mockRestore();
    }
  });

  test('un servidor MCP repetido en la respuesta se pinta una vez', async () => {
    // Dos entradas del mismo servidor no son dos servidores: el primero manda.
    const twice = [connectors[0], connectors[1], { ...connectors[1] }, connectors[2]];
    serve({ connectors: twice });
    const errors = spyOn(console, 'error').mockImplementation(() => {});
    try {
      mount(ConnectorsSection, { target: target(), props: {} });
      await settle();
      const html = document.body.innerHTML;
      expect(html.match(/class="cx-row\b/g) ?? []).toHaveLength(3);
    } finally {
      errors.mockRestore();
    }
  });
});

// Decisiones del 11-12, preguntas 26.1 y 26.4: la ficha de un conector propio
// dice dónde corre (aquí, el servidor), qué necesita allí y qué encontró — la
// clave, el fichero o las herramientas — o qué le falta.
describe('la ficha de un conector propio', () => {
  beforeEach(() => {
    app.locale = 'es';
  });

  test('dice dónde corre, qué necesita, qué encontró y qué le falta', async () => {
    serve({
      connectors: [
        { ...connectors[0], found: 'GITHUB_TOKEN' },
        { ...connectors[2], missing: 'FIGMA_TOKEN, ~/.blazer/auth.json' },
      ],
    });
    const errors = spyOn(console, 'error').mockImplementation(() => {});
    try {
      mount(ConnectorsSection, { target: target(), props: {} });
      await settle();
      const html = document.body.innerHTML;
      expect(html).toContain('Corre en el servidor');
      expect(html).toContain('Necesita:');
      expect(html).toContain('Encontró: GITHUB_TOKEN');
      expect(html).toContain('Le falta: FIGMA_TOKEN');
    } finally {
      errors.mockRestore();
    }
  });

  test('la de Figma dice que su MCP no conecta y las salidas (27.3)', async () => {
    serve({
      connectors: [
        {
          kind: 'native',
          id: 'figma',
          name: 'Figma',
          description: 'Diseños.',
          tools: ['figma_inspect'],
          enabled: true,
          origin: 'native',
          state: 'on',
          available: true,
          missing: 'FIGMA_TOKEN',
        },
      ],
    });
    const errors = spyOn(console, 'error').mockImplementation(() => {});
    try {
      mount(ConnectorsSection, { target: target(), props: {} });
      await settle();
      const html = document.body.innerHTML;
      expect(html).toContain('Su MCP hoy no conecta');
      expect(html).toContain('http://127.0.0.1:3845/mcp');
    } finally {
      errors.mockRestore();
    }
  });
});
