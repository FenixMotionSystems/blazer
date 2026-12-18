// La tarjeta de imagen montada (lote 165): que la nebulosa viva fuera de la
// fila de la herramienta, que el medio llegue con la forma y el nombre que
// toca, y que no invente nada cuando no lo hay.
//
// El píxel no se prueba aquí (happy-dom no pinta): la nube está en
// `$lib/nebula.test.ts` y las rutas en `$lib/generatedMedia.test.ts`.

import { afterEach, beforeEach, describe, expect, test } from 'bun:test';
import { flushSync, mount, stubFetch, target, unmount } from '$lib/testing/svelte-client';
import { app } from '$lib/stores/app.svelte';
import { conn } from '$lib/stores/connection.svelte';
import { liveMedia, resetLiveMedia } from '$lib/testing/liveMediaProbe.svelte';
import LiveMediaCard from '$lib/testing/LiveMediaCard.svelte';
import GeneratedMedia from './GeneratedMedia.svelte';

type Mounted = ReturnType<typeof mount> | null;
let mounted: Mounted = null;

const IMAGE_ARGS = JSON.stringify({
  model: 'muse',
  prompt: 'a phoenix over the harbour at dawn',
  output_path: 'assets/fenix.png',
  aspect_ratio: '16:9',
  quality: 'high',
});

const RECEIPT = 'Generated with muse (fal, text_to_image): 1 file.\npath: assets/fenix.png\nSaved: assets/fenix.png (1842 KB)';

function render(props: Record<string, unknown>): HTMLElement {
  const host = target();
  mounted = mount(GeneratedMedia, { target: host, props });
  flushSync();
  return host;
}

/** The same card, with props a test can move while it is mounted. */
function renderLive(props: Partial<typeof liveMedia>): HTMLElement {
  Object.assign(liveMedia, props);
  const host = target();
  mounted = mount(LiveMediaCard, { target: host });
  flushSync();
  return host;
}

