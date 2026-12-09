/**
 * El modal del audio pinta el adjunto, no un prototipo.
 *
 * 08-12: `Modal.svelte` enseñaba «Recorded · 12 seconds · 22kHz mono ·
 * Transcribed», una onda dibujada a mano, un segundo reproductor falso y una
 * transcripción sobre Redis — escrita en el código y la misma para cualquier
 * fichero. Aquí se comprueba que solo se pinta lo que se sabe del adjunto.
 */

import { beforeEach, describe, expect, spyOn, test } from 'bun:test';
import { flushSync, mount, stubFetch, target } from '$lib/testing/svelte-client';
import AudioPreview from './AudioPreview.svelte';
import { app } from '$lib/stores/app.svelte';

function render(props: Record<string, unknown>): string {
  mount(AudioPreview, { target: target(), props });
  flushSync();
  return document.body.innerHTML;
}

describe('la vista previa del audio', () => {
  beforeEach(() => {
    stubFetch();
    app.locale = 'es';
  });

  test('enseña el tamaño y el tipo del adjunto, y no la duración que aún no se ha medido', () => {
    const html = render({ url: 'blob:reunion', sizeBytes: 3_800_000, mimeType: 'audio/wav' });
    expect(html).toContain('Tamaño');
    expect(html).toContain('3.6 MB');
    expect(html).toContain('audio/wav');
    // Sin `loadedmetadata` no hay duración — y no se inventa un 0:00.
    expect(html).not.toContain('Duración');
  });

  test('un adjunto del que no se sabe nada no añade filas', () => {
    const html = render({ url: 'blob:sin-datos' });
    expect(html).not.toContain('Tamaño');
    expect(html).not.toContain('Tipo');
    expect(html).not.toContain('audio-meta');
  });

  test('un solo reproductor, el del navegador', () => {
    const html = render({ url: 'blob:reunion', mimeType: 'audio/wav' });
    expect(document.querySelectorAll('audio').length).toBe(1);
    expect(document.querySelector('audio')?.getAttribute('src')).toBe('blob:reunion');
    // Nada de onda dibujada ni de botón de play de pega.
    expect(html).not.toContain('waveform');
    expect(html).not.toContain('progress-fill');
  });

  test('sin transcripción real no hay sección de transcripción', () => {
    const html = render({ url: 'blob:reunion', mimeType: 'audio/wav' });
    expect(html).not.toContain('Transcripción');
    expect(html).not.toContain('transcription');
  });

  test('con una transcripción real se pinta tal cual', () => {
    const html = render({ url: 'blob:reunion', transcript: '  hola, dos minutos  ' });
    expect(html).toContain('Transcripción');
    expect(html).toContain('hola, dos minutos');
  });

  test('los datos inventados del prototipo no aparecen por ninguna parte', () => {
    const html = render({ url: 'blob:reunion', sizeBytes: 2048, mimeType: 'audio/wav' });
    for (const invented of ['Recorded', '12 seconds', '22kHz', 'Transcribed', 'Redis']) {
      expect(html).not.toContain(invented);
    }
  });

  test('en inglés las etiquetas cambian; los valores, no', () => {
    app.locale = 'en';
    const html = render({ url: 'blob:reunion', sizeBytes: 3_800_000, mimeType: 'audio/wav' });
    expect(html).toContain('Size');
    expect(html).toContain('Type');
    expect(html).toContain('3.6 MB');
    expect(html).toContain('audio/wav');
  });
});
