import { describe, expect, test } from 'bun:test';
import { newProviderProblem } from './providerForm';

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
