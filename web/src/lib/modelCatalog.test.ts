import { describe, expect, test } from 'bun:test';
import {
  activeModelMissing,
  buildRow,
  CAPABILITY_LABELS,
  capabilityForWord,
  chatModelRows,
  favoriteRows,
  filterRows,
  formatContext,
  formatPrice,
  listedKind,
  modelsOfKind,
  type ModelRow,
  type ProviderModelData,
  visibleModelRows,
} from './modelCatalog';

const provider: ProviderModelData = {
  id: 'p1',
  label: 'Prima',
  activeModel: 'vis-1',
  visionSupported: true,
  modelContextSizes: { 'vis-1': 128000, 'big-1': 1000000 },
  modelMetadataSource: { 'big-1': 'xiaomi/mimo' },
  modelCapabilities: { 'big-1': ['tools', 'audio', 'raro'] },
  modelPricing: { 'big-1': { input: 0.15, output: 0.6 } },
};

describe('a card of a model', () => {
  const home = {
    id: 'casa',
    modelVariants: { 'qwen4+oido': { model: 'qwen4', label: 'Qwen4 (con oído)' } },
  };

  test('is listed and found by the name a person gave it', () => {
    const rows = [buildRow(home, 'qwen4'), buildRow(home, 'qwen4+oido')];
    expect(rows.map((row) => row.name)).toEqual([undefined, 'Qwen4 (con oído)']);
    expect(filterRows(rows, 'con oido').map((row) => row.id)).toEqual(['qwen4+oido']);
  });
});

describe('buildRow', () => {
  test('usa los datos que hay y deja vacío lo que falta', () => {
    const row = buildRow(provider, 'big-1');
    expect(row.capabilities).toEqual(['tools', 'audio']);
    expect(row.context).toBe(1000000);
    expect(row.source).toBe('xiaomi/mimo');
    expect(buildRow(provider, 'otro').source).toBe('');
    expect(buildRow(provider, 'otro').context).toBeUndefined();
  });
  test('la visión del proveedor solo se atribuye al modelo activo', () => {
    expect(buildRow(provider, 'vis-1').capabilities).toEqual(['vision']);
    expect(buildRow(provider, 'big-1').capabilities).not.toContain('vision');
  });

  // 08-12: Ember compactaba la conversación tras un «hola». La ventana que se
  // usa entonces es la del proveedor por defecto (32 768 desde la decisión del
  // 10-12), y el selector tiene que decirlo en vez de enseñar «—» como si no
  // hubiera nada que contar.
  test('una ventana desconocida se marca, y una del proveedor no', () => {
    const withoutWindow: ProviderModelData = {
      id: 'openrouter',
      contextSize: 32768,
      contextIsDefault: true,
      modelContextSizes: { 'con-ventana': 1048576 },
    };
    expect(buildRow(withoutWindow, 'sin-ventana').contextUnknown).toBe(true);
    expect(buildRow(withoutWindow, 'con-ventana').contextUnknown).toBe(false);

    // Un proveedor que dice SU ventana (un llama.cpp configurado a 350k) no
    // está «desconocido»: la sabe, y es la de todos sus modelos.
    const known: ProviderModelData = {
      id: 'local',
      contextSize: 350_000,
      contextIsDefault: false,
      modelContextSizes: {},
    };
    expect(buildRow(known, 'modelo').contextUnknown).toBe(false);

    // Y sin que el servidor lo diga, nadie afirma que falte: se calla.
    expect(buildRow({ id: 'x' }, 'modelo').contextUnknown).toBe(false);
  });
});

