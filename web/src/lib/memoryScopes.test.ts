import { describe, expect, test } from 'bun:test';
import { copyFor } from './i18n';
import { memoryFileCount, memoryNoteName, memoryScopeLabel, memoryTargets } from './memoryScopes';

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

// Lote 206, decisión Memoria 7: la nota nueva necesita un sitio donde nacer y un
// sitio adonde ir, y los dos son la misma lista — General y un proyecto.
describe('memoryTargets', () => {
  test('la general primero, y un proyecto por cada uno', () => {
    expect(memoryTargets([{ slug: 'huerto' }, { slug: 'casa' }])).toEqual([
      'workspace',
      'project:huerto',
      'project:casa',
    ]);
  });

  test('sin proyectos solo queda la general', () => {
    expect(memoryTargets([])).toEqual(['workspace']);
  });

  test('un proyecto sin slug no ofrece destino, y uno repetido no sale dos veces', () => {
    expect(memoryTargets([{ slug: '  ' }, { slug: 'huerto' }, { slug: 'huerto' }])).toEqual([
      'workspace',
      'project:huerto',
    ]);
  });
});

// El servidor rechaza un nombre con barra o sin `.md` antes de tocar un fichero
// (`safe_name` en `memory_api.rs`). La caja lo dice antes de mandar nada.
describe('memoryNoteName', () => {
  test('un nombre de fichero .md vale, con los espacios de fuera quitados', () => {
    expect(memoryNoteName('  tomates.md  ')).toEqual({ name: 'tomates.md' });
    expect(memoryNoteName('cosecha-2026.md')).toEqual({ name: 'cosecha-2026.md' });
  });

  test('vacío es vacío', () => {
    expect(memoryNoteName('   ')).toEqual({ problem: 'empty' });
  });

  test('sin .md, con barra, con dos puntos o empezando por punto no vale', () => {
    expect(memoryNoteName('tomates')).toEqual({ problem: 'invalid' });
    expect(memoryNoteName('huerto/tomates.md')).toEqual({ problem: 'invalid' });
    expect(memoryNoteName('..tomates.md')).toEqual({ problem: 'invalid' });
    expect(memoryNoteName('.oculta.md')).toEqual({ problem: 'invalid' });
    expect(memoryNoteName('solo.md/')).toEqual({ problem: 'invalid' });
  });
});
