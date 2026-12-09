// La nebulosa montada: lo que oye un lector de pantalla, la forma que ocupa y
// que no reviente en un navegador sin lienzo.
//
// El píxel no se prueba aquí (happy-dom no pinta): la onda, los colores y las
// paradas están en `$lib/nebula.test.ts`, que es donde se pueden medir.

import { afterEach, beforeEach, describe, expect, test } from 'bun:test';
import { flushSync, mount, stubFetch, target, unmount } from '$lib/testing/svelte-client';
import { app } from '$lib/stores/app.svelte';
import Nebula from './Nebula.svelte';

type Mounted = ReturnType<typeof mount> | null;
let mounted: Mounted = null;
const originalMatchMedia = window.matchMedia;

function render(props: Record<string, unknown> = {}): HTMLElement {
  const host = target();
  mounted = mount(Nebula, { target: host, props });
  flushSync();
  return host;
}

function noReducedMotion(): void {
  window.matchMedia = ((query: string) => ({
    matches: false,
    media: query,
    onchange: null,
    addEventListener: () => {},
    removeEventListener: () => {},
    addListener: () => {},
    removeListener: () => {},
    dispatchEvent: () => false,
  })) as unknown as typeof window.matchMedia;
}

function reducedMotion(): void {
  window.matchMedia = ((query: string) => ({
    matches: query.includes('prefers-reduced-motion'),
    media: query,
    onchange: null,
    addEventListener: () => {},
    removeEventListener: () => {},
    addListener: () => {},
    removeListener: () => {},
    dispatchEvent: () => false,
  })) as unknown as typeof window.matchMedia;
}

describe('la nebulosa de la espera', () => {
  beforeEach(() => {
    stubFetch();
    noReducedMotion();
    app.locale = 'es';
    app.theme = 'fenix';
  });

  afterEach(() => {
    if (mounted) unmount(mounted);
    mounted = null;
    window.matchMedia = originalMatchMedia;
  });

  test('se anuncia como una imagen que se está generando', () => {
    const host = render({ kind: 'image' });
    const box = host.querySelector('[role="img"]');
    expect(box).not.toBeNull();
    expect(box?.getAttribute('aria-label')).toBe('Generando imagen…');
    // Lo que se pinta es decoración: el nombre ya lo lleva la caja.
    expect(box?.querySelector('canvas')?.getAttribute('aria-hidden')).toBe('true');
  });

  test('en inglés, y para vídeo y audio, dice lo que toca', () => {
    app.locale = 'en';
    expect(render({ kind: 'image' }).querySelector('[role="img"]')?.getAttribute('aria-label')).toBe(
      'Generating image…',
    );
    if (mounted) unmount(mounted);
    mounted = null;
    expect(render({ kind: 'video' }).querySelector('[role="img"]')?.getAttribute('aria-label')).toBe(
      'Generating video…',
    );
    if (mounted) unmount(mounted);
    mounted = null;
    expect(render({ kind: 'audio' }).querySelector('[role="img"]')?.getAttribute('aria-label')).toBe(
      'Generating audio…',
    );
  });

  test('ocupa la forma de la imagen pedida, no un cuadrado por defecto', () => {
    const host = render({ kind: 'image', args: { aspect_ratio: '16:9' } });
    const style = host.querySelector('[role="img"]')?.getAttribute('style') ?? '';
    // `boxFor(16/9, 360, 280)` es 360×203: el ancho manda y el alto lo sigue.
    expect(style).toContain('360px');
    expect(style).toContain('aspect-ratio: 360 / 203');
  });

  test('sin aspecto en la petición, la caja es 1:1', () => {
    const host = render({ kind: 'image', args: {} });
    const style = host.querySelector('[role="img"]')?.getAttribute('style') ?? '';
    expect(style).toContain('aspect-ratio: 280 / 280');
  });

  test('con reduced-motion se monta igual y no encadena fotogramas', async () => {
    reducedMotion();
    let asked = 0;
    const original = globalThis.requestAnimationFrame;
    globalThis.requestAnimationFrame = ((callback: FrameRequestCallback) => {
      asked += 1;
      return original(callback);
    }) as typeof requestAnimationFrame;
    try {
      const host = render({ kind: 'image' });
      expect(host.querySelector('[role="img"]')).not.toBeNull();
      // La trama quieta se pinta y ahí se acaba: dos ventanas seguidas sin un
      // fotograma nuevo es que el bucle no está corriendo.
      await new Promise((resolve) => setTimeout(resolve, 80));
      const settled = asked;
      await new Promise((resolve) => setTimeout(resolve, 80));
      expect(asked).toBe(settled);
    } finally {
      globalThis.requestAnimationFrame = original;
    }
  });

  test('un navegador sin lienzo no rompe la espera', () => {
    // happy-dom devuelve `null` en `getContext('2d')`: el mismo camino que un
    // navegador con el lienzo bloqueado.
    expect(() => render({ kind: 'image' })).not.toThrow();
  });
});