describe('filterRows', () => {
  const rows: ModelRow[] = [buildRow(provider, 'vis-1'), buildRow(provider, 'big-1'), buildRow(provider, 'otro')];
  test('sin búsqueda devuelve todo', () => {
    expect(filterRows(rows, '  ')).toHaveLength(3);
  });
  test('por nombre o id', () => {
    expect(filterRows(rows, 'BIG').map((r) => r.id)).toEqual(['big-1']);
  });
  test('por capacidad, con y sin tilde', () => {
    expect(filterRows(rows, 'visión').map((r) => r.id)).toEqual(['vis-1']);
    expect(filterRows(rows, 'vision').map((r) => r.id)).toEqual(['vis-1']);
    expect(filterRows(rows, 'herramientas').map((r) => r.id)).toEqual(['big-1']);
    expect(filterRows(rows, 'tools audio').map((r) => r.id)).toEqual(['big-1']);
  });
  test('por fuente', () => {
    expect(filterRows(rows, 'xiaomi').map((r) => r.id)).toEqual(['big-1']);
  });
  test('todas las palabras deben cumplirse', () => {
    expect(filterRows(rows, 'vision big')).toHaveLength(0);
  });
  test('capabilityForWord', () => {
    expect(capabilityForWord('Visión')).toBe('vision');
    expect(capabilityForWord('xyz')).toBeNull();
  });
});

describe('formatContext', () => {
  test('casos habituales', () => {
    expect(formatContext(128000)).toBe('128k');
    expect(formatContext(131072)).toBe('128k');
    expect(formatContext(200000)).toBe('200k');
    expect(formatContext(1000000)).toBe('1M');
    expect(formatContext(1048576)).toBe('1M');
    expect(formatContext(2000000)).toBe('2M');
    expect(formatContext(512)).toBe('512');
  });
  test('sin dato', () => {
    expect(formatContext(undefined)).toBe('—');
    expect(formatContext(0)).toBe('—');
  });
});

describe('formatPrice', () => {
  test('desconocido', () => {
    expect(formatPrice(undefined)).toBe('desconocido');
    expect(formatPrice({})).toBe('desconocido');
  });
  test('entrada y salida', () => {
    expect(formatPrice({ input: 0.15, output: 0.6 })).toBe('$0.15 / $0.6');
    expect(formatPrice({ input: 3, output: 15 })).toBe('$3 / $15');
    expect(formatPrice({ input: 0, output: 0 })).toBe('$0 / $0');
    expect(formatPrice({ input: 1 })).toBe('$1 / ?');
  });
});

describe('favoriteRows', () => {
  test('junta favoritos de varios proveedores y descarta los de proveedores ausentes', () => {
    const other: ProviderModelData = { id: 'p2', label: 'Otro' };
    const rows = favoriteRows(
      [{ provider: 'p2', model: 'm' }, { provider: 'p1', model: 'big-1' }, { provider: 'zz', model: 'x' }],
      [provider, other],
    );
    expect(rows.map((r) => `${r.providerId}:${r.id}`)).toEqual(['p2:m', 'p1:big-1']);
  });
});

describe('capacidades y precio que manda el servidor', () => {
  test('el vídeo es una capacidad y el buscador la entiende', () => {
    const row = buildRow({ id: 'x', modelCapabilities: { m: ['vision', 'audio', 'video', 'tools'] } }, 'm');
    expect(row.capabilities).toEqual(['vision', 'audio', 'video', 'tools']);
    expect(CAPABILITY_LABELS.video).toBe('Vídeo');
  });
});

// What Mistral's /v1/models actually answers with, next to the ones that chat.
const MISTRAL_MODELS = [
  'mistral-large-latest',
  'devstral-medium-latest',
  'pixtral-large-latest',
  'ministral-8b-latest',
  'mistral-embed',
  'mistral-ocr-latest',
  'mistral-moderation-latest',
  'voxtral-mini-tts-2603',
  'voxtral-mini-transcribe-2507',
];

// Un catálogo mixto como el que sirve un proveedor de verdad: chat junto a
// embeddings, voz, reconocimiento del habla y rerankers.
const MIXED_MODELS = [
  'mimo-v2.6-flash',
  'mimo-v2.5-pro',
  'mimo-v2.5-asr',
  'mimo-v2.5-tts',
  'cohere-rerank-v3.5',
  'jina-reranker-v2',
  'bge-reranker-v2-m3',
  'text-embedding-3-large',
];

