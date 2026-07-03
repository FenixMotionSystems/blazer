import { test, expect } from 'bun:test';
import { formatToolArgsSummary } from './toolArgs';

test('command with description shows description and command', () => {
  const args = JSON.stringify({
    command: 'git clone https://example.com/repo.git',
    description: 'Clonando el repo para investigarlo',
  });
  expect(formatToolArgsSummary(args)).toBe(
    'Clonando el repo para investigarlo — git clone https://example.com/repo.git'
  );
});

test('command without description falls back to the bare command', () => {
  const args = JSON.stringify({ command: 'ls -la' });
  expect(formatToolArgsSummary(args)).toBe('ls -la');
});

test('non-JSON args are returned as-is', () => {
  expect(formatToolArgsSummary('not json')).toBe('not json');
});

test('description with no command still surfaces (tool_search)', () => {
  const args = JSON.stringify({
    description: 'Buscando ejemplos de renderizado de markdown',
    query: 'markdown',
    max_results: 3,
  });
  expect(formatToolArgsSummary(args)).toBe(
    'Buscando ejemplos de renderizado de markdown — markdown'
  );
});

test('description alone (no detail field) shows just the description', () => {
  const args = JSON.stringify({ description: 'Pensando en el siguiente paso' });
  expect(formatToolArgsSummary(args)).toBe('Pensando en el siguiente paso');
});

test('no description, falls back to a detail field', () => {
  const args = JSON.stringify({ query: 'rust ownership', max_results: 5 });
  expect(formatToolArgsSummary(args)).toBe('rust ownership');
});
