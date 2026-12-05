import { describe, test, expect } from 'bun:test';
import {
  filterProviders,
  foldProviderSearchText,
  type ProviderSearchEntry,
} from './providerSearch';

const CATALOG: ProviderSearchEntry[] = [
  {
    id: 'ollama',
    label: 'Ollama',
    baseUrl: 'http://localhost:11434/v1',
    models: ['qwen3.6-35b', 'gpt-oss:20b'],
  },
  {
    id: 'openrouter',
    label: 'OpenRouter',
    baseUrl: 'https://openrouter.ai/api/v1',
    models: ['google/gemma-4-26b-a4b-it:free', 'anthropic/claude-sonnet-4-5'],
  },
  {
    id: 'chatgpt',
    label: 'ChatGPT (suscripción)',
    baseUrl: 'https://chatgpt.com/backend-api/codex/responses',
    models: ['gpt-5-codex'],
  },
  {
    id: 'frax',
    label: 'Français IA',
    baseUrl: 'https://api.exemple.fr/v1',
    models: ['large-v2'],
  },
  {
    id: 'costa',
    label: 'Costa Café',
    baseUrl: 'https://api.costa.example/v1',
    models: ['espresso'],
  },
];

function ids(filter: string, entries: ProviderSearchEntry[] = CATALOG): string[] {
  return filterProviders(entries, filter).matches.map((entry) => entry.id);
}

describe('filterProviders', () => {
  test('an empty filter lists everything', () => {
    expect(ids('').length).toBe(CATALOG.length);
    expect(ids('   ').length).toBe(CATALOG.length);
  });

  test('every word is a filter and all of them must match', () => {
    expect(ids('openrouter claude')).toEqual(['openrouter']);
    // One word matches the label, the other the model: same provider.
    expect(ids('openrouter sonnet')).toEqual(['openrouter']);
    // Two words on two different providers: nothing satisfies both.
    expect(ids('openrouter ollama')).toEqual([]);
  });

  test('case does not matter', () => {
    expect(ids('OLLAMA')).toEqual(['ollama']);
    expect(ids('OpenRouter')).toEqual(['openrouter']);
  });

  test('accents fold away when the word is plain text', () => {
    expect(ids('suscripcion')).toEqual(['chatgpt']);
    expect(ids('francais')).toEqual(['frax']);
    // …and the accented spelling still finds itself.
    expect(ids('Suscripción')).toEqual(['chatgpt']);
  });

  test('a word with regex syntax is a regex', () => {
    expect(ids('^open')).toEqual(['openrouter']);
    expect(ids('claude|gemma')).toEqual(['openrouter']);
    expect(ids('^fran')).toEqual(['frax']);
  });

  test('a word with regex syntax is NOT accent-folded', () => {
    // The accent-folding only applies to plain words, and only as a second
    // chance: a fragment written as a regex is taken at face value, folded form
    // included. `^franc` wants a literal "c" where "Français" has a "ç".
    expect(ids('^franc')).toEqual([]);
  });

  test('a broken regex is reported instead of thrown', () => {
    const result = filterProviders(CATALOG, 'open(');
    expect(result.matches).toEqual([]);
    expect(result.error).toBeTruthy();
  });

  test('a broken regex in the second word is reported too', () => {
    const result = filterProviders(CATALOG, 'openrouter (');
    expect(result.matches).toEqual([]);
    expect(result.error).toBeTruthy();
  });

  test('the id, the endpoint and the models are all searched', () => {
    expect(ids('ollama')).toEqual(['ollama']);
    expect(ids('11434')).toEqual(['ollama']);
    expect(ids('gpt-oss')).toEqual(['ollama']);
    expect(ids('exemple.fr')).toEqual(['frax']);
  });

  test('a provider with no models or endpoint is still searchable by name', () => {
    const bare: ProviderSearchEntry[] = [{ id: 'local', label: 'Guionzo' }];
    expect(filterProviders(bare, 'guionzo').matches).toHaveLength(1);
    expect(filterProviders(bare, 'local').matches).toHaveLength(1);
  });

  test('the configured list filters the same way as the catalogue', () => {
    // The two lists carry different shapes, so the filter takes what both have.
    const configured: ProviderSearchEntry[] = [
      { id: 'local', label: 'Local model', baseUrl: 'http://192.0.2.9:11434/v1', models: ['qwen3.6-35b'] },
      { id: 'nube', label: 'Nube', baseUrl: 'https://api.kimi.com/v1', models: ['k2'] },
    ];
    expect(filterProviders(configured, 'susbcription').matches).toEqual([]);
    expect(filterProviders(configured, 'kimi').matches.map((p) => p.id)).toEqual(['nube']);
    expect(filterProviders(configured, '192.0').matches.map((p) => p.id)).toEqual(['local']);
    expect(filterProviders(configured, 'local qwen').matches.map((p) => p.id)).toEqual(['local']);
  });
});

describe('foldProviderSearchText', () => {
  test('drops the accents, both compositions', () => {
    expect(foldProviderSearchText('Suscripción')).toBe('suscripcion');
    // NFC and NFD spellings of the same word fold to the same thing.
    expect(foldProviderSearchText('Français')).toBe(foldProviderSearchText('Français'));
  });

  test('ñ folds to n, like the TUI has always done', () => {
    expect(foldProviderSearchText('mañana')).toBe('manana');
  });

  test('cedilla and other marks the hand-written table had missed', () => {
    expect(foldProviderSearchText('ça')).toBe('ca');
    expect(foldProviderSearchText('über')).toBe('uber');
  });

  test('keeps letters and digits of any script, drops the rest', () => {
    expect(foldProviderSearchText('https://api.exemple.fr/v1')).toBe('httpsapiexemplefrv1');
    expect(foldProviderSearchText('qwen3.6-35b')).toBe('qwen3635b');
  });

  test('a CJK voicing mark is a mark, not a letter, and goes too', () => {
    // Both sides of every comparison go through this fold, so "モデル" as a
    // search word folds exactly like the "モデル" it is looking for and still
    // matches. What is lost is a match across spellings (ダ vs タ), which is
    // what a search box can live without.
    expect(foldProviderSearchText('モデル')).toBe('モテル');
    const japanese: ProviderSearchEntry[] = [{ id: 'jp', label: '日本語モデル' }];
    expect(filterProviders(japanese, 'モデル').matches.map((p) => p.id)).toEqual(['jp']);
    expect(filterProviders(japanese, '日本語').matches.map((p) => p.id)).toEqual(['jp']);
  });
});