describe('qué modelos pueden charlar', () => {
  test('el nombre delata a los que no, cuando nadie más lo dice', () => {
    const kindOf = (model: string) => buildRow({ id: 'mistral' }, model).kind;
    expect(kindOf('mistral-embed')).toBe('embedding');
    expect(kindOf('mistral-ocr-latest')).toBe('ocr');
    expect(kindOf('mistral-moderation-latest')).toBe('moderation');
    expect(kindOf('voxtral-mini-tts-2603')).toBe('speech');
    expect(kindOf('voxtral-mini-transcribe-2507')).toBe('transcription');
  });

  test('un catálogo mixto: los que no charlan no llegan a la lista, y ninguno de chat se pierde', () => {
    const rows = MIXED_MODELS.map((model) => buildRow({ id: 'mixto' }, model));
    expect(chatModelRows(rows).map((row) => row.id)).toEqual(['mimo-v2.6-flash', 'mimo-v2.5-pro']);
    // «Mostrar todos» los devuelve: el filtro no borra nada, solo elige.
    expect(visibleModelRows(rows, true).map((row) => row.id)).toEqual(MIXED_MODELS);
  });

  test('un modelo de chat lo es por defecto: el nombre no basta para esconderlo', () => {
    for (const model of ['mistral-large-latest', 'devstral-medium-latest', 'pixtral-large-latest', 'ministral-8b-latest']) {
      expect(listedKind(model)).toBe('chat');
    }
    // Palabras que suenan a otra cosa pero nombran modelos que charlan.
    expect(listedKind('gpt-4o-audio-preview')).toBe('chat');
    expect(listedKind('qwen2.5-coder-32b')).toBe('chat');
  });

  test('el tipo que resuelve el servidor manda sobre el nombre', () => {
    expect(listedKind('text-mistral-latest', { declared: 'embedding' })).toBe('embedding');
    // `chat` es también lo que resuelve un modelo que nadie describe, así que
    // por sí solo no basta para enseñar un id que se delata a sí mismo.
    expect(listedKind('mistral-embed', { declared: 'chat' })).toBe('embedding');
  });

  test('el que pinta no se cuela en la lista de chat aunque su nombre no lo delate', () => {
    // OpenRouter declara `output_modalities: ["image","text"]` para
    // google/gemini-nano-banana-3 (08-12) y el servidor lo manda como `image`.
    // Ni su nombre ni sus capacidades lo delatan —declara herramientas y
    // razonamiento—, así que sin el tipo del servidor se ofrecía para charlar.
    const provider: ProviderModelData = {
      id: 'openrouter',
      modelTypes: { 'google/gemini-nano-banana-3': 'image' },
      modelCapabilities: { 'google/gemini-nano-banana-3': ['tools', 'reasoning'] },
    };
    const rows = ['google/gemini-nano-banana-3', 'openai/gpt-5.4'].map((model) =>
      buildRow(provider, model),
    );
    expect(rows[0].kind).toBe('image');
    expect(chatModelRows(rows).map((row) => row.id)).toEqual(['openai/gpt-5.4']);
    // «Mostrar todos» lo devuelve: no desaparece del proveedor, solo del chat.
    expect(visibleModelRows(rows, true).map((row) => row.id)).toEqual([
      'google/gemini-nano-banana-3',
      'openai/gpt-5.4',
    ]);
  });

  test('una capacidad que solo tiene un modelo de chat manda sobre todo lo demás', () => {
    expect(listedKind('mistral-embed', { capabilities: ['tools'] })).toBe('chat');
    expect(listedKind('whisper-1', { capabilities: ['reasoning'] })).toBe('chat');
  });

  test('por defecto se esconden los que no charlan, y «mostrar todos» los devuelve', () => {
    const rows = MISTRAL_MODELS.map((model) => buildRow({ id: 'mistral' }, model));
    expect(chatModelRows(rows).map((r) => r.id)).toEqual([
      'mistral-large-latest',
      'devstral-medium-latest',
      'pixtral-large-latest',
      'ministral-8b-latest',
    ]);
    expect(visibleModelRows(rows, false).map((r) => r.id)).toEqual(chatModelRows(rows).map((r) => r.id));
    expect(visibleModelRows(rows, true).map((r) => r.id)).toEqual(MISTRAL_MODELS);
  });
});

