import { describe, test, expect } from 'bun:test';
import { effortOptions, effortLabel, reasoningModelFor, seedManualModel, storedEffort, modelRefFor, refsForMode } from './modelSelection';

const copy = {
  reasoningEffortAuto: 'Auto', reasoningEffortOff: 'Off', reasoningEffortOn: 'On',
  reasoningEffortMinimal: 'Min', reasoningEffortLow: 'Bajo', reasoningEffortMedium: 'Medio',
  reasoningEffortHigh: 'Alto', reasoningEffortXhigh: 'Muy alto', reasoningEffortMax: 'Máx',
};

describe('effortOptions', () => {
  test('desconocido: todos los niveles', () => {
    expect(effortOptions(copy, null).map((o) => o.value)).toEqual(['', 'none', 'on', 'minimal', 'low', 'medium', 'high', 'xhigh', 'max']);
  });
  test('filtra por capacidad y conserva Auto', () => {
    expect(effortOptions(copy, ['none', 'high']).map((o) => o.value)).toEqual(['', 'none', 'high']);
  });
  test('etiquetas', () => {
    expect(effortLabel(copy, null, 'xhigh')).toBe('Muy alto');
    expect(effortLabel(copy, ['low'], 'high')).toBe('Auto');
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
