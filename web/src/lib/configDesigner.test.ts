import { describe, expect, test } from 'bun:test';
import { readFileSync } from 'node:fs';
import {
  KEY_NOTICE,
  KEY_SHAPE_PATTERNS,
  applySummary,
  designerGreeting,
  designerOpeners,
  diffConfigEntry,
  draftHeadline,
  fieldLabel,
  isNewEntry,
  maskKeyShapes,
  messageCarriesKeyNotice,
  saveState,
  valueText,
  type ConfigDraft,
} from './configDesigner';

const provider = (overrides: Record<string, unknown> = {}) => ({
  id: 'mistral',
  label: 'Mistral',
  baseUrl: 'https://api.mistral.ai/v1',
  provider: 'openai_compat',
  source: 'cloud',
  models: ['mistral-large-latest', 'mistral-small-latest'],
  apiKeyEnv: 'MISTRAL_API_KEY',
  ...overrides,
});

describe('el diff del borrador', () => {
  test('un proveedor nuevo enseña todos sus campos con el «antes» vacío', () => {
    const rows = diffConfigEntry(null, provider(), 'provider', 'es');
    const fields = rows.map((row) => row.field);
    expect(fields).toContain('baseUrl');
    expect(fields).toContain('apiKeyEnv');
    for (const row of rows) expect(row.before).toBe('—');
    const baseUrl = rows.find((row) => row.field === 'baseUrl')!;
    expect(baseUrl.after).toBe('https://api.mistral.ai/v1');
    expect(baseUrl.label).toBe('URL base');
    expect(isNewEntry(null)).toBe(true);
  });

  test('un campo que no se mueve no sale en el diff', () => {
    const rows = diffConfigEntry(
      provider(),
      provider({ baseUrl: 'https://otra.example/v1' }),
      'provider',
      'es',
    );
    expect(rows.map((row) => row.field)).toEqual(['baseUrl']);
    expect(rows[0].before).toBe('https://api.mistral.ai/v1');
    expect(rows[0].after).toBe('https://otra.example/v1');
  });

  test('una lista se compara como conjunto: el orden no es un cambio', () => {
    const rows = diffConfigEntry(
      provider({ models: ['b', 'a'] }),
      provider({ models: ['a', 'b'] }),
      'provider',
      'es',
    );
    expect(rows).toEqual([]);
  });

  test('un campo que el borrador quita sale con el «después» vacío', () => {
    const after = provider();
    delete (after as Record<string, unknown>).apiKeyEnv;
    const rows = diffConfigEntry(provider(), after, 'provider', 'es');
    const key = rows.find((row) => row.field === 'apiKeyEnv');
    expect(key).toBeDefined();
    expect(key!.after).toBe('—');
    expect(key!.before).toBe('MISTRAL_API_KEY');
  });

  test('sin borrador no hay diff', () => {
    expect(diffConfigEntry(null, null, 'provider', 'es')).toEqual([]);
  });
});

describe('las etiquetas', () => {
  test('cada campo conocido tiene nombre en los dos idiomas', () => {
    const fields = ['id', 'label', 'baseUrl', 'provider', 'source', 'models', 'defaultModel', 'apiKeyEnv'];
    for (const field of fields) {
      expect(fieldLabel(field, 'provider', 'es')).not.toBe(field);
      expect(fieldLabel(field, 'provider', 'en')).not.toBe(field);
    }
    expect(fieldLabel('baseUrl', 'provider', 'es')).toBe('URL base');
    expect(fieldLabel('baseUrl', 'provider', 'en')).toBe('Base URL');
    expect(fieldLabel('display_name', 'generation_model', 'es')).toBe('Nombre');
  });

  test('un campo que este build no conoce se enseña tal cual, no se esconde', () => {
    expect(fieldLabel('modelNames', 'provider', 'es')).toBe('Nombres por modelo');
    expect(fieldLabel('algo_raro', 'provider', 'es')).toBe('algo_raro');
  });

  test('los valores se pintan como los lee una persona', () => {
    expect(valueText(['b', 'a', 'b'])).toBe('a, b');
    expect(valueText(null)).toBe('—');
    expect(valueText('')).toBe('—');
    expect(valueText(true, 'es')).toBe('sí');
    expect(valueText(128000)).toBe('128000');
  });
});

describe('el botón Guardar', () => {
  const valid: ConfigDraft = {
    kind: 'provider',
    entry: provider(),
    valid: true,
    problems: [],
  };

  test('se activa solo cuando el borrador valida', () => {
    expect(saveState(valid, 'es')).toEqual({ enabled: true, reason: null });
  });

  test('con problemas está apagado y dice por qué', () => {
    const draft: ConfigDraft = { ...valid, valid: false, problems: ['`baseUrl` no es una URL'] };
    const state = saveState(draft, 'es');
    expect(state.enabled).toBe(false);
    expect(state.reason).toContain('no valida');
  });

  test('un borrador que todavía no valida está apagado aunque no diga problemas', () => {
    // The server sends `valid: false` while the draft is half-written or the
    // reader disagrees without a sentence: the button has to obey the flag,
    // not only the list of problems.
    const state = saveState({ kind: 'provider', entry: provider(), valid: false, problems: [] }, 'en');
    expect(state.enabled).toBe(false);
    expect(state.reason).toContain('cannot be saved');
  });

  test('sin borrador está apagado', () => {
    expect(saveState(null, 'es').enabled).toBe(false);
    expect(saveState({}, 'en').enabled).toBe(false);
  });
});

