// Ajustes → Memoria: crear una nota y moverla de sitio.
//
// 09-12 (decisión Memoria 7). La pantalla sabía abrir, editar y borrar; el dueño
// decidió que también se crea («Nueva nota») y se mueve («Mover a…», General ↔ un
// proyecto). Esta prueba monta la pantalla de verdad y mira lo que sale hacia el
// servidor, que es lo que hace la diferencia entre un botón y una nota.

import { afterEach, beforeEach, describe, expect, test } from 'bun:test';
import { flushSync, mount, target, unmount } from '$lib/testing/svelte-client';
import SettingsView from './SettingsView.svelte';
import { app } from '$lib/stores/app.svelte';
import { conn } from '$lib/stores/connection.svelte';
import { settingsData } from '$lib/stores/settingsData.svelte';

const NOTE = 'tomates.md';
const CONTENT = '# Tomates\nRiego por la mañana.';

const scopeUrl = (scope: string, name: string) =>
  `/api/memory/${encodeURIComponent(scope)}/${encodeURIComponent(name)}`;

let calls: string[] = [];
let mounted: unknown = null;
let store: Map<string, string> = new Map();

function ok(body: unknown = {}): Response {
  return new Response(JSON.stringify(body), { status: 200 });
}

/** A click, then enough turns of the event loop for the awaits inside the
 *  handlers to finish (a request, then the index refresh). */
async function settle(turns = 6): Promise<void> {
  for (let i = 0; i < turns; i++) {
    await new Promise((resolve) => setTimeout(resolve, 0));
    flushSync();
  }
}

function buttonByText(text: string): HTMLButtonElement | undefined {
  return [...document.querySelectorAll<HTMLButtonElement>('button')].find(
    (button) => (button.textContent ?? '').trim() === text,
  );
}

function setValue<T extends HTMLInputElement | HTMLSelectElement>(element: T, value: string): void {
  element.value = value;
  // Bubbling on purpose: Svelte's bindings listen at the root of the component.
  element.dispatchEvent(new Event('input', { bubbles: true }));
  element.dispatchEvent(new Event('change', { bubbles: true }));
  flushSync();
}

function render(): void {
  mounted = mount(SettingsView, { target: target(), props: {} });
  flushSync();
}

beforeEach(() => {
  calls = [];
  app.locale = 'es';
  conn.config.mode = 'server';
  conn.config.serverUrl = 'http://localhost:8097';
  conn.status = 'connected';
  app.modal = { type: 'settings', section: 'memory' } as never;
  app.projects = [
    { slug: 'huerto', name: 'Huerto', hasAgent: false, agentName: null, agentCount: 0, sessions: [] },
  ] as never;
  settingsData.memoryEntries = [{ scope: 'workspace', name: NOTE, title: 'Tomates' }];
  settingsData.memoryLoading = false;
  settingsData.memoryFetched = true;
  settingsData.memoryError = null;
  // The honest mock: a tiny store that remembers what the calls did, the way
  // the server does — a note the move deletes stops being there, and the one
  // it writes starts to be.
  store = new Map<string, string>([[`workspace/${NOTE}`, CONTENT]]);
  globalThis.fetch = (async (input: RequestInfo | URL, init?: RequestInit) => {
    const call = `${init?.method ?? 'GET'} ${String(input).replace('http://localhost:8097', '')}`;
    calls.push(call);
    if (call === 'GET /api/memory') {
      return ok({
        entries: [...store.keys()].map((key) => {
          const [scope, ...name] = key.split('/');
          return { scope, name: name.join('/'), title: 'Tomates' };
        }),
      });
    }
    const note = call.match(/^(GET|PUT|DELETE) \/api\/memory\/([^/]+)\/(.+)$/);
    if (note) {
      const key = `${decodeURIComponent(note[2])}/${decodeURIComponent(note[3])}`;
      if (call.startsWith('GET')) {
        if (!store.has(key)) return new Response('{}', { status: 404 });
        return ok({ content: store.get(key) });
      }
      if (call.startsWith('PUT')) {
        // Store what was actually sent, not a constant: a save that lost part
        // of the note would look green otherwise.
        let body: { content?: unknown } = {};
        try {
          body = JSON.parse(String(init?.body ?? '{}'));
        } catch {
          // A body that is not JSON stores nothing new.
        }
        store.set(key, typeof body.content === 'string' ? body.content : CONTENT);
        return ok();
      }
      store.delete(key);
      return ok();
    }
    return new Response('{}', { status: 404 });
  }) as unknown as typeof fetch;
});

afterEach(() => {
  if (mounted) unmount(mounted as never);
  mounted = null;
  app.projects = [];
});

