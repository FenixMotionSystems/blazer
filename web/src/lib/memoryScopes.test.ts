import { describe, expect, test } from 'bun:test';
import { copyFor } from './i18n';
import { memoryFileCount, memoryScopeLabel } from './memoryScopes';

// The Memory screen named its groups "scopes" and "Workspace", in English
// inside a Spanish page and only in Spanish otherwise (08-12). Each group is
// where a note applies: everywhere, or in one project.
describe('memoryScopeLabel', () => {
  test('the general group is called general, in both languages', () => {
    expect(memoryScopeLabel('workspace', copyFor('es'))).toBe('General');
    expect(memoryScopeLabel('workspace', copyFor('en'))).toBe('General');
  });

  test('a project keeps its name after the word for project', () => {
    expect(memoryScopeLabel('project:power-amp-1-5kw', copyFor('es'))).toBe('Proyecto · power-amp-1-5kw');
    expect(memoryScopeLabel('project:power-amp-1-5kw', copyFor('en'))).toBe('Project · power-amp-1-5kw');
  });

  test('an unknown group shows as it came', () => {
    expect(memoryScopeLabel('something-new', copyFor('es'))).toBe('something-new');
  });
});

describe('memoryFileCount', () => {
  test('one file, several files', () => {
    expect(memoryFileCount(1, copyFor('es'))).toBe('1 fichero');
    expect(memoryFileCount(3, copyFor('es'))).toBe('3 ficheros');
    expect(memoryFileCount(1, copyFor('en'))).toBe('1 file');
    expect(memoryFileCount(3, copyFor('en'))).toBe('3 files');
  });
});
