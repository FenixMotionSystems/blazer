// Lote 248, punto 2: la lista de Ajustes → Generación enseña el tipo una vez
// (agrupada en «Imagen» y «Vídeo»), no pegado al nombre de cada modelo, y cada
// tarjeta muestra nombre, id y operaciones legibles.
//
// El tipo salía en un `prov-badge` cuyas estilos viven scopeadas en
// ProvidersSection: aquí no se aplicaban y «Imagen» se pintaba en negrita
// pegada al nombre («Muse Image 2 Imagen», como en 22.png).

import { test, expect, describe, beforeEach } from 'bun:test';
import { mount, flushSync, target } from '$lib/testing/svelte-client';
import GenerationSection from './GenerationSection.svelte';
import { app } from '$lib/stores/app.svelte';
import { settingsData } from '$lib/stores/settingsData.svelte';
import type { GenerationFamily } from '$lib/generationModels';

const families: GenerationFamily[] = [
  {
    id: 'muse',
    displayName: 'Muse Image 2',
    provider: 'fal',
    kind: 'image',
    operations: ['t2i', 'edit'],
    endpoints: { t2i: 'meta/muse-image-2', edit: 'meta/muse-image-2/edit' },
  },
  {
    id: 'flare',
    displayName: 'GPT Image 2.6 Flare',
    provider: 'fal',
    kind: 'image',
    operations: ['t2i', 'edit'],
    endpoints: { t2i: 'fal/flare', edit: 'fal/flare/edit' },
  },
  {
    id: 'seedance',
    displayName: 'Seedance 2.0',
    provider: 'fal',
    kind: 'video',
    operations: ['t2v', 'i2v', 'ref'],
    endpoints: { t2v: 'fal/seedance', i2v: 'fal/seedance/i2v', ref: 'fal/seedance/ref' },
  },
];

function render(locale: 'es' | 'en'): void {
  app.locale = locale;
  settingsData.generationModels = { file: null, cacheDir: null, families, warnings: [] };
  settingsData.generationLoading = false;
  settingsData.generationFetched = true;
  settingsData.generationError = null;
  settingsData.generationBusy = false;
  mount(GenerationSection, { target: target(), props: {} });
  flushSync();
}

describe('Ajustes → Generación: la lista', () => {
  beforeEach(() => {
    settingsData.generationAddError = null;
    settingsData.generationAdded = null;
  });

  test('el tipo se enseña una vez, en cabeceras de grupo, no pegado al nombre', () => {
    render('es');
    const kinds = [...document.querySelectorAll('.gen-kind')].map((el) => el.textContent?.trim());
    expect(kinds).toEqual(['Imagen', 'Vídeo']);
    // Each card's name is exactly the display name: no type glued to it.
    const names = [...document.querySelectorAll('.prov-name')].map((el) => el.textContent?.trim());
    expect(names).toEqual(['Muse Image 2', 'GPT Image 2.6 Flare', 'Seedance 2.0']);
  });

  test('cada tarjeta muestra nombre, id y operaciones legibles', () => {
    render('es');
    const rows = [...document.querySelectorAll('.provider-row')];
    expect(rows.length).toBe(3);
    const first = rows[0].textContent ?? '';
    expect(first).toContain('Muse Image 2');
    expect(first).toContain('muse');
    const ops = [...document.querySelectorAll('.gen-ops')].map((el) => el.textContent?.trim());
    expect(ops[0]).toBe('crear imagen · editar imagen');
    expect(ops[2]).toBe('texto a vídeo · imagen a vídeo · referencias a vídeo');
  });

  test('los mismos grupos y operaciones en inglés', () => {
    render('en');
    const kinds = [...document.querySelectorAll('.gen-kind')].map((el) => el.textContent?.trim());
    expect(kinds).toEqual(['Image', 'Video']);
    const ops = [...document.querySelectorAll('.gen-ops')].map((el) => el.textContent?.trim());
    expect(ops[0]).toBe('create image · edit image');
  });
});
