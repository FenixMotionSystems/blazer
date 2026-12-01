import { describe, test, expect } from 'bun:test';
import { designerOpeners, defaultAgentTab, draftHasContent } from './agentProjectPanel';
import { I18N } from './i18n';

describe('designerOpeners', () => {
  // Every locale the app ships, so a third one cannot arrive with two examples
  // or with the same example twice.
  for (const locale of Object.keys(I18N) as (keyof typeof I18N)[]) {
    test(`offers exactly three distinct, non-empty examples in ${locale}`, () => {
      const openers = designerOpeners(I18N[locale]);
      expect(openers).toHaveLength(3);
      for (const opener of openers) {
        expect(opener.trim().length).toBeGreaterThan(0);
      }
      expect(new Set(openers).size).toBe(3);
    });
  }
});

describe('draftHasContent', () => {
  test('a brand-new draft with no messages is discardable silently', () => {
    expect(draftHasContent({ name: '', description: '', system_prompt: '' }, 0)).toBe(false);
    expect(draftHasContent(null, 0)).toBe(false);
    expect(draftHasContent({}, 0)).toBe(false);
  });

  test('the first real message counts as content', () => {
    // The designer no longer greets with a turn of its own: the greeting is
    // fixed text and never becomes a chat message, so message #1 is always
    // something the person typed or picked.
    expect(draftHasContent({}, 1)).toBe(true);
    expect(draftHasContent({ name: '', description: '', system_prompt: '' }, 1)).toBe(true);
    expect(draftHasContent({}, 3)).toBe(true);
  });

  test('a filled field counts as content', () => {
    expect(draftHasContent({ name: 'Agente X' }, 0)).toBe(true);
    expect(draftHasContent({ description: 'hace algo' }, 0)).toBe(true);
    expect(draftHasContent({ system_prompt: 'Eres...' }, 0)).toBe(true);
  });

  test('whitespace-only fields do not count', () => {
    expect(draftHasContent({ name: '   ', description: '  ' }, 0)).toBe(false);
  });
});

describe('defaultAgentTab', () => {
  test('selects project tab when there are no agents', () => {
    expect(defaultAgentTab([])).toEqual({ kind: 'project' });
  });

  test('selects the single agent when there is exactly one', () => {
    expect(defaultAgentTab([{ slug: 'a' }]))
      .toEqual({ kind: 'agent', slug: 'a' });
  });

  test('selects project tab (not the first agent) when there are 2+', () => {
    expect(defaultAgentTab([{ slug: 'a' }, { slug: 'b' }]))
      .toEqual({ kind: 'project' });
  });
});
