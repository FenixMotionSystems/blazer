import { describe, expect, test } from 'bun:test';
import {
  buildRow,
  CAPABILITY_LABELS,
  capabilityForWord,
  favoriteRows,
  filterRows,
  formatContext,
  formatPrice,
  type ModelRow,
  type ProviderModelData,
} from './modelCatalog';

const provider: ProviderModelData = {
  id: 'p1',
  label: 'Prima',
  activeModel: 'vis-1',
  visionSupported: true,
  modelContextSizes: { 'vis-1': 128000, 'big-1': 1000000 },
  modelMetadataSource: { 'big-1': 'xiaomi/mimo' },
  modelCapabilities: { 'big-1': ['tools', 'audio', 'raro'] },
  modelPricing: { 'big-1': { input: 0.15, output: 0.6 } },
};

describe('buildRow', () => {
  test('usa los datos que hay y deja vacío lo que falta', () => {
    const row = buildRow(provider, 'big-1');
    expect(row.capabilities).toEqual(['tools', 'audio']);
    expect(row.context).toBe(1000000);
    expect(row.source).toBe('xiaomi/mimo');
    expect(buildRow(provider, 'otro').source).toBe('');
    expect(buildRow(provider, 'otro').context).toBeUndefined();
  });
  test('la visión del proveedor solo se atribuye al modelo activo', () => {
    expect(buildRow(provider, 'vis-1').capabilities).toEqual(['vision']);
    expect(buildRow(provider, 'big-1').capabilities).not.toContain('vision');
  });
});

describe('filterRows', () => {
  const rows: ModelRow[] = [buildRow(provider, 'vis-1'), buildRow(provider, 'big-1'), buildRow(provider, 'otro')];
  test('sin búsqueda devuelve todo', () => {
    expect(filterRows(rows, '  ')).toHaveLength(3);
  });
  test('por nombre o id', () => {
    expect(filterRows(rows, 'BIG').map((r) => r.id)).toEqual(['big-1']);
  });
  test('por capacidad, con y sin tilde', () => {
    expect(filterRows(rows, 'visión').map((r) => r.id)).toEqual(['vis-1']);
    expect(filterRows(rows, 'vision').map((r) => r.id)).toEqual(['vis-1']);
    expect(filterRows(rows, 'herramientas').map((r) => r.id)).toEqual(['big-1']);
    expect(filterRows(rows, 'tools audio').map((r) => r.id)).toEqual(['big-1']);
  });
  test('por fuente', () => {
    expect(filterRows(rows, 'xiaomi').map((r) => r.id)).toEqual(['big-1']);
  });
  test('todas las palabras deben cumplirse', () => {
    expect(filterRows(rows, 'vision big')).toHaveLength(0);
  });
  test('capabilityForWord', () => {
    expect(capabilityForWord('Visión')).toBe('vision');
    expect(capabilityForWord('xyz')).toBeNull();
  });
});

describe('formatContext', () => {
  test('casos habituales', () => {
    expect(formatContext(128000)).toBe('128k');
    expect(formatContext(131072)).toBe('128k');
    expect(formatContext(200000)).toBe('200k');
    expect(formatContext(1000000)).toBe('1M');
    expect(formatContext(1048576)).toBe('1M');
    expect(formatContext(2000000)).toBe('2M');
    expect(formatContext(512)).toBe('512');
  });
  test('sin dato', () => {
    expect(formatContext(undefined)).toBe('—');
    expect(formatContext(0)).toBe('—');
  });
});

describe('formatPrice', () => {
  test('desconocido', () => {
    expect(formatPrice(undefined)).toBe('desconocido');
    expect(formatPrice({})).toBe('desconocido');
  });
  test('entrada y salida', () => {
    expect(formatPrice({ input: 0.15, output: 0.6 })).toBe('$0.15 / $0.6');
    expect(formatPrice({ input: 3, output: 15 })).toBe('$3 / $15');
    expect(formatPrice({ input: 0, output: 0 })).toBe('$0 / $0');
    expect(formatPrice({ input: 1 })).toBe('$1 / ?');
  });
});

describe('favoriteRows', () => {
  test('junta favoritos de varios proveedores y descarta los de proveedores ausentes', () => {
    const other: ProviderModelData = { id: 'p2', label: 'Otro' };
    const rows = favoriteRows(
      [{ provider: 'p2', model: 'm' }, { provider: 'p1', model: 'big-1' }, { provider: 'zz', model: 'x' }],
      [provider, other],
    );
    expect(rows.map((r) => `${r.providerId}:${r.id}`)).toEqual(['p2:m', 'p1:big-1']);
  });
});

describe('capacidades y precio que manda el servidor', () => {
  test('el vídeo es una capacidad y el buscador la entiende', () => {
    const row = buildRow({ id: 'x', modelCapabilities: { m: ['vision', 'audio', 'video', 'tools'] } }, 'm');
    expect(row.capabilities).toEqual(['vision', 'audio', 'video', 'tools']);
    expect(CAPABILITY_LABELS.video).toBe('Vídeo');
  });
});
