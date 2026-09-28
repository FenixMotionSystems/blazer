import { describe, test, expect } from 'bun:test';
import { formatModelLabel } from './modelLabel';

describe('formatModelLabel', () => {
  test('drops a provider namespace so the sidebar shows the model name', () => {
    expect(formatModelLabel('primalabs-ai/DeepSeek-V4-Flash-0731')).toBe('DeepSeek-V4-Flash-0731');
  });

  test('keeps a bare model id untouched', () => {
    expect(formatModelLabel('ornith-1.5-35b')).toBe('ornith-1.5-35b');
  });

  test('keeps ids with more than one slash, where the prefix is not a plain namespace', () => {
    expect(formatModelLabel('hf/org/model')).toBe('hf/org/model');
  });

  test('empty in, empty out', () => {
    expect(formatModelLabel('')).toBe('');
  });
});