describe('la tarjeta de imagen de una generación', () => {
  beforeEach(() => {
    stubFetch();
    resetLiveMedia();
    app.locale = 'es';
    app.theme = 'fenix';
    app.activeChatId = 'chat-1';
    app.modal = null;
    conn.config.apiToken = '';
  });

  afterEach(() => {
    if (mounted) unmount(mounted);
    mounted = null;
  });

  test('mientras se pinta es la nebulosa, y no hay medio todavía', () => {
    const host = render({ tool: 'generate_image', args: IMAGE_ARGS, status: 'running' });
    const card = host.querySelector('[data-media-card]');
    expect(card).not.toBeNull();
    expect(card?.getAttribute('data-media-card')).toBe('image');
    expect(card?.querySelector('[role="img"]')).not.toBeNull();
    expect(card?.querySelector('img')).toBeNull();
  });

  test('con el fichero en el resultado, la imagen se pide a la ruta del servidor', () => {
    const host = render({
      tool: 'generate_image',
      args: IMAGE_ARGS,
      output: RECEIPT,
      status: 'done',
    });
    const image = host.querySelector('img');
    expect(image).not.toBeNull();
    expect(image?.getAttribute('src')).toContain('/api/media/chat-1?path=assets%2Ffenix.png');
    // Lo que describe la imagen es el prompt que se pidió, no «imagen».
    expect(image?.getAttribute('alt')).toBe('a phoenix over the harbour at dawn');
  });

  test('un vídeo generado se pinta como vídeo, con sus controles', () => {
    const host = render({
      tool: 'generate_video',
      args: JSON.stringify({
        prompt: 'a phoenix, slow camera push',
        output_path: 'assets/fenix.mp4',
        aspect_ratio: '16:9',
      }),
      output: 'path: assets/fenix.mp4',
      status: 'done',
    });
    const card = host.querySelector('[data-media-card]');
    expect(card?.getAttribute('data-media-card')).toBe('video');
    const video = card?.querySelector('video');
    expect(video).not.toBeNull();
    expect(video?.hasAttribute('controls')).toBe(true);
    expect(video?.getAttribute('src')).toContain('/api/media/chat-1?path=assets%2Ffenix.mp4');
    expect(card?.querySelector('img')).toBeNull();
  });

  test('la caja es la proporción que pidió la llamada', () => {
    const host = render({ tool: 'generate_image', args: IMAGE_ARGS, status: 'running' });
    const card = host.querySelector('[data-media-card]') as HTMLElement;
    // `boxFor(16/9, 520, 460)`: el ancho manda hasta el tope de la tarjeta.
    expect(card.style.width).toBe('520px');
  });

  test('cuando el fichero llega con la tarjeta ya abierta, la nube se condensa en él', () => {
    const host = renderLive({ args: IMAGE_ARGS, status: 'running' });
    expect(host.querySelector('[role="img"]')).not.toBeNull();
    expect(host.querySelector('img')).toBeNull();

    // El resultado entra mientras la tarjeta está en pantalla.
    liveMedia.output = RECEIPT;
    liveMedia.status = 'done';
    flushSync();

    const stack = host.querySelector('.media-stack') as HTMLElement;
    expect(stack.className).not.toContain('revealing');
    host.querySelector('img')?.dispatchEvent(new Event('load'));
    flushSync();
    expect(stack.className).toContain('revealing');
    // La nebulosa sigue ahí encima mientras dura la condensación: es la nube
    // convirtiéndose en la imagen, no un cambio de golpe.
    expect(host.querySelector('[role="img"]')).not.toBeNull();
  });

  test('una transcripción releída abre en la imagen, sin volver a condensar', () => {
    const host = render({
      tool: 'generate_image',
      args: IMAGE_ARGS,
      output: RECEIPT,
      status: 'done',
    });
    // Nadie vio generarse esta: pintar la nube sería un progreso inventado.
    expect(host.querySelector('[role="img"]')).toBeNull();
    const stack = host.querySelector('.media-stack') as HTMLElement;
    expect(stack.className).toContain('settled');
  });

  test('un fallo del fichero no deja una nebulosa eterna', () => {
    const host = render({
      tool: 'generate_image',
      args: IMAGE_ARGS,
      output: RECEIPT,
      status: 'done',
    });
    host.querySelector('img')?.dispatchEvent(new Event('error'));
    flushSync();
    expect(host.querySelector('img')).not.toBeNull();
    // Lo dice con el nombre del fichero, no con un hueco vacío.
    expect(host.textContent).toContain('fenix.png');
    expect(host.textContent).toContain('sin vista previa');
  });

  test('una llamada que falló no tiene tarjeta', () => {
    const host = render({
      tool: 'generate_image',
      args: IMAGE_ARGS,
      output: 'Image generation failed: no key',
      status: 'error',
    });
    expect(host.querySelector('[data-media-card]')).toBeNull();
  });

  test('un resultado sin rutas no inventa una imagen', () => {
    const host = render({
      tool: 'generate_image',
      args: IMAGE_ARGS,
      output: 'Generated with muse, but nothing was saved.',
      status: 'done',
    });
    expect(host.querySelector('[data-media-card]')).toBeNull();
  });

  test('la imagen se abre en grande desde su acción, con su nombre y su URL', () => {
    const host = render({
      tool: 'generate_image',
      args: IMAGE_ARGS,
      output: RECEIPT,
      status: 'done',
    });
    const open = [...host.querySelectorAll('button')].find((b) =>
      b.textContent?.includes('Abrir en grande'),
    );
    expect(open).toBeDefined();
    open?.click();
    flushSync();
    expect(app.modal?.type).toBe('img');
    if (app.modal?.type === 'img') {
      expect(app.modal.name).toBe('fenix.png');
      expect(app.modal.url).toContain('/api/media/chat-1?path=assets%2Ffenix.png');
    }
  });

  test('un vídeo generado se abre en grande en su modal, con su reproductor', () => {
    const host = render({
      tool: 'generate_video',
      args: JSON.stringify({
        prompt: 'a phoenix, slow camera push',
        output_path: 'assets/fenix.mp4',
        aspect_ratio: '16:9',
      }),
      output: 'path: assets/fenix.mp4',
      status: 'done',
    });
    const open = [...host.querySelectorAll('button')].find((b) =>
      b.textContent?.includes('Abrir en grande'),
    );
    expect(open).toBeDefined();
    open?.click();
    flushSync();
    expect(app.modal?.type).toBe('vid');
    if (app.modal?.type === 'vid') {
      expect(app.modal.name).toBe('fenix.mp4');
      expect(app.modal.url).toContain('/api/media/chat-1?path=assets%2Ffenix.mp4');
    }
  });

  test('cada pieza generada se puede descargar con su nombre', () => {
    const image = render({
      tool: 'generate_image',
      args: IMAGE_ARGS,
      output: RECEIPT,
      status: 'done',
    });
    const imageLink = image.querySelector('a[download]');
    expect(imageLink).not.toBeNull();
    expect(imageLink?.getAttribute('download')).toBe('fenix.png');
    expect(imageLink?.getAttribute('href')).toContain('/api/media/chat-1?path=assets%2Ffenix.png');
    if (mounted) unmount(mounted);
    mounted = null;

    const video = render({
      tool: 'generate_video',
      args: JSON.stringify({ prompt: 'a phoenix', output_path: 'assets/fenix.mp4' }),
      output: 'path: assets/fenix.mp4',
      status: 'done',
    });
    const videoLink = video.querySelector('a[download]');
    expect(videoLink).not.toBeNull();
    expect(videoLink?.getAttribute('download')).toBe('fenix.mp4');
    expect(videoLink?.getAttribute('href')).toContain('/api/media/chat-1?path=assets%2Ffenix.mp4');
  });

  test('un fichero que no carga no ofrece acciones de abrir ni descargar', () => {
    const host = render({
      tool: 'generate_image',
      args: IMAGE_ARGS,
      output: RECEIPT,
      status: 'done',
    });
    host.querySelector('img')?.dispatchEvent(new Event('error'));
    flushSync();
    expect(host.querySelector('a[download]')).toBeNull();
    expect([...host.querySelectorAll('button')].some((b) => b.textContent?.includes('Abrir en grande'))).toBe(false);
  });
});
