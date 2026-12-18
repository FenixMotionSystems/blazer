// Capacidades con la respuesta REAL del servidor.
//
// Las fixtures de `__fixtures__/` son las respuestas que dio un blazer-server
// de verdad (la copia de `~/.local/share/blazer-oido-prueba`, usuario `prueba`)
// a `GET /api/capabilities`, `GET /api/diagnostics` y
// `GET /api/tools/search-keys`. La sección se monta con ellas tal cual: si un
// dato del servidor rompe el pintado, esta prueba lo tiene que ver.

import { test, expect, describe, beforeEach, afterEach, spyOn } from 'bun:test';
import { mount, flushSync, target, stubFetch } from '$lib/testing/svelte-client';
import CapabilitiesSection from './CapabilitiesSection.svelte';
import { app } from '$lib/stores/app.svelte';
import { conn } from '$lib/stores/connection.svelte';
import capsBody from './__fixtures__/capabilities.json';
import diagnosticsBody from './__fixtures__/diagnostics.json';
import searchKeysBody from './__fixtures__/search-keys.json';

function stubServerFetch(
  diagnostics: unknown = diagnosticsBody,
  searchKeys: unknown = searchKeysBody,
): void {
  globalThis.fetch = (async (input: RequestInfo | URL) => {
    const url = String(input);
    if (url.includes('/api/diagnostics')) {
      return new Response(JSON.stringify(diagnostics), { status: 200 });
    }
    if (url.includes('/api/tools/search-keys')) {
      return new Response(JSON.stringify(searchKeys), { status: 200 });
    }
    return new Response('{}', { status: 503 });
  }) as unknown as typeof fetch;
}

/** Lets the section's own loads (fetch + json + state write + repaint) finish. */
async function settle(): Promise<void> {
  for (let i = 0; i < 10; i++) {
    await new Promise((r) => setTimeout(r, 5));
    flushSync();
  }
}

async function render(): Promise<string> {
  mount(CapabilitiesSection, { target: target(), props: {} });
  flushSync();
  await settle();
  return document.body.innerHTML;
}

describe('Capacidades con la respuesta real del servidor', () => {
  // State this file borrows and must give back. A test that leaves conn.caps
  // holding a real server payload changes what the NEXT file's components
  // paint — ConnectorsSection draws caps.pieces as rows — and the suite starts
  // failing far away from the change that caused it.
  let saved: { caps: unknown; backend: unknown; mode: unknown; modal: unknown; locale: unknown };

  beforeEach(() => {
    saved = {
      caps: conn.caps,
      backend: conn.backend,
      mode: conn.config.mode,
      modal: app.modal,
      locale: app.locale,
    };
    stubServerFetch();
    app.locale = 'es';
    conn.config.mode = 'server';
    conn.caps = capsBody as never;
    conn.backend = { providers: [] } as never;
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

  test('la sección pinta con los datos que el servidor devuelve de verdad', async () => {
    const logged = spyOn(console, 'error').mockImplementation(() => {});
    try {
      const html = await render();
      expect(logged.mock.calls.map((c) => String(c[1] ?? c[0])).join('\n')).toBe('');
      expect(html).toContain('Capacidades');
      expect(html).toContain('qwen4-35b-a3b+oido');
      // The search chain the server listed.
      expect(html).toContain('parallel');
      expect(html).toContain('tavily');
      // The specialised routes from /api/diagnostics.
      expect(html).toContain('Rutas especializadas');
      expect(html).toContain('Títulos');
      expect(html).toContain('Sin ruta dedicada');
    } finally {
      logged.mockRestore();
    }
  });

  test('un dato raro no tumba la sección: pinta lo que puede y dice lo que omite', async () => {
    stubServerFetch(
      {
        workloads: {
          title: { status: 'ok', providerId: 'local', model: 'qwen4-35b-a3b+oido' },
          ocr: { status: 'failing', error: 42 },
          vision: 'boom',
        },
      },
      {
        providers: [
          { id: 'parallel', configured: true, tier: 'turbo', tiers: ['turbo', 'base'] },
          { configured: false, tiers: [] }, // no id: cannot be keyed or labelled
          { id: 'exa', configured: false, tiers: 'not-an-array' },
          { id: 'parallel', configured: false, tiers: [] }, // repeated id
        ],
      },
    );
    const logged = spyOn(console, 'error').mockImplementation(() => {});
    try {
      const html = await render();
      expect(logged.mock.calls.length).toBe(0);
      // What can be read is painted.
      expect(html).toContain('parallel');
      expect(html).toContain('exa');
      expect(html).toContain('Títulos');
      // What cannot, is said in words.
      expect(html).toContain('omitieron 1');
      expect(html).toContain('Dato ilegible');
      expect(html).toContain('Configurada, pero no responde');
    } finally {
      logged.mockRestore();
    }
  });
});
