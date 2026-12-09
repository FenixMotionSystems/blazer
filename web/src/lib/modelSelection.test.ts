import { describe, test, expect } from 'bun:test';
import { I18N } from '$lib/i18n';
import { effortOptions, effortLabel, reasoningModelFor, seedManualModel, serverEffortLadder, storedEffort, modelRefFor, refsForMode } from './modelSelection';

const copy = {
  reasoningEffortAuto: 'Auto', reasoningEffortOff: 'Off', reasoningEffortOn: 'On',
  reasoningEffortMinimal: 'Min', reasoningEffortLow: 'Bajo', reasoningEffortMedium: 'Medio',
  reasoningEffortHigh: 'Alto', reasoningEffortXhigh: 'Muy alto', reasoningEffortMax: 'Máx',
};

describe('effortOptions', () => {
  test('del modelo del que nadie dice nada, solo Auto', () => {
    // Un modelo desconocido ofrecía Bajo/Medio/Alto porque se los inventaba la
    // tabla genérica (08-12). Sin niveles escritos, en el catálogo o en
    // `/props`, lo único honesto es «Auto»: no mandar nada y dejar al
    // proveedor con su valor.
    expect(effortOptions(copy, null).map((o) => o.value)).toEqual(['']);
    expect(effortOptions(copy, []).map((o) => o.value)).toEqual(['']);
  });
  test('filtra por capacidad y conserva Auto', () => {
    expect(effortOptions(copy, ['none', 'high']).map((o) => o.value)).toEqual(['', 'none', 'high']);
  });
  test('etiquetas', () => {
    expect(effortLabel(copy, null, 'xhigh')).toBe('Muy alto');
    expect(effortLabel(copy, ['low'], 'high')).toBe('Alto');
    expect(effortLabel(copy, ['low'], 'medium')).toBe('Medio');
  });
});

/**
 * Una sola escalera: la que el servidor ya anuncia para el modelo
 * (`modelEffortValues` en `/api/backend`), que es la misma que lee la TUI. Hasta
 * el 03-12 la web preguntaba a otro endpoint y el mismo Inkling salía
 * `low/medium/high/max` en la TUI y `none/on` aquí.
 */
describe('la escalera del servidor', () => {
  const INKLING = ['none', 'minimal', 'low', 'medium', 'high', 'xhigh', 'max'];
  const provider = { modelEffortValues: { 'inkling-2-mini': INKLING } };

  test('el modelo lleva las ruedas que anuncia el servidor', () => {
    expect(serverEffortLadder(provider, 'inkling-2-mini')).toEqual(INKLING);
    expect(effortOptions(copy, serverEffortLadder(provider, 'inkling-2-mini')).map((o) => o.value))
      .toEqual(['', ...INKLING]);
  });

  test('del que no dice nada, decide el endpoint; una escalera vacía no es escalera', () => {
    expect(serverEffortLadder(provider, 'otro-modelo')).toBeNull();
    expect(serverEffortLadder(null, 'inkling-2-mini')).toBeNull();
    expect(serverEffortLadder(provider, '')).toBeNull();
    expect(serverEffortLadder({ modelEffortValues: { m: [] } }, 'm')).toBeNull();
  });

  /**
   * Las mismas palabras que pinta la TUI para cada rueda
   * (`effort-label-*` en `crates/blazer-client/locales/{es,en}`), en los dos
   * idiomas: un modelo, una escalera, nombrada igual en las dos superficies.
   */
  test('las palabras son las mismas que las de la TUI', () => {
    const ladder = serverEffortLadder(provider, 'inkling-2-mini');
    const labels = (locale: 'es' | 'en') =>
      effortOptions(I18N[locale] as never, ladder).map((o) => o.label);

    expect(labels('es')).toEqual(['Auto', 'Desactivado', 'Mínimo', 'Bajo', 'Medio', 'Alto', 'Muy alto', 'Máximo']);
    expect(labels('en')).toEqual(['Auto', 'Off', 'Minimal', 'Low', 'Medium', 'High', 'Extra high', 'Max']);
  });
});

describe('reasoningModelFor / storedEffort', () => {
  test('directo: vacío', () => expect(reasoningModelFor(false, 'x', 'y')).toBe(''));
  test('server: borrador sobre activo', () => {
    expect(reasoningModelFor(true, ' a ', 'b')).toBe('a');
    expect(reasoningModelFor(true, '', 'b')).toBe('b');
    expect(reasoningModelFor(true, '', undefined)).toBe('');
  });
  test('esfuerzo guardado', () => {
    expect(storedEffort({ m: 'high' }, 'm')).toBe('high');
    expect(storedEffort(undefined, 'm')).toBe('');
    expect(storedEffort({ m: 'high' }, '')).toBe('');
  });
});

describe('seedManualModel', () => {
  test('a provider with no model leaves the box empty', () => {
    // The box used to be seeded from the pill's text, which is the label
    // «Elige un modelo» when the provider has nothing: pressing Aplicar then
    // saved that sentence as a model id.
    expect(seedManualModel(undefined)).toBe('');
    expect(seedManualModel(null)).toBe('');
    expect(seedManualModel('   ')).toBe('');
  });
  test('the model in force, trimmed', () => {
    expect(seedManualModel(' qwen3.6-35b ')).toBe('qwen3.6-35b');
  });
});

describe('modelRefFor', () => {
  test('server necesita proveedor', () => {
    expect(modelRefFor(true, 'p', ' m ')).toEqual({ provider: 'p', model: 'm' });
    expect(modelRefFor(true, null, 'm')).toBeNull();
  });
  test('directo usa "direct"', () => expect(modelRefFor(false, null, 'm')).toEqual({ provider: 'direct', model: 'm' }));
  test('modelo vacío', () => expect(modelRefFor(false, 'p', '  ')).toBeNull());
});

describe('refsForMode', () => {
  const refs = [{ provider: 'direct', model: 'a' }, { provider: 'p', model: 'b' }];
  test('server descarta los directos', () => expect(refsForMode(true, refs)).toEqual([refs[1]]));
  test('directo solo los directos', () => expect(refsForMode(false, refs)).toEqual([refs[0]]));
});