describe('los textos del panel', () => {
  test('el titular distingue un proveedor nuevo de un cambio', () => {
    const draft: ConfigDraft = { kind: 'provider', target: 'mistral', entry: provider(), valid: true };
    expect(draftHeadline(draft, null, 'es')).toBe('Proveedor nuevo: mistral');
    expect(draftHeadline(draft, provider(), 'es')).toContain('Cambios en mistral');
    expect(draftHeadline(draft, null, 'en')).toBe('New provider: mistral');
  });

  test('un modelo de fal nuevo lo dice como modelo', () => {
    const draft: ConfigDraft = { kind: 'generation_model', target: 'fal-ai/mai-image-2.7' };
    expect(draftHeadline(draft, null, 'es')).toBe('Modelo nuevo: fal-ai/mai-image-2.7');
  });

  test('el resumen de guardado nombra el archivo y, si la hubo, la clave', () => {
    expect(
      applySummary({ target: 'mistral', file: 'providers.json', key_stored: true }, 'es'),
    ).toBe('mistral guardado en providers.json, con su clave.');
    expect(applySummary({ target: 'mai-image', file: 'generation-models.json' }, 'en')).toBe(
      'mai-image saved in generation-models.json.',
    );
    expect(applySummary(null, 'es')).toBe('el modelo guardado.');
  });

  test('el saludo y los ejemplos son del modo y del idioma', () => {
    // "diff" was jargon to the person reading it (08-12).
    expect(designerGreeting('provider', 'es')).toContain('verás qué cambia');
    expect(designerGreeting('provider', 'es')).not.toContain('diff');
    expect(designerGreeting('generation_model', 'en')).toContain('fal');
    const providerOpeners = designerOpeners('provider', 'es');
    const generationOpeners = designerOpeners('generation_model', 'es');
    expect(providerOpeners.length).toBeGreaterThan(0);
    expect(generationOpeners.length).toBeGreaterThan(0);
    expect(providerOpeners).not.toEqual(generationOpeners);
    expect(designerOpeners('provider', 'en')[0]).toContain('Add Mistral');
  });

  test('el aviso de clave quitada se reconoce en el texto del chat', () => {
    expect(messageCarriesKeyNotice(`mi clave es ${KEY_NOTICE}`)).toBe(true);
    expect(messageCarriesKeyNotice('mi LM Studio está en 192.168.1.20:1234')).toBe(false);
  });
});

describe('la clave pegada en el chat', () => {
  const KEY = 'sk-live-1234567890abcdef';

  // Lote 222 (tanda A6): the bubble shows `••••` where the key was, not the
  // long notice the model reads — and a button teaches it (MessageList's
  // tests cover the button).
  test('el propio mensaje se ve ya con la clave tapada de puntos', () => {
    const { text, holes } = maskKeyShapes(`mi clave es ${KEY}, ¿vale?`);
    expect(holes).toBe(1);
    expect(text).not.toContain(KEY);
    expect(text).toContain('••••');
    expect(text.startsWith('mi clave es ')).toBe(true);
    expect(text.endsWith(', ¿vale?')).toBe(true);
  });

  test('dos claves dejan dos puntos, uno por clave', () => {
    const { text, holes } = maskKeyShapes(
      `una ${KEY} y otra ghp_${'a'.repeat(24)} y una cabecera Authorization: Bearer abcdefghijklmnop`,
    );
    expect(holes).toBe(3);
    expect(text.split('••••').length - 1).toBe(3);
  });

  test('un texto sin claves vuelve tal cual, sin aviso', () => {
    const plain = 'Mi LM Studio está en http://192.168.1.20:1234 y uso llama-3.3-70b';
    expect(maskKeyShapes(plain)).toEqual({ text: plain, holes: 0 });
    expect(maskKeyShapes('').holes).toBe(0);
  });

  test('las formas son exactamente las del servidor', () => {
    // The server takes the key out before the model reads it, with the patterns
    // in `crates/blazer-core/src/tools/secrets.rs`. The panel paints its own
    // message with the same ones: a list that drifts leaves a hole the other
    // side does not see (or a notice where nothing was removed).
    const rust = readFileSync(
      new URL('../../../crates/blazer-core/src/tools/secrets.rs', import.meta.url),
      'utf8',
    );
    const block = rust.match(/const SHAPES: &\[&str\] = &\[([\s\S]*?)\n\];/);
    expect(block).not.toBeNull();
    const server = [...block![1].matchAll(/r"((?:[^"\\]|\\.)*)"/g)].map((match) => match[1]);
    expect(server.length).toBeGreaterThan(0);
    expect(KEY_SHAPE_PATTERNS).toEqual(server);
  });
});

describe('el chat del panel', () => {
  test('el mensaje que se guarda para pintar ya viene tapado', () => {
    const ws = readFileSync(new URL('./stores/ws.svelte.ts', import.meta.url), 'utf8');
    const start = ws.indexOf('export function sendConfigChatMessage');
    expect(start).toBeGreaterThan(-1);
    const body = ws.slice(start, start + 1200);
    expect(body).toContain('maskKeyShapes(');
  });

  test('el mensaje tapado guarda el original, para el botón que la enseña', () => {
    // The bubble's reveal button needs what the person typed: `••••` is a
    // mask, not a replacement, and the raw text stays in the browser only
    // (the server keeps it out of the session log either way).
    const ws = readFileSync(new URL('./stores/ws.svelte.ts', import.meta.url), 'utf8');
    const start = ws.indexOf('export function sendConfigChatMessage');
    const body = ws.slice(start, start + 1400);
    expect(body).toContain('unmasked');
  });
});
