import { describe, expect, test } from 'bun:test';
import fontStepPlugin, { withFontStep } from './postcss-font-step.js';

describe('withFontStep', () => {
  test('wraps a px size so the step is added to it', () => {
    expect(withFontStep('13px')).toBe('calc(13px + var(--font-step, 0px))');
    expect(withFontStep(' 13.5px ')).toBe('calc(13.5px + var(--font-step, 0px))');
    expect(withFontStep('.5px')).toBe('calc(.5px + var(--font-step, 0px))');
  });

  test('leaves relative, keyword, zero and already computed sizes alone', () => {
    for (const value of ['1em', '0.9rem', '120%', 'inherit', 'smaller', '0', '0px', 'calc(1px + 2px)', 'var(--x)']) {
      expect(withFontStep(value)).toBeNull();
    }
  });
});

describe('plugin', () => {
  test('rewrites only font-size declarations', () => {
    const plugin = fontStepPlugin() as any;
    const size = { value: '12px' };
    const other = { value: '12px' };
    plugin.Declaration['font-size'](size);
    expect(size.value).toBe('calc(12px + var(--font-step, 0px))');
    expect(Object.keys(plugin.Declaration)).toEqual(['font-size']);
    expect(other.value).toBe('12px');
  });
});
