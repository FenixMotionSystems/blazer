import { describe, test, expect } from 'bun:test';
import {
  GENERATION_OPERATIONS,
  falIdProblem,
  parseGenerationModels,
} from './generationModels';

describe('falIdProblem', () => {
  test('a fal model id or one of its endpoints is fine', () => {
    expect(falIdProblem('microsoft/mai-image-2.7')).toBeNull();
    expect(falIdProblem('  microsoft/mai-image-2.7  ')).toBeNull();
    expect(falIdProblem('microsoft/mai-image-2.7/edit')).toBeNull();
  });

  test('an empty id is not sent to the server', () => {
    expect(falIdProblem('')).toBe('empty');
    expect(falIdProblem('   ')).toBe('empty');
  });

  test('a space means it is not an id at all', () => {
    // A pasted line often carries a newline or a space; that is trimmed, but a
    // space in the middle is a different thing: two ids, or a sentence.
    expect(falIdProblem('microsoft/mai image')).toBe('spaces');
    expect(falIdProblem('microsoft/mai-image-2.7\nexample')).toBe('spaces');
  });

  test('a fal id always has the vendor segment', () => {
    expect(falIdProblem('mai-image-2.7')).toBe('no-slash');
  });
});

describe('parseGenerationModels', () => {
  test('reads the families, the files behind them and the warnings', () => {
    const parsed = parseGenerationModels({
      file: '/home/x/.blazer/generation-models.json',
      cacheDir: '/home/x/.blazer/generation-schemas',
      families: [
        {
          id: 'microsoft/mai-image-2.7',
          displayName: 'Mai Image 2.7',
          provider: 'fal',
          kind: 'image',
          operations: ['t2i', 'edit'],
          endpoints: { t2i: 'microsoft/mai-image-2.7/text-to-image', edit: 'microsoft/mai-image-2.7/edit' },
        },
      ],
      warnings: ['familia «bad»: sin endpoints'],
    });
    expect(parsed.file).toBe('/home/x/.blazer/generation-models.json');
    expect(parsed.cacheDir).toBe('/home/x/.blazer/generation-schemas');
    expect(parsed.families).toHaveLength(1);
    expect(parsed.families[0].displayName).toBe('Mai Image 2.7');
    expect(parsed.families[0].kind).toBe('image');
    expect(parsed.families[0].endpoints.t2i).toBe('microsoft/mai-image-2.7/text-to-image');
    expect(parsed.warnings).toHaveLength(1);
  });

  test('operations are the ones Blazer knows, in a fixed order', () => {
    // A drifted answer must not put anything else on screen, and the same
    // family must read the same way every time it is listed.
    const parsed = parseGenerationModels({
      families: [{ id: 'm', operations: ['v2v', 'nope', 't2i', 'edit'] }],
    });
    expect(parsed.families[0].operations).toEqual(['t2i', 'edit', 'v2v']);
    for (const operation of parsed.families[0].operations) {
      expect(GENERATION_OPERATIONS).toContain(operation as (typeof GENERATION_OPERATIONS)[number]);
    }
  });

  test('una familia repetida es una fila', () => {
    // La lista se pinta con el id como clave; el catálogo es un fichero y puede
    // traer la misma familia dos veces. La primera manda.
    const parsed = parseGenerationModels({
      families: [
        { id: 'fal/flux', displayName: 'Flux', kind: 'image', operations: ['t2i'] },
        { id: 'fal/flux', displayName: 'Flux otra vez', kind: 'image', operations: ['t2i'] },
        { id: 'fal/kling', displayName: 'Kling', kind: 'video', operations: ['t2v'] },
      ],
    });
    expect(parsed.families.map((family) => family.id)).toEqual(['fal/flux', 'fal/kling']);
    expect(parsed.families[0].displayName).toBe('Flux');
  });

  test('a family without an id is skipped, not listed blank', () => {
    const parsed = parseGenerationModels({
      families: [{ displayName: 'No id' }, { id: '  ' }, { id: 'ok' }],
    });
    expect(parsed.families.map((family) => family.id)).toEqual(['ok']);
  });

  test('a missing answer reads as nothing listed, not as an error', () => {
    for (const body of [null, undefined, {}, { families: 'nope' }]) {
      const parsed = parseGenerationModels(body);
      expect(parsed.families).toEqual([]);
      expect(parsed.warnings).toEqual([]);
      expect(parsed.file).toBeNull();
    }
  });
});
