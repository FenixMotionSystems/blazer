// Un fallo de una pantalla se queda en esa pantalla.
//
// 07-12: un `each_key_duplicate` en una lista mató la app entera — SvelteKit
// pintó su «500 Internal Error» y no quedó nada. La barrera que envuelve cada
// sección de Ajustes, cada modal y el panel de chat corta esa subida: la
// sección rota pinta «Algo ha fallado en esta sección · Reintentar», deja el
// error en consola y el resto sigue vivo.
//
// La fixture monta dos secciones de verdad: una sana y otra con un `{#each}`
// de claves repetidas, que es exactamente lo que lanza el error de producción.

import { test, expect, describe, beforeEach, spyOn } from 'bun:test';
import { mount, flushSync, stubFetch, target } from '$lib/testing/svelte-client';
import TwoSections from './__fixtures__/TwoSections.svelte';
import { app } from '$lib/stores/app.svelte';

function render(): void {
  mount(TwoSections, { target: target(), props: {} });
  flushSync();
}

describe('la barrera de una sección', () => {
  beforeEach(() => {
    stubFetch();
    app.locale = 'es';
  });

  test('una sección que lanza deja vivo el resto de la página', () => {
    const logged = spyOn(console, 'error').mockImplementation(() => {});
    try {
      render();
      const html = document.body.innerHTML;
      // La que revienta dice qué pasó y ofrece volver a intentarlo.
      expect(html).toContain('Algo ha fallado en esta sección');
      expect(html).toContain('Reintentar');
      // La sana sigue ahí, y el error quedó en consola con su sección.
      expect(html).toContain('viva');
      expect(logged.mock.calls.some((call) => String(call[0]).includes('rota'))).toBe(true);
    } finally {
      logged.mockRestore();
    }
  });

  test('el error de la sección no llega a la página: montar no lanza', () => {
    const logged = spyOn(console, 'error').mockImplementation(() => {});
    try {
      expect(() => render()).not.toThrow();
    } finally {
      logged.mockRestore();
    }
  });

  test('Reintentar vuelve a montar la sección, y si vuelve a fallar sigue contenida', () => {
    const logged = spyOn(console, 'error').mockImplementation(() => {});
    try {
      render();
      const retry = document.querySelector<HTMLButtonElement>('[data-section-failed="rota"] button');
      expect(retry).not.toBeNull();
      retry?.click();
      flushSync();
      expect(document.body.innerHTML).toContain('viva');
      expect(document.body.innerHTML).toContain('Algo ha fallado en esta sección');
    } finally {
      logged.mockRestore();
    }
  });

  test('el texto va en el idioma de la persona', () => {
    app.locale = 'en';
    const logged = spyOn(console, 'error').mockImplementation(() => {});
    try {
      render();
      expect(document.body.innerHTML).toContain('Something went wrong in this section');
      expect(document.body.innerHTML).toContain('Try again');
    } finally {
      logged.mockRestore();
    }
  });

  test('el aviso dice qué falló, en un detalle plegable con el mensaje', () => {
    const logged = spyOn(console, 'error').mockImplementation(() => {});
    try {
      render();
      const failed = document.querySelector('[data-section-failed="rota"]');
      expect(failed).not.toBeNull();
      const detail = failed?.querySelector('details');
      expect(detail).not.toBeNull();
      // The message itself, not just the generic sentence: without it «Algo ha
      // fallado» is all the person gets, and retrying changes nothing.
      const message = detail?.querySelector('pre')?.textContent ?? '';
      expect(message.length).toBeGreaterThan(0);
      expect(message).toContain('duplicate');
    } finally {
      logged.mockRestore();
    }
  });
});
