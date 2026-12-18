import { test, expect } from 'bun:test';
import { formatToolArgsSummary, shellCommandText } from './toolArgs';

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

test('a message to another session says to whom and what', () => {
  const args = JSON.stringify({ to: 'casa/fix-build', text: 'traigo un parche' });
  expect(formatToolArgsSummary(args)).toBe('→ casa/fix-build · «traigo un parche»');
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

// Lote 228: a notebook cell names the file AND the cell, like the TUI's row
// and approval card do. The path alone does not say what changes in it.
test('a notebook cell names the file and the cell', () => {
  const args = JSON.stringify({
    path: 'ensayo.ipynb',
    cell_id: 'entrena',
    new_source: 'train(model, epochs=5)',
  });
  expect(formatToolArgsSummary(args)).toBe('ensayo.ipynb · cell entrena');
});

test('a notebook cell with a description pairs the two', () => {
  const args = JSON.stringify({
    description: 'Subiendo las épocas',
    path: 'ensayo.ipynb',
    cell_id: 'entrena',
    new_source: 'train(model, epochs=5)',
  });
  expect(formatToolArgsSummary(args)).toBe(
    'Subiendo las épocas — ensayo.ipynb · cell entrena'
  );
});

// Lote 166: a shell call is painted as the command alone — `$ cargo test …` —
// like the TUI paints it, not as `<tool>{cwd, profile, timeout_ms…}`. Both the
// web chat's `workspace_exec` and the coder's `bash` are that shell.
test('a workspace_exec call paints as the command, with the prompt', () => {
  const args = JSON.stringify({
    command: 'cargo test -p blazer-core',
    cwd: 'repo/blazer',
    profile: 'compile',
    timeout_ms: 600000,
  });
  expect(shellCommandText('workspace_exec', args)).toBe('$ cargo test -p blazer-core');
});

test('a bash call paints the same way', () => {
  expect(shellCommandText('bash', JSON.stringify({ command: 'cargo check' }))).toBe(
    '$ cargo check'
  );
});

test('the description does not replace the order: the command is what runs', () => {
  const args = JSON.stringify({ command: 'bun test', description: 'Pasando las pruebas web' });
  expect(shellCommandText('workspace_exec', args)).toBe('$ bun test');
});

test('a tool that is not a shell keeps the generic row', () => {
  expect(shellCommandText('read_file', JSON.stringify({ path: 'src/main.rs' }))).toBeNull();
  expect(shellCommandText('grep', JSON.stringify({ query: 'fn main' }))).toBeNull();
});

test('a shell call with no readable command keeps the generic row', () => {
  expect(shellCommandText('workspace_exec', '{}')).toBeNull();
  expect(shellCommandText('workspace_exec', 'not json')).toBeNull();
  expect(shellCommandText('bash', JSON.stringify({ command: '   ' }))).toBeNull();
});

// Lote 246: the catalog search row names the kind, the operation and the
// words asked for — the same phrase the TUI paints.
test('a catalog search row names the kind, the operation and the query', () => {
  const args = JSON.stringify({ kind: 'video', operation: 'i2v', query: 'lipsync' });
  expect(formatToolArgsSummary(args, 'find_generation_models')).toBe(
    'video · i2v · «lipsync»'
  );
  expect(
    formatToolArgsSummary(JSON.stringify({ kind: 'image', query: 'upscaler' }), 'find_generation_models')
  ).toBe('image · «upscaler»');
  // Another tool's args are not touched by the name-keyed branch.
  expect(formatToolArgsSummary(JSON.stringify({ kind: 'image', query: 'upscaler' }), 'web_search')).toBe(
    'upscaler'
  );
  // Without the name the generic row still reads the query.
  expect(formatToolArgsSummary(JSON.stringify({ kind: 'image', query: 'upscaler' }))).toBe('upscaler');
});