describe('de qué tipo es lo que ofrece cada selector', () => {
  // El servidor resuelve el tipo desde lo que el modelo declara: un whisper
  // recibe audio y escribe texto, así que su tipo es `transcription` y no se
  // ofrece para charlar (08-12).
  const openrouter: ProviderModelData = {
    id: 'openrouter',
    modelTypes: {
      'openai/whisper-large-v3': 'transcription',
      'mistral-embed': 'embedding',
      'voxtral-mini-tts': 'speech',
      'openai/gpt-5.4': 'chat',
    },
  };
  const everything = [
    'openai/whisper-large-v3',
    'mistral-embed',
    'voxtral-mini-tts',
    'openai/gpt-5.4',
    'meta/muse-ember-1.1:free',
  ];

  test('el oído solo ve lo que transcribe', () => {
    expect(modelsOfKind(openrouter, everything, 'transcription')).toEqual([
      'openai/whisper-large-v3',
    ]);
  });

  test('el chat ve los de chat, y el que nadie describe sigue siendo de chat', () => {
    expect(modelsOfKind(openrouter, everything, 'chat')).toEqual([
      'openai/gpt-5.4',
      'meta/muse-ember-1.1:free',
    ]);
  });

  test('la voz y los embeddings ven los suyos', () => {
    expect(modelsOfKind(openrouter, everything, 'speech')).toEqual(['voxtral-mini-tts']);
    expect(modelsOfKind(openrouter, everything, 'embedding')).toEqual(['mistral-embed']);
  });

  test('«mostrar todos» devuelve la lista entera, en su orden', () => {
    expect(modelsOfKind(openrouter, everything, 'chat', true)).toEqual(everything);
  });

  test('el tipo que declara el servidor manda sobre lo que el nombre sugiere', () => {
    // Un id que no delata nada entra donde el servidor dice, y no donde no.
    const declared: ProviderModelData = { id: 'x', modelTypes: { 'custom-ear': 'transcription' } };
    expect(modelsOfKind(declared, ['custom-ear'], 'transcription')).toEqual(['custom-ear']);
    expect(modelsOfKind(declared, ['custom-ear'], 'chat')).toEqual([]);
  });
});

describe('de dónde salen las capacidades y el contexto de una fila', () => {
  // El servidor rellena huecos desde la entrada de OTRO proveedor del catálogo y
  // lo dice en `source`. Los números, entonces, siguen siendo los del proveedor
  // de la fila: si no los tiene, la fila enseña «—», no los del vecino.
  const mistral: ProviderModelData = {
    id: 'mistral',
    modelContextSizes: { 'codestral-latest': 256000 },
    modelCapabilities: { 'codestral-latest': ['tools'] },
    modelMetadataSource: { 'codestral-latest': 'nano-gpt/codestral-latest' },
  };
  const nanoGpt: ProviderModelData = {
    id: 'nano-gpt',
    modelContextSizes: { 'codestral-latest': 128000 },
    modelCapabilities: { 'codestral-latest': ['vision'] },
  };

  test('la fuente se sigue enseñando, pero los números son del proveedor de la fila', () => {
    const own = buildRow(mistral, 'codestral-latest');
    expect(own.source).toBe('nano-gpt/codestral-latest');
    expect(own.context).toBe(256000);
    expect(own.capabilities).toEqual(['tools']);

    const borrowed = buildRow(nanoGpt, 'codestral-latest');
    expect(borrowed.source).toBe('');
    expect(borrowed.context).toBe(128000);
    expect(borrowed.capabilities).toEqual(['vision']);
  });

  test('un modelo sin datos propios no hereda los del otro proveedor', () => {
    const bare: ProviderModelData = { id: 'prima', modelMetadataSource: { 'codestral-latest': 'nano-gpt/codestral-latest' } };
    const row = buildRow(bare, 'codestral-latest');
    expect(row.context).toBeUndefined();
    expect(row.capabilities).toEqual([]);
  });
});

