import { describe, expect, test } from 'bun:test';
import {
  createModelPicker,
  IDLE_PICKER_STATE,
  REFRESH_TIMEOUT_MS,
  type ModelPickerDeps,
  type PickerState,
  type RefreshTarget,
} from './modelPicker';

const TARGET: RefreshTarget = { providerId: 'llamacpp', providerLabel: 'Llama local', mode: 'server' };

/** The sentence the modal shows when /models fails (es, i18n `modelsLoadFailed`). */
const LOAD_FAILED = 'No se pudo cargar la lista de modelos de Llama local. Puedes escribir el id a mano.';
const APPLY_FAILED = 'No se pudo aplicar el modelo. Revisa la conexión y vuelve a intentarlo.';

/** A picker wired to fakes, plus the last state it published. */
function harness(overrides: Partial<ModelPickerDeps> = {}) {
  const calls = { load: 0, apply: 0, applied: [] as Array<[string, string | null]> };
  let state: PickerState = { ...IDLE_PICKER_STATE };
  const picker = createModelPicker({
    load: async () => {
      calls.load += 1;
      return 7;
    },
    apply: async (model, providerId) => {
      calls.apply += 1;
      calls.applied.push([model, providerId]);
    },
    loadedText: (count, mode) => `${count} modelos (${mode})`,
    loadFailedText: (provider) =>
      `No se pudo cargar la lista de modelos de ${provider}. Puedes escribir el id a mano.`,
    applyFailedText: APPLY_FAILED,
    ...overrides,
    onChange: (next) => {
      state = next;
    },
  });
  return { picker, calls, state: () => state };
}

describe('refresh', () => {
  test('marca la recarga como en curso y la suelta al terminar', async () => {
    const h = harness();
    const pending = h.picker.refresh(TARGET);
    expect(h.state().refreshing).toBe(true);
    await pending;
    expect(h.state().refreshing).toBe(false);
    expect(h.state().noteKind).toBe('ok');
    expect(h.state().note).toBe('7 modelos (server)');
    expect(h.state().retry).toBe(false);
  });

  test('un fallo de /models se cuenta en una frase, nunca con la URL cruda', async () => {
    const h = harness({
      load: async () => {
        throw new Error('invalid /models response from http://192.0.2.10:11434/v1/models');
      },
    });
    await h.picker.refresh(TARGET);
    expect(h.state().noteKind).toBe('error');
    expect(h.state().note).toBe(LOAD_FAILED);
    expect(h.state().note).not.toContain('http');
    expect(h.state().retry).toBe(true);
    expect(h.state().refreshing).toBe(false);
  });

  test('una recarga que no contesta se corta por tiempo y deja el botón usable', async () => {
    const h = harness({ load: () => new Promise<number>(() => {}), timeoutMs: 5 });
    expect(REFRESH_TIMEOUT_MS).toBeGreaterThan(5000);
    await h.picker.refresh(TARGET);
    expect(h.state().refreshing).toBe(false);
    expect(h.state().noteKind).toBe('error');
    expect(h.state().note).toBe(LOAD_FAILED);
  });

  test('una recarga que contesta tarde no pinta nada si otra acción tomó el mando', async () => {
    let finishLoad: (count: number) => void = () => {};
    const h = harness({ load: () => new Promise<number>((resolve) => { finishLoad = resolve; }) });
    const pending = h.picker.refresh(TARGET);
    expect(await h.picker.apply('mistral-large-latest', 'mistral')).toBe(true);
    finishLoad(9);
    await pending;
    expect(h.state().note).toBe('');
    expect(h.state().noteKind).toBe('idle');
    expect(h.state().refreshing).toBe(false);
  });

  test('después de un corte por tiempo, el botón vuelve a servir', async () => {
    let attempt = 0;
    const h = harness({
      load: async () => {
        attempt += 1;
        if (attempt === 1) return new Promise<number>(() => {});
        return 3;
      },
      timeoutMs: 5,
    });
    await h.picker.refresh(TARGET);
    expect(h.state().noteKind).toBe('error');
    await h.picker.refresh(TARGET);
    expect(h.state().refreshing).toBe(false);
    expect(h.state().noteKind).toBe('ok');
    expect(h.state().note).toBe('3 modelos (server)');
    expect(h.state().retry).toBe(false);
  });
});

describe('apply', () => {
  test('aplicar no recarga la lista: aplica, cierra y ya', async () => {
    const h = harness();
    expect(await h.picker.apply(' mistral-large-latest ', 'mistral')).toBe(true);
    expect(h.calls.apply).toBe(1);
    expect(h.calls.applied).toEqual([['mistral-large-latest', 'mistral']]);
    expect(h.calls.load).toBe(0);
    expect(h.state().applying).toBe(false);
    expect(h.state().refreshing).toBe(false);
    expect(h.state().note).toBe('');
  });

  test('aplicar funciona aunque la lista se esté recargando', async () => {
    let finishLoad: (count: number) => void = () => {};
    const h = harness({ load: () => new Promise<number>((resolve) => { finishLoad = resolve; }) });
    const refreshing = h.picker.refresh(TARGET);
    expect(h.state().refreshing).toBe(true);
    expect(await h.picker.apply('codestral-latest', 'mistral')).toBe(true);
    finishLoad(20);
    await refreshing;
    // Ni un «Refrescando…» clavado ni una nota ajena encima de la aplicación.
    expect(h.state().refreshing).toBe(false);
    expect(h.state().applying).toBe(false);
    expect(h.state().note).toBe('');
  });

  test('un modelo vacío no llega a aplicarse', async () => {
    const h = harness();
    expect(await h.picker.apply('   ', 'mistral')).toBe(false);
    expect(h.calls.apply).toBe(0);
  });

  test('un fallo al aplicar también es una frase', async () => {
    const h = harness({
      apply: async () => {
        throw new Error('HTTP 500 from http://192.0.2.10:11434/v1/chat/completions');
      },
    });
    expect(await h.picker.apply('m', 'p')).toBe(false);
    expect(h.state().noteKind).toBe('error');
    expect(h.state().note).toBe(APPLY_FAILED);
    expect(h.state().applying).toBe(false);
  });
});

describe('las dos prisas a la vez', () => {
  test('aplicar no enciende el «Refrescando…» del botón vecino', async () => {
    let finishApply: () => void = () => {};
    const h = harness({ apply: () => new Promise<void>((resolve) => { finishApply = resolve; }) });
    const applying = h.picker.apply('m', 'p');
    expect(h.state().applying).toBe(true);
    expect(h.state().refreshing).toBe(false);
    finishApply();
    await applying;
    expect(h.state().applying).toBe(false);
  });

  test('reset cierra la nota y ninguna recarga en vuelo la reabre', async () => {
    let finishLoad: (count: number) => void = () => {};
    const h = harness({ load: () => new Promise<number>((resolve) => { finishLoad = resolve; }) });
    const pending = h.picker.refresh(TARGET);
    h.picker.reset();
    finishLoad(4);
    await pending;
    expect(h.state()).toEqual({ ...IDLE_PICKER_STATE });
  });
});