describe('crear una nota', () => {
  test('«Nueva nota» la crea donde se elige', async () => {
    render();
    buttonByText('Nueva nota')?.click();
    flushSync();
    const name = document.querySelector<HTMLInputElement>('input[aria-label="Nombre del fichero"]');
    expect(name).not.toBeNull();
    setValue(name!, 'cosecha.md');
    buttonByText('Crear')?.click();
    await settle();
    expect(calls).toContain(`PUT ${scopeUrl('workspace', 'cosecha.md')}`);
  });

  test('y la crea en el proyecto cuando el destino es el proyecto', async () => {
    render();
    buttonByText('Nueva nota')?.click();
    flushSync();
    // El destino se elige con un botón: «Proyecto · huerto».
    buttonByText('Proyecto · huerto')?.click();
    flushSync();
    setValue(
      document.querySelector<HTMLInputElement>('input[aria-label="Nombre del fichero"]')!,
      'cosecha.md',
    );
    buttonByText('Crear')?.click();
    await settle();
    expect(calls).toContain(`PUT ${scopeUrl('project:huerto', 'cosecha.md')}`);
  });

  test('un nombre sin .md no llega al servidor, y se dice por qué', async () => {
    render();
    buttonByText('Nueva nota')?.click();
    flushSync();
    setValue(document.querySelector<HTMLInputElement>('input[aria-label="Nombre del fichero"]')!, 'cosecha');
    buttonByText('Crear')?.click();
    await settle();
    expect(calls.some((call) => call.startsWith('PUT'))).toBe(false);
    expect(document.body.textContent).toContain('acabar en .md');
  });
});

describe('mover una nota', () => {
  test('«Mover a…» la guarda en el proyecto y la borra de la general', async () => {
    render();
    // The list opens on the scopes: General is the folder the note lives in.
    document.querySelector<HTMLButtonElement>('.mem-main')?.click();
    await settle();
    document.querySelector<HTMLButtonElement>('.mem-main')?.click();
    await settle();
    const move = document.querySelector<HTMLElement>('.mem-move-row');
    expect(move).not.toBeNull();
    const toProject = [...move!.querySelectorAll<HTMLButtonElement>('button')].find(
      (button) => (button.textContent ?? '').trim() === 'Proyecto · huerto',
    );
    expect(toProject).toBeDefined();
    toProject!.click();
    await settle(10);
    const written = calls.indexOf(`PUT ${scopeUrl('project:huerto', NOTE)}`);
    const removed = calls.indexOf(`DELETE ${scopeUrl('workspace', NOTE)}`);
    expect(written).toBeGreaterThanOrEqual(0);
    expect(removed).toBeGreaterThan(written);
    expect(document.body.textContent).toContain('Movida');
  });

  // Decisión del 13-12 (tanda A9): mover es un clic, así que el aviso trae
  // el «Deshacer» al lado; deshacer la devuelve al sitio del que salió.
  test('y el aviso trae un «Deshacer» que la devuelve a su sitio', async () => {
    render();
    document.querySelector<HTMLButtonElement>('.mem-main')?.click();
    await settle();
    document.querySelector<HTMLButtonElement>('.mem-main')?.click();
    await settle();
    const toProject = [
      ...document.querySelector<HTMLElement>('.mem-move-row')!.querySelectorAll<HTMLButtonElement>('button'),
    ].find((button) => (button.textContent ?? '').trim() === 'Proyecto · huerto')!;
    toProject.click();
    await settle(10);

    const undo = buttonByText('Deshacer');
    expect(undo).toBeDefined();
    undo!.click();
    await settle(10);

    const back = calls.indexOf(`PUT ${scopeUrl('workspace', NOTE)}`);
    const removed = calls.indexOf(`DELETE ${scopeUrl('project:huerto', NOTE)}`);
    expect(back).toBeGreaterThanOrEqual(0);
    expect(removed).toBeGreaterThan(back);
    expect(document.body.textContent).toContain('Devuelta');
    // The undo is spent: no second «Deshacer» for the undo itself.
    expect(buttonByText('Deshacer')).toBeUndefined();
  });
});

// Encargo 273: la descripción de una nota vive en la cabecera de la nota y se
// enseña en la lista. Guardar desde el panel no debe perderla.
describe('la descripción de una nota', () => {
  const DESCRIBED = '---\ndescription: "Riego y poda"\n---\n# Tomates\nRiego por la mañana.';

  test('Guardar desde el panel no la pierde', async () => {
    store.set(`workspace/${NOTE}`, DESCRIBED);
    settingsData.memoryEntries = [
      { scope: 'workspace', name: NOTE, title: 'Tomates', description: 'Riego y poda' },
    ];
    render();
    // Enter the scope, then open the note: the editor holds the whole file.
    document.querySelector<HTMLButtonElement>('.mem-main')?.click();
    await settle();
    document.querySelector<HTMLButtonElement>('.mem-main')?.click();
    await settle();
    const editor = document.querySelector<HTMLTextAreaElement>('#memory-editor');
    expect(editor?.value).toContain('description: "Riego y poda"');

    buttonByText('Guardar')?.click();
    await settle();
    expect(calls).toContain(`PUT ${scopeUrl('workspace', NOTE)}`);
    expect(store.get(`workspace/${NOTE}`)).toContain('description: "Riego y poda"');
    expect(store.get(`workspace/${NOTE}`)).toContain('Riego por la mañana.');
  });

  test('la lista enseña la descripción además del título', async () => {
    settingsData.memoryEntries = [
      { scope: 'workspace', name: NOTE, title: 'Tomates', description: 'Riego y poda' },
    ];
    render();
    document.querySelector<HTMLButtonElement>('.mem-main')?.click();
    await settle();
    expect(document.body.textContent).toContain('Tomates');
    expect(document.body.textContent).toContain('Riego y poda');
  });
});
