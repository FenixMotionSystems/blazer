// Lote 239: Ajustes → Proveedores → Fichas de modelo, used as a person would.

import { beforeEach, describe, expect, test } from 'bun:test';
import { flushSync, mount, target } from '$lib/testing/svelte-client';
import ModelCardsSection from './ModelCardsSection.svelte';
import { app } from '$lib/stores/app.svelte';
import { conn } from '$lib/stores/connection.svelte';
import type { BackendState } from '$lib/types';

const backend = {
  activeProviderId: 'local',
  activeModel: 'qwen4',
  providers: [
    {
      id: 'local',
      label: 'Casa',
      provider: 'llamacpp',
      source: 'local',
      baseUrl: 'http://casa.test/v1',
      models: ['qwen4', 'qwen4+lora'],
      chatModels: ['qwen4', 'qwen4+lora'],
      modelVariants: {
        'qwen4+lora': { model: 'qwen4', label: 'Con LoRA', body: { lora: [{ id: 0, scale: 1 }] } },
      },
    },
    {
      id: 'catalogo',
      label: 'Sin poner',
      source: 'cloud',
      configured: false,
      models: ['otro-modelo'],
      chatModels: ['otro-modelo'],
    },
  ],
} as unknown as BackendState;

let sent: { url: string; body: Record<string, unknown> }[] = [];
let adapters: unknown = { known: true, adapters: [{ id: 0, name: 'tono' }, { id: 1, name: 'blazer' }] };

const settle = async () => {
  for (let i = 0; i < 6; i++) await new Promise((done) => setTimeout(done, 0));
  flushSync();
};
const button = (text: string) =>
  [...document.querySelectorAll('button')].find((b) => b.textContent?.trim() === text) as HTMLButtonElement;
const type = (selector: string, value: string) => {
  const input = document.querySelector(selector) as HTMLInputElement;
  input.value = value;
  input.dispatchEvent(new Event('input', { bubbles: true }));
};

describe('the cards of a model', () => {
  beforeEach(() => {
    sent = [];
    adapters = { known: true, adapters: [{ id: 0, name: 'tono' }, { id: 1, name: 'blazer' }] };
    globalThis.fetch = (async (url: string, init?: RequestInit) => {
      if (String(url).includes('lora-adapters')) return Response.json(adapters);
      if (String(url).includes('model-variant')) {
        sent.push({ url: String(url), body: JSON.parse(String(init?.body)) });
        return Response.json(backend);
      }
      return new Response('{}', { status: 503 });
    }) as unknown as typeof fetch;
    conn.config.mode = 'server';
    conn.config.serverUrl = 'http://localhost:8080';
    conn.backend = backend;
    app.locale = 'es';
    mount(ModelCardsSection, { target: target(), props: {} });
    flushSync();
  });

  test('lists the ones there are, with their name and their model', () => {
    const row = document.querySelector('[data-model-card="qwen4+lora"]')?.textContent ?? '';
    expect(row).toContain('Con LoRA');
    expect(row).toContain('qwen4 · Casa');
  });

  test('edits one: another name, and one more LoRA of the ones loaded', async () => {
    button('Editar').click();
    await settle();
    expect((document.querySelector('#card-name') as HTMLInputElement).value).toBe('Con LoRA');
    const second = document.querySelector('[data-lora="1"] input[type="checkbox"]') as HTMLInputElement;
    expect(second.checked).toBe(false);
    second.click();
    type('[data-lora="1"] input[type="text"]', '0,5');
    type('#card-name', 'Con dos LoRA');
    flushSync();
    button('Guardar ficha').click();
    await settle();
    expect(sent).toHaveLength(1);
    expect(sent[0].body).toEqual({
      providerId: 'local',
      id: 'qwen4+lora',
      model: 'qwen4',
      label: 'Con dos LoRA',
      loras: [{ id: 0, scale: 1 }, { id: 1, scale: 0.5 }],
    });
    expect(document.body.textContent).toContain('Ficha guardada.');
    expect(document.querySelector('#card-name')).toBeNull();
  });

  test('a model server that says nothing leaves the LoRAs alone', async () => {
    adapters = { known: false, adapters: [] };
    button('Editar').click();
    await settle();
    expect(document.body.textContent).toContain('no dice qué LoRA tiene');
    button('Guardar ficha').click();
    await settle();
    expect(sent[0].body).not.toHaveProperty('loras');
  });

  // The server also sends the ~200 providers of the catalogue nobody set up.
  test('a new one only offers models of the providers that are set up', async () => {
    button('Nueva ficha').click();
    await settle();
    (document.querySelector('.cards-form .field button') as HTMLButtonElement).click();
    await settle();
    const options = [...document.querySelectorAll('[role="option"]')].map((o) => o.textContent?.trim());
    expect(options).toHaveLength(1);
    expect(options[0]).toContain('qwen4 · Casa');
  });

  test('a new one without a name or a model is not sent, and says why', async () => {
    button('Nueva ficha').click();
    await settle();
    button('Guardar ficha').click();
    await settle();
    expect(sent).toHaveLength(0);
    expect(document.body.textContent).toContain('Elige el modelo de la ficha.');
  });
});
