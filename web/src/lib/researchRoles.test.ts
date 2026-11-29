import { describe, expect, test } from 'bun:test';
import {
  roleModelValue,
  roleProviders,
  roleSelectValue,
  SESSION_SPEC,
} from './researchRoles';

const provider = (
  id: string,
  extra: Partial<{ label: string; configured: boolean; chatSelectable: boolean }> = {},
) => ({ id, label: id, ...extra });

describe('research roles provider picker', () => {
  test('the default role is the "session" option, not a blank select', () => {
    expect(roleSelectValue('session')).toBe(SESSION_SPEC);
    expect(roleSelectValue('')).toBe(SESSION_SPEC);
    expect(roleSelectValue(null)).toBe(SESSION_SPEC);
    expect(roleSelectValue(undefined)).toBe(SESSION_SPEC);
    expect(roleSelectValue('openai')).toBe('openai');
    expect(roleSelectValue('openai/gpt-5')).toBe('openai');
  });

  test('the model part is empty for the default and for a provider-only spec', () => {
    expect(roleModelValue('session')).toBe('');
    expect(roleModelValue('openai')).toBe('');
    expect(roleModelValue('openai/gpt-5')).toBe('gpt-5');
  });

  test('only chat providers are offered to a role', () => {
    const providers = [
      provider('openai'),
      // The routes that are not chat: the model picker already hides them by
      // the same flag.
      provider('revisor-d1', { chatSelectable: false }),
      provider('titulos', { chatSelectable: false }),
      provider('glm-ocr', { chatSelectable: false }),
      provider('embeddings', { chatSelectable: false }),
      provider('granite-fim', { chatSelectable: false }),
    ];
    expect(roleProviders(providers, 'openai').map((p) => p.id)).toEqual(['openai']);
  });

  test('a provider that is not configured is hidden unless it is the active one', () => {
    const providers = [
      provider('openai', { configured: true }),
      provider('sin-clave', { configured: false }),
    ];
    expect(roleProviders(providers, 'openai').map((p) => p.id)).toEqual(['openai']);
    expect(roleProviders(providers, 'sin-clave').map((p) => p.id)).toEqual([
      'openai',
      'sin-clave',
    ]);
  });
});
