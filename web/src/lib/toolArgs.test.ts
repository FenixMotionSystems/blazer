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
