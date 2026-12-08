import { describe, expect, test } from 'bun:test';
import { formFromPreset, newProviderProblem } from './providerForm';

/**
 * The add-provider form's rules, driven without a browser. The initial model
 * used to be required here (`copy.initialModelRequired`), which made the whole
 * "add a provider now, pick its model later" flow unreachable from the web.
 */
describe('newProviderProblem', () => {
  const EXISTING = ['local', 'opencode-go'];

  test('an empty model does not block the save: it can be picked later', () => {
    expect(newProviderProblem({ id: 'fresh', baseUrl: 'http://localhost:8081/v1', model: '' }, EXISTING)).toBeNull();
    expect(newProviderProblem({ id: 'fresh', baseUrl: 'http://localhost:8081/v1' }, EXISTING)).toBeNull();
    expect(
      newProviderProblem({ id: 'fresh', baseUrl: 'http://localhost:8081/v1', model: '   ' }, EXISTING),
    ).toBeNull();
  });

  test('a named model still passes', () => {
    expect(
      newProviderProblem({ id: 'fresh', baseUrl: 'http://localhost:8081/v1', model: 'qwen3.6-35b' }, EXISTING),
    ).toBeNull();
  });

  test('the id and the endpoint are still required', () => {
    expect(newProviderProblem({ id: '  ', baseUrl: 'http://localhost:8081/v1' }, EXISTING)).toBe(
      'providerIdRequired',
    );
    expect(newProviderProblem({ id: 'fresh', baseUrl: '   ' }, EXISTING)).toBe('baseUrlRequired');
  });

  test('a provider that is already configured is refused, whatever the model', () => {
    expect(
      newProviderProblem({ id: 'local', baseUrl: 'http://localhost:8081/v1', model: 'qwen3.6-35b' }, EXISTING),
    ).toBe('providerIdExists');
    expect(newProviderProblem({ id: 'LOCAL', baseUrl: 'http://localhost:8081/v1' }, EXISTING)).toBe(
      'providerIdExists',
    );
  });
});

/**
 * Picking a provider from the catalog fills the form. The catalog's
 * `defaultModel` is only the alphabetically first model it lists (OpenRouter
 * offered `aion-labs/aion-2.0`), so it must not land in "Modelo inicial".
 */
describe('formFromPreset', () => {
  const OPENROUTER = {
    id: 'openrouter',
    label: 'OpenRouter',
    baseUrl: 'https://openrouter.ai/api/v1',
    defaultModel: 'aion-labs/aion-2.0',
    source: 'cloud' as const,
    provider: 'openai_compat',
  };

  test('the initial model starts empty instead of the catalog guess', () => {
    expect(formFromPreset(OPENROUTER).model).toBe('');
  });

  test('id, name, endpoint, engine and source come from the preset', () => {
    expect(formFromPreset(OPENROUTER)).toEqual({
      id: 'openrouter',
      label: 'OpenRouter',
      baseUrl: 'https://openrouter.ai/api/v1',
      model: '',
      engine: 'openai_compat',
      source: 'cloud',
    });
  });

  test('without engine or source: OpenAI-compatible, and https means cloud', () => {
    const form = formFromPreset({ id: 'x', label: 'X', baseUrl: 'http://localhost:1234/v1', defaultModel: 'm' });
    expect(form.engine).toBe('openai_compat');
    expect(form.source).toBe('local');
  });
});
