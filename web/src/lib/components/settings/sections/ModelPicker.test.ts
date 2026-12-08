// El selector de un trabajo de Ajustes → Routing, montado de verdad.
//
// El tipo del modelo decide dónde se ofrece (08-12): el título, la decisión y
// el oráculo quieren un modelo que charle, el oído uno que transcriba. Este
// selector es el mismo para todos, así que lo que se prueba aquí es que `kind`
// no es decorativo: la lista se cruza con `modelTypes` del servidor y
// «Mostrar todos» es la salida cuando el tipo resuelto no es el que la persona
// sabe.

import { test, expect, describe, beforeEach } from 'bun:test';
import { mount, flushSync, stubFetch, target } from '$lib/testing/svelte-client';
import ModelPicker from './ModelPicker.svelte';
import { conn } from '$lib/stores/connection.svelte';
import { app } from '$lib/stores/app.svelte';
import type { BackendState } from '$lib/types';

const MODELS = ['openai/gpt-5.4', 'openai/whisper-large-v3', 'mistral-embed'];

/** Ids que no delatan nada: solo el tipo del servidor puede clasificarlos. */
const PLAIN = ['acme/fast', 'acme/ear-hop'];

/** La última opción de la lista: escribir un id a mano (`copy.custom`). */
const CUSTOM_LABEL = 'Manual…';

const TYPES: Record<string, string> = {
  'openai/gpt-5.4': 'chat',
  'openai/whisper-large-v3': 'transcription',
  'mistral-embed': 'embedding',
};

/** El servidor ya resolvió el tipo de cada modelo; aquí llega tal cual. */
function openrouter(models: string[], modelTypes: Record<string, string>): BackendState {
  return {
    activeProviderId: 'openrouter',
    activeProviderLabel: 'OpenRouter',
    activeProviderKind: 'openai_compat',
    activeModel: models[0],
    providers: [
      {
        id: 'openrouter',
        label: 'OpenRouter',
        provider: 'openai_compat',
        source: 'cloud',
        baseUrl: 'https://openrouter.test/api/v1',
        configured: true,
        chatSelectable: true,
        activeModel: models[0],
        models,
        modelTypes,
      },
    ],
  } as unknown as BackendState;
}

interface PickerProps {
  kind?: 'chat' | 'transcription';
  models?: string[];
  modelTypes?: Record<string, string>;
}

function openPicker(props: PickerProps = {}): void {
  const models = props.models ?? MODELS;
  conn.config.mode = 'server';
  conn.backend = openrouter(models, props.modelTypes ?? TYPES);
  app.locale = 'es';
  const host = target();
  mount(ModelPicker, {
    target: host,
    props: {
      provider: 'openrouter',
      workload: 'title',
      ...(props.kind ? { kind: props.kind } : {}),
      value: models[0],
      candidateModels: models.map((id) => ({ id })),
    },
  });
  flushSync();
}

/** Lo que la lista ofrece ahora mismo, abriéndola como lo haría una persona. */
function offered(): string[] {
  const trigger = document.querySelector('.dropdown-trigger') as HTMLElement | null;
  trigger?.click();
  flushSync();
  return Array.from(document.querySelectorAll('.dropdown-option')).map(
    (option) => option.textContent?.trim() ?? '',
  );
}

function showAllButton(): HTMLElement | null {
  return document.querySelector('.mp-show-all') as HTMLElement | null;
}

describe('el selector de un trabajo ofrece el tipo que le toca', () => {
  beforeEach(() => {
    stubFetch();
  });

  test('el título solo ve los de chat, y «Mostrar todos» dice cuántos esconde', () => {
    openPicker();
    expect(offered()).toEqual(['openai/gpt-5.4', CUSTOM_LABEL]);
    expect(showAllButton()?.textContent).toContain('Mostrar todos');
    expect(showAllButton()?.textContent).toContain('2');
  });

  test('«Mostrar todos» devuelve el catálogo entero, sin borrar nada', () => {
    openPicker();
    showAllButton()?.click();
    flushSync();
    expect(offered()).toEqual([...MODELS, CUSTOM_LABEL]);
  });

  test('el oído solo ve lo que el servidor dice que transcribe', () => {
    openPicker({ kind: 'transcription' });
    expect(offered()).toEqual(['openai/whisper-large-v3', CUSTOM_LABEL]);
  });

  test('el tipo del servidor decide aunque el id no delate nada', () => {
    // Ni `fast` ni `ear-hop` dicen qué son: manda `modelTypes`.
    openPicker({
      models: PLAIN,
      modelTypes: { 'acme/fast': 'chat', 'acme/ear-hop': 'transcription' },
    });
    expect(offered()).toEqual(['acme/fast', CUSTOM_LABEL]);
    showAllButton()?.click();
    flushSync();
    expect(offered()).toEqual([...PLAIN, CUSTOM_LABEL]);
  });

  test('sin nada escondido no hay botón que enseñar', () => {
    openPicker({
      models: PLAIN,
      modelTypes: { 'acme/fast': 'chat', 'acme/ear-hop': 'chat' },
    });
    expect(offered()).toEqual([...PLAIN, CUSTOM_LABEL]);
    expect(showAllButton()).toBeNull();
  });
});
