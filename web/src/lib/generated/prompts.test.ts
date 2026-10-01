import { describe, test, expect } from 'bun:test';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { renderModule } from '../../../scripts/sync-prompts.mjs';

describe('generated prompts', () => {
  test('match prompts/profiles/*.md (run `bun scripts/sync-prompts.mjs` if this fails)', () => {
    const committed = readFileSync(join(import.meta.dir, 'prompts.ts'), 'utf8');
    expect(committed).toBe(renderModule());
  });
});
