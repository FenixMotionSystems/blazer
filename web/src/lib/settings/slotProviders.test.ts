// Qué proveedores enseñan el panel de «Huecos de llama-server».
//
// Los huecos (`id_slot`, `--slot-save-path`) son de llama-server de serie, no
// de nuestro fork, así que el panel solo tiene sentido donde hay un
// llama-server que sea nuestro: uno local o uno de la red de casa. Salía
// siempre en Ajustes → Proveedores con cualquier proveedor configurado
// (08-12): el filtro miraba la clase del proveedor y no dónde vive.

import { describe, expect, test } from 'bun:test';
import { slotProviderPanels } from './slotProviders';

const provider = (over: Partial<Parameters<typeof slotProviderPanels>[0][number]> = {}) => ({
  id: 'local',
  provider: 'llamacpp',
  source: 'local' as const,
  agentSlots: [] as number[],
  auxSlot: undefined as number | undefined,
  ...over,
});

describe('el panel de huecos de llama-server', () => {
  test('un llama.cpp de casa lo enseña', () => {
    expect(slotProviderPanels([provider()]).map((p) => p.id)).toEqual(['local']);
    expect(slotProviderPanels([provider({ source: 'lan' })]).map((p) => p.id)).toEqual(['local']);
  });

  test('un llama.cpp detrás de internet no lo enseña', () => {
    // La nube es de otro: sus huecos no son un ajuste de esta casa, y el panel
    // invitaba a escribir números de hueco de un servidor que no es nuestro.
    expect(slotProviderPanels([provider({ source: 'cloud' })])).toEqual([]);
  });

  test('un proveedor de nube no lo enseña aunque tenga huecos guardados', () => {
    // Datos de una vida anterior (o de otro cacharro): no se borran, pero no
    // abren un panel en esta pantalla.
    expect(
      slotProviderPanels([
        provider({ id: 'openrouter', provider: 'openrouter', source: 'cloud', agentSlots: [0, 1], auxSlot: 2 }),
      ]),
    ).toEqual([]);
  });

  test('de casa pero sin ser llama.cpp no lo enseña', () => {
    // Ollama no tiene huecos que repartir.
    expect(slotProviderPanels([provider({ provider: 'ollama', source: 'lan' })])).toEqual([]);
    // Con huecos escritos sí: hay algo que arreglar ahí.
    expect(
      slotProviderPanels([provider({ id: 'ollama', provider: 'ollama', source: 'lan', agentSlots: [0] })]).map(
        (p) => p.id,
      ),
    ).toEqual(['ollama']);
  });

  test('un id repetido es un proveedor, no dos paneles', () => {
    expect(slotProviderPanels([provider(), provider({ source: 'lan' })]).length).toBe(1);
  });
});
