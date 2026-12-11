// Ajustes → Personal → Personalización, montada de verdad (lote 156).
//
// Las funciones puras tienen su prueba (`$lib/personalization.test.ts`); esta
// comprueba lo otro: que la sección pinta lo que el servidor tiene, que guardar
// manda el bloque entero —con los ejes sin opinión fuera— y que dice que se
// aplica desde el turno siguiente, que es lo que la persona necesita saber para
// no ir a reiniciar nada.

import { test, expect, describe, beforeEach } from 'bun:test';
import { mount, flushSync, target } from '$lib/testing/svelte-client';
import PersonalizationSection from './PersonalizationSection.svelte';
import { app } from '$lib/stores/app.svelte';
import { settingsData } from '$lib/stores/settingsData.svelte';
import { emptyPersonalization, parsePersonalization } from '$lib/personalization';

const STORE = {
  personalization: {
    instructions: 'Responde siempre en español.',
    nickname: 'Alex',
    occupation: '',
    about: '',
    tone: { warmth: 'more', emoji: 'less', enthusiasm: 'default', structure: 'default' },
  },
  file: '/home/user/.blazer/personalization.json',
};

let bodies: string[] = [];

/** One server: the GET answers the store, the POST echoes what it was sent. */
function serve(): void {
  bodies = [];
  globalThis.fetch = (async (_url: unknown, init?: RequestInit) => {
    if (init?.method === 'POST') {
      bodies.push(String(init.body ?? ''));
      const sent = JSON.parse(String(init.body ?? '{}'));
      // The real server answers with the block it saved, plus the file.
      const answer = parsePersonalization({ personalization: sent.personalization, file: STORE.file });
      return new Response(JSON.stringify({ personalization: answer.personalization, file: STORE.file }), {
        status: 200,
        headers: { 'content-type': 'application/json' },
      });
    }
    return new Response(JSON.stringify(STORE), {
      status: 200,
      headers: { 'content-type': 'application/json' },
    });
  }) as unknown as typeof fetch;
}

/** Lets the section's own `onMount(fetchPersonalization)` settle: the fetch
 *  lands a few microtasks and a macrotask later than the mount. */
async function settle(): Promise<void> {
  flushSync();
  await new Promise((resolve) => setTimeout(resolve, 0));
  flushSync();
  await new Promise((resolve) => setTimeout(resolve, 0));
  flushSync();
}

describe('la sección de Personalización', () => {
  beforeEach(() => {
    app.locale = 'es';
    settingsData.personalization = emptyPersonalization();
    settingsData.personalizationFetched = false;
    settingsData.personalizationBusy = false;
    settingsData.personalizationError = null;
    settingsData.personalizationSaved = false;
    settingsData.personalizationFile = null;
    serve();
  });

  test('pinta lo que el servidor guarda y los cuatro ejes', async () => {
    mount(PersonalizationSection, { target: target(), props: {} });
    await settle();
    const html = document.body.innerHTML;
    expect(html).toContain('Personalización');
    expect(html).toContain('Responde siempre en español.');
    expect(html).toContain('Calidez');
    expect(html).toContain('Entusiasmo');
    expect(html).toContain('Emoji');
    expect(html).toContain('Encabezados y listas');
    // El fichero que lo guarda, porque también se puede editar a mano.
    expect(html).toContain('/home/user/.blazer/personalization.json');
    // Y lo que hay que saber al guardar: cuándo se aplica.
    expect(html).toContain('siguiente turno');
  });

  test('guardar manda el bloque entero y deja fuera lo que no lleva opinión', async () => {
    mount(PersonalizationSection, { target: target(), props: {} });
    await settle();

    const save = [...document.querySelectorAll('button')].find((button) =>
      button.textContent?.includes('Guardar'),
    );
    expect(save).toBeDefined();
    save?.click();
    await settle();

    expect(bodies.length).toBe(1);
    const sent = JSON.parse(bodies[0]);
    expect(sent.personalization.instructions).toBe('Responde siempre en español.');
    expect(sent.personalization.nickname).toBe('Alex');
    // `default` es la ausencia de opinión: no viaja.
    expect(sent.personalization.tone).toEqual({ warmth: 'more', emoji: 'less' });
    expect(document.body.innerHTML).toContain('Guardado. Se aplica desde el siguiente turno.');
  });
});