// 06-12: el selector seguía ofreciendo `inkling-2-mini` como activo del
// proveedor local aunque llama-server ya sirviera `qwen4-35b-a3b`. Lo que el
// servidor publica sale de `providers.json` y nada lo borra cuando el de detrás
// se reinicia con otro modelo; lo que sirve de verdad lo dice su `/v1/models`.
describe('lo que el servidor sirve de verdad', () => {
  const local: ProviderModelData = {
    id: 'local',
    label: 'Local',
    activeModel: 'inkling-2-mini',
    servedModels: ['qwen4-35b-a3b'],
  };

  test('una fila que el servidor no sirve lo dice, y no se ofrece para charlar', () => {
    expect(buildRow(local, 'inkling-2-mini').served).toBe(false);
    expect(buildRow(local, 'qwen4-35b-a3b').served).toBe(true);
    const rows = ['inkling-2-mini', 'qwen4-35b-a3b'].map((model) => buildRow(local, model));
    expect(chatModelRows(rows).map((row) => row.id)).toEqual(['qwen4-35b-a3b']);
    // «Mostrar todos» la devuelve, marcada: no se borra, se deja de ofrecer.
    expect(visibleModelRows(rows, true).map((row) => row.id)).toEqual(['inkling-2-mini', 'qwen4-35b-a3b']);
  });

  test('el activo guardado que ya no está se avisa, con lo que sí está', () => {
    expect(activeModelMissing(local)).toEqual({ active: 'inkling-2-mini', served: ['qwen4-35b-a3b'] });
    expect(activeModelMissing({ ...local, activeModel: 'qwen4-35b-a3b' })).toBeNull();
  });

  test('un proveedor que no contesta, o que no es local, no avisa de nada', () => {
    // Sin `servedModels` nadie ha preguntado: «—» es honesto, una lista vacía no.
    expect(buildRow({ id: 'local' }, 'inkling-2-mini').served).toBeUndefined();
    expect(activeModelMissing({ id: 'local', activeModel: 'inkling-2-mini' })).toBeNull();
    expect(chatModelRows([buildRow({ id: 'local' }, 'inkling-2-mini')])).toHaveLength(1);
  });

  test('una lista servida vacía es un servidor que no contesta, no un catálogo muerto', () => {
    const silent: ProviderModelData = { id: 'local', activeModel: 'x', servedModels: [] };
    expect(buildRow(silent, 'x').served).toBeUndefined();
    expect(activeModelMissing(silent)).toBeNull();
  });
});

describe('un modelo que nadie describe (lote 195)', () => {
  // El servidor dice en `untypedModels` los ids que no describe nadie: ni la
  // mano de la persona, ni el catálogo, ni el proveedor. Se quedan en el chat
  // —esconder uno que probablemente charle es peor— y la fila lo dice. Los ids
  // llevan a propósito palabras que el nombre leería como otra cosa
  // (`whisper`, `flux`): es justo el caso en que la palabra del servidor tiene
  // que mandar sobre la heurística del nombre.
  const provider: ProviderModelData = {
    id: 'openrouter',
    modelTypes: { 'openai/gpt-5.4': 'chat' },
    untypedModels: ['acme/mystery-1', 'acme/flux-9', 'acme/whisper-mini'],
  };

  test('la fila sale marcada', () => {
    expect(buildRow(provider, 'acme/mystery-1').kindUnknown).toBe(true);
    expect(buildRow(provider, 'openai/gpt-5.4').kindUnknown).toBeUndefined();
  });

  test('su nombre no lo esconde del chat, aunque suene a otra cosa', () => {
    const rows = [
      buildRow(provider, 'openai/gpt-5.4'),
      buildRow(provider, 'acme/mystery-1'),
      buildRow(provider, 'acme/flux-9'),
      buildRow(provider, 'acme/whisper-mini'),
    ];
    expect(chatModelRows(rows).map((row) => row.id)).toEqual([
      'openai/gpt-5.4',
      'acme/mystery-1',
      'acme/flux-9',
      'acme/whisper-mini',
    ]);
  });

  test('el selector de chat los ofrece y los demás no', () => {
    const models = ['openai/gpt-5.4', 'acme/whisper-mini'];
    expect(modelsOfKind(provider, models, 'chat')).toEqual(models);
    expect(modelsOfKind(provider, models, 'transcription')).toEqual([]);
    expect(modelsOfKind(provider, models, 'image')).toEqual([]);
  });
});
