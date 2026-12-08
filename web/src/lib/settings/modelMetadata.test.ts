import { describe, test, expect } from 'bun:test';
import {
  autoHint,
  emptyForm,
  formFromMetadata,
  manualCount,
  MODEL_KINDS,
  overrideFromForm,
  sameAsStored,
  type MetaValue,
  type ModelMetadata,
} from './modelMetadata';

const byDefault = <T>(value: T): MetaValue<T> => ({ value, source: { kind: 'default' } });
/** No data at any layer: the server still labels the source "default". */
const none = <T>(): MetaValue<T> => ({ value: null, source: { kind: 'default' } });
const byHand = <T>(value: T): MetaValue<T> => ({ value, source: { kind: 'manual' } });
const inherited = <T>(value: T, from: string): MetaValue<T> => ({
  value,
  source: { kind: 'inherited', from },
});

function metadata(patch: Partial<ModelMetadata> = {}): ModelMetadata {
  return {
    providerId: 'qwencloud',
    model: 'qwen4-max-preview',
    kind: byDefault('chat'),
    contextSize: none(),
    outputTokens: none(),
    inputs: { image: none(), audio: none(), video: none() },
    toolCall: none(),
    reasoning: none(),
    effortValues: none(),
    cost: {
      plan: none(),
      input: none(),
      output: none(),
      cacheRead: none(),
      cacheWrite: none(),
    },
    ...patch,
  };
}

describe('formFromMetadata', () => {
  test('a model with nothing written by hand gives an all-auto form', () => {
    const meta = metadata({
      contextSize: inherited(1_000_000, 'models.dev:alibaba/qwen4-max'),
      toolCall: inherited(true, 'models.dev:alibaba/qwen4-max'),
    });
    expect(formFromMetadata(meta)).toEqual(emptyForm());
  });

  test('only the manual fields enter the form', () => {
    const meta = metadata({
      contextSize: byHand(1_000_000),
      outputTokens: inherited(32_768, 'models.dev:alibaba/qwen4-max'),
      inputs: { image: byHand(true), audio: byHand(false), video: none() },
      effortValues: byHand(['low', 'medium', 'xhigh']),
    });
    const form = formFromMetadata(meta);
    expect(form.contextSize).toBe('1000000');
    expect(form.outputTokens).toBe('');
    expect(form.image).toBe('yes');
    expect(form.audio).toBe('no');
    expect(form.video).toBe('auto');
    expect(form.effortValues).toBe('low, medium, xhigh');
  });
});

describe('overrideFromForm', () => {
  test('an untouched form is the empty override, which removes it', () => {
    expect(overrideFromForm(emptyForm())).toEqual({ override: {}, invalid: [] });
  });

  test('set fields are sent and auto fields are left out', () => {
    const form = {
      ...emptyForm(),
      contextSize: '1000000',
      outputTokens: '393216',
      image: 'yes' as const,
      video: 'no' as const,
      toolCall: 'yes' as const,
      effortValues: 'low, medium ,, xhigh',
      plan: 'yes' as const,
    };
    expect(overrideFromForm(form).override).toEqual({
      contextSize: 1_000_000,
      outputTokens: 393_216,
      inputs: { image: true, video: false },
      toolCall: true,
      effortValues: ['low', 'medium', 'xhigh'],
      plan: true,
    });
  });

  test('token counts accept the separators people type', () => {
    for (const text of ['1.000.000', '1,000,000', '1 000 000', '1_000_000']) {
      const { override, invalid } = overrideFromForm({ ...emptyForm(), contextSize: text });
      expect(invalid).toEqual([]);
      expect(override.contextSize).toBe(1_000_000);
    }
  });

  test('a token count that is not a positive whole number is flagged, not sent', () => {
    for (const text of ['0', '-5', 'mucho', '12k', '1.5e6']) {
      const { override, invalid } = overrideFromForm({ ...emptyForm(), outputTokens: text });
      expect(invalid).toEqual(['outputTokens']);
      expect(override.outputTokens).toBeUndefined();
    }
  });

  test('prices keep their decimals, with a comma or a point', () => {
    const { override, invalid } = overrideFromForm({
      ...emptyForm(),
      costInput: '0,15',
      costOutput: '0.60',
      costCacheRead: '0',
    });
    expect(invalid).toEqual([]);
    expect(override.cost).toEqual({ input: 0.15, output: 0.6, cacheRead: 0 });
  });

  test('a price that is not a number is flagged', () => {
    const { invalid } = overrideFromForm({ ...emptyForm(), costInput: '1.000,5' });
    expect(invalid).toEqual(['costInput']);
  });
});

describe('sameAsStored', () => {
  const meta = metadata({ contextSize: byHand(1_000_000), toolCall: byHand(true) });

  test('the form built from the server is not a pending change', () => {
    expect(sameAsStored(formFromMetadata(meta), meta)).toBe(true);
  });

  test('the same number typed with separators is still not a change', () => {
    const form = { ...formFromMetadata(meta), contextSize: '1.000.000' };
    expect(sameAsStored(form, meta)).toBe(true);
  });

  test('editing or clearing a field is a change', () => {
    expect(sameAsStored({ ...formFromMetadata(meta), contextSize: '200000' }, meta)).toBe(false);
    expect(sameAsStored({ ...formFromMetadata(meta), toolCall: 'auto' }, meta)).toBe(false);
  });

  test('an unusable value is never "saved"', () => {
    expect(sameAsStored({ ...formFromMetadata(meta), contextSize: 'x' }, meta)).toBe(false);
  });
});

describe('autoHint', () => {
  test('an inherited value says what it is and where it comes from', () => {
    expect(autoHint(inherited(1_000_000, 'models.dev:alibaba/qwen4-max'), 'es')).toEqual({
      value: (1_000_000).toLocaleString('es'),
      origin: 'catalogue',
      from: 'models.dev:alibaba/qwen4-max',
    });
  });

  test('a built-in default is told apart from the catalogue', () => {
    expect(autoHint(byDefault(false))).toEqual({ value: 'no', origin: 'default', from: undefined });
  });

  test('no data, an empty list and a manual value all have nothing to show', () => {
    expect(autoHint(none()).origin).toBe('none');
    expect(autoHint(byDefault([] as string[])).origin).toBe('none');
    expect(autoHint(byHand(5)).origin).toBe('none');
    expect(autoHint(undefined).origin).toBe('none');
  });
});

describe('manualCount', () => {
  test('counts each hand-written field once', () => {
    const meta = metadata({
      contextSize: byHand(1_000_000),
      inputs: { image: byHand(true), audio: none(), video: none() },
      cost: {
        plan: byHand(true),
        input: none(),
        output: none(),
        cacheRead: none(),
        cacheWrite: none(),
      },
    });
    expect(manualCount(meta)).toBe(3);
    expect(manualCount(metadata())).toBe(0);
  });
});

describe('los tipos que la mano puede escribir', () => {
  // El tipo que el servidor resuelve ya incluye «transcription» (audio dentro,
  // texto fuera), así que el formulario que lo escribe a mano tiene que poder
  // decir lo mismo: si no, una transcripción mal clasificada no se arregla.
  test('«transcription» está en la lista y se guarda tal cual', () => {
    expect(MODEL_KINDS).toContain('transcription');
    const form = { ...emptyForm(), kind: 'transcription' as const };
    expect(overrideFromForm(form).override.kind).toBe('transcription');
    const meta = metadata({ kind: byHand('transcription') });
    expect(formFromMetadata(meta).kind).toBe('transcription');
    expect(sameAsStored(form, meta)).toBe(true);
  });
});
