import { test, expect } from 'bun:test';
import { projectSlugFromWorkspace } from './projectBinding';

test('a real project slug is returned as-is', () => {
  expect(projectSlugFromWorkspace('zorro')).toBe('zorro');
});

test('the "server" sentinel means no project', () => {
  expect(projectSlugFromWorkspace('server')).toBeUndefined();
});

test('the "." legacy sentinel means no project', () => {
  expect(projectSlugFromWorkspace('.')).toBeUndefined();
});

test('empty / whitespace / null / undefined mean no project', () => {
  expect(projectSlugFromWorkspace('')).toBeUndefined();
  expect(projectSlugFromWorkspace('   ')).toBeUndefined();
  expect(projectSlugFromWorkspace(null)).toBeUndefined();
  expect(projectSlugFromWorkspace(undefined)).toBeUndefined();
});

test('a filesystem path (legacy project_dir root) is not a slug', () => {
  expect(projectSlugFromWorkspace('/home/user/proyectos/blazer')).toBeUndefined();
  expect(projectSlugFromWorkspace('C:\\Users\\me\\project')).toBeUndefined();
  expect(projectSlugFromWorkspace('some/nested/dir')).toBeUndefined();
});

test('surrounding whitespace on a real slug is trimmed', () => {
  expect(projectSlugFromWorkspace('  mi-proyecto  ')).toBe('mi-proyecto');
});
