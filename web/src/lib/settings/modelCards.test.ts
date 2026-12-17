// Lote 239: the cards of a model, as the settings form reads and writes them.

import { describe, expect, test } from 'bun:test';
import type { BackendProvider } from '$lib/types';
import {
  baseModelOptions,
  cardName,
  cardRequest,
  cardRows,
  emptyCardForm,
  formFromCard,
  loraRows,
} from './modelCards';

const provider = (over: Partial<BackendProvider> = {}): BackendProvider =>
  ({
    id: 'local',
    label: 'Casa',
    source: 'local',
    models: ['qwen4', 'qwen4+oido', 'qwen4+lora'],
    modelVariants: {
      'qwen4+oido': { model: 'qwen4', label: 'Qwen4 (con oído)', prompt: 'Puedes oír.' },
      'qwen4+lora': {
        model: 'qwen4',
        body: { lora: [{ id: 0, scale: 0.5 }], cache_reuse: 256 },
      },
    },
    ...over,
  }) as unknown as BackendProvider;

describe('cardName', () => {
  test('is the label, and nothing for a card without one or a plain model', () => {
    expect(cardName([provider()], 'local', 'qwen4+oido')).toBe('Qwen4 (con oído)');
    expect(cardName([provider()], 'local', 'qwen4+lora')).toBeUndefined();
    expect(cardName([provider()], 'local', 'qwen4')).toBeUndefined();
    expect(cardName([provider()], 'otro', 'qwen4+oido')).toBeUndefined();
    expect(cardName(undefined, 'local', 'qwen4+oido')).toBeUndefined();
  });

  test('finds it by the model alone where nobody knows the provider', () => {
    expect(cardName([provider()], undefined, 'qwen4+oido')).toBe('Qwen4 (con oído)');
  });
});

describe('the list of cards', () => {
  test('has one row per card, with the name a person gave it', () => {
    expect(cardRows([provider(), provider({ id: 'nube', modelVariants: undefined })])).toEqual([
      { providerId: 'local', providerLabel: 'Casa', id: 'qwen4+lora', model: 'qwen4', name: 'qwen4+lora' },
      { providerId: 'local', providerLabel: 'Casa', id: 'qwen4+oido', model: 'qwen4', name: 'Qwen4 (con oído)' },
    ]);
  });

  test('a new card can only start from a model that is not one', () => {
    expect(baseModelOptions([provider({ chatModels: ['qwen4', 'qwen4+oido', 'qwen4+lora'] })])).toEqual([
      { value: 'local/qwen4', providerId: 'local', model: 'qwen4', label: 'qwen4 · Casa' },
    ]);
  });
});

describe('the LoRAs', () => {
  const loaded = [{ id: 0, name: 'tono' }, { id: 1, name: 'blazer' }];

  test('shows the loaded ones, marked as the card has them', () => {
    expect(loraRows(loaded, formFromCard('local', 'qwen4+lora', provider()).loras)).toEqual([
      { id: 0, name: 'tono', loaded: true, on: true, scale: '0.5' },
      { id: 1, name: 'blazer', loaded: true, on: false, scale: '1' },
    ]);
  });

  test('keeps one the endpoint no longer has in sight, instead of dropping it', () => {
    expect(loraRows([], [{ id: 3, scale: 1 }])).toEqual([
      { id: 3, name: 'LoRA 3', loaded: false, on: true, scale: '1' },
    ]);
  });
});

describe('what is sent', () => {
  test('a new card names its model and carries the text', () => {
    const form = { ...emptyCardForm(), providerId: 'local', model: 'qwen4', label: ' Breve ', prompt: ' Sé breve. ' };
    expect(cardRequest(form, null)).toEqual({
      ok: true,
      body: { providerId: 'local', model: 'qwen4', label: 'Breve', prompt: 'Sé breve.' },
    });
  });

  test('says nothing about the LoRAs when nobody could list them', () => {
    const form = formFromCard('local', 'qwen4+lora', provider());
    const sent = cardRequest({ ...form, label: 'X' }, null);
    expect(sent).toEqual({ ok: true, body: { providerId: 'local', id: 'qwen4+lora', model: 'qwen4', label: 'X' } });
  });

  test('sends the marked ones, and an empty list when none is', () => {
    const form = { ...formFromCard('local', 'qwen4+lora', provider()), label: 'X' };
    const rows = loraRows([{ id: 0, name: 'a' }, { id: 1, name: 'b' }], form.loras);
    const on = cardRequest(form, rows.map((row) => ({ ...row, on: true })));
    expect(on.ok && on.body.loras).toEqual([{ id: 0, scale: 0.5 }, { id: 1, scale: 1 }]);
    const off = cardRequest(form, rows.map((row) => ({ ...row, on: false })));
    expect(off.ok && off.body.loras).toEqual([]);
  });

  test('refuses a card with no name, no model or a strength that is no number', () => {
    const form = { ...emptyCardForm(), providerId: 'local', model: 'qwen4', label: 'X' };
    expect(cardRequest({ ...form, label: ' ' }, null)).toEqual({ ok: false, problem: 'name' });
    expect(cardRequest({ ...form, model: '' }, null)).toEqual({ ok: false, problem: 'model' });
    const rows = [{ id: 0, name: 'a', loaded: true, on: true, scale: 'mucho' }];
    expect(cardRequest(form, rows)).toEqual({ ok: false, problem: 'scale' });
    // Spanish decimals are what a person types here.
    const comma = cardRequest(form, [{ ...rows[0], scale: '0,8' }]);
    expect(comma.ok && comma.body.loras).toEqual([{ id: 0, scale: 0.8 }]);
  });
});
