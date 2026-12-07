import { describe, test, expect } from 'bun:test';
import { browseCatalog } from './providerCatalog';
import type { ProviderSearchEntry } from './providerSearch';

/** The catalogue as the server sends it: the templates Blazer knows. */
const TEMPLATES: ProviderSearchEntry[] = [
  {
    id: 'mistral',
    label: 'Mistral',
    baseUrl: 'https://api.mistral.ai/v1',
    models: ['mistral-large-latest'],
  },
  {
    id: 'ollama',
    label: 'Ollama',
    baseUrl: 'http://localhost:11434/v1',
    models: ['llama3.2'],
  },
  {
    id: 'openrouter',
    label: 'OpenRouter',
    baseUrl: 'https://openrouter.ai/api/v1',
    models: ['anthropic/claude-sonnet-4-5'],
  },
];

/** A provider the user configured, as "Mis providers" knows it. */
function configured(id: string, label = id): ProviderSearchEntry {
  return { id, label, baseUrl: 'https://api.example.com/v1' };
}

function rowIds(rows: ProviderSearchEntry[]): string[] {
  return rows.map((row) => row.id);
}

describe('browseCatalog', () => {
  test('with no filter it lists every template', () => {
    const view = browseCatalog(TEMPLATES, [], '');
    expect(rowIds(view.rows)).toEqual(['mistral', 'ollama', 'openrouter']);
    expect(view.alreadyAdded).toEqual([]);
    expect(view.error).toBeNull();
  });

  test('a configured provider is not offered as a template again', () => {
    // "Mistral" is in "Mis providers": the catalogue has nothing to add.
    const view = browseCatalog(TEMPLATES, [configured('mistral', 'Mistral')], '');
    expect(rowIds(view.rows)).toEqual(['ollama', 'openrouter']);
    expect(rowIds(view.alreadyAdded)).toEqual(['mistral']);
  });

  test('an id the user typed never becomes a catalogue row', () => {
    // What the form used to show: the merged catalogue carried the user's own
    // "Mistral-1" next to the real "Mistral", so searching "mistral" offered to
    // add a provider that already existed.
    const payloadWithUserEntry: ProviderSearchEntry[] = [
      ...TEMPLATES,
      { id: 'mistral-1', label: 'Mistral-1', baseUrl: 'https://api.mistral.ai/v1' },
    ];
    const view = browseCatalog(payloadWithUserEntry, [configured('mistral-1')], 'mistral');
    expect(rowIds(view.rows)).toEqual(['mistral']);
    expect(view.rows.some((row) => row.id === 'mistral-1')).toBe(false);
    expect(rowIds(view.alreadyAdded)).toEqual(['mistral-1']);
  });

  test('ids are compared without case or surrounding spaces', () => {
    const view = browseCatalog(
      [{ id: ' Mistral ', label: 'Mistral' }],
      [configured('MISTRAL')],
      '',
    );
    expect(view.rows).toEqual([]);
    expect(rowIds(view.alreadyAdded)).toEqual(['MISTRAL']);
  });

  test('the search filters the templates with the shared rules', () => {
    const view = browseCatalog(TEMPLATES, [], 'claude');
    expect(rowIds(view.rows)).toEqual(['openrouter']);
    expect(view.alreadyAdded).toEqual([]);
  });

  test('the search also names the configured providers it matched', () => {
    const view = browseCatalog(TEMPLATES, [configured('mistral-1'), configured('local')], 'mistral');
    expect(rowIds(view.rows)).toEqual(['mistral']);
    expect(rowIds(view.alreadyAdded)).toEqual(['mistral-1']);
  });

  test('a configured provider the search does not match is not named', () => {
    const view = browseCatalog(TEMPLATES, [configured('local')], 'ollama');
    expect(rowIds(view.rows)).toEqual(['ollama']);
    expect(view.alreadyAdded).toEqual([]);
  });

  test('a broken regex is reported and nothing is listed', () => {
    const view = browseCatalog(TEMPLATES, [configured('mistral-1')], 'mis(');
    expect(view.rows).toEqual([]);
    expect(view.alreadyAdded).toEqual([]);
    expect(view.error).toBeTruthy();
  });


  test('dos plantillas que solo cambian en mayúsculas son un provider', () => {
    // El catálogo normaliza los ids por caja para decidir si ya lo tienes, y la
    // lista se pinta con el id como clave: «Mistral» y «mistral» son uno.
    const twice: ProviderSearchEntry[] = [
      { id: 'Mistral', label: 'Mistral', baseUrl: 'https://api.mistral.ai/v1' },
      { id: 'mistral', label: 'Mistral (copia)', baseUrl: 'https://api.mistral.ai/v1' },
      { id: 'ollama', label: 'Ollama', baseUrl: 'http://localhost:11434/v1' },
    ];
    const view = browseCatalog(twice, [], '');
    expect(view.rows.map((row) => row.id)).toEqual(['Mistral', 'ollama']);
  });
});
