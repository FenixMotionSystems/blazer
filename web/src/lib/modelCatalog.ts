// Lógica pura del modal de modelos: filas con sus datos, qué modelos pueden
// charlar, búsqueda por texto y por capacidad, y formato de contexto y precio.
// Sin Svelte para poder probarla.

import type { ModelRef } from '$lib/modelFavorites';
import { sameModel } from '$lib/modelFavorites';
import { uniqueBy } from '$lib/unique';
import type { BackendProvider } from '$lib/types';

export type Capability = 'vision' | 'audio' | 'video' | 'tools' | 'reasoning';

export const CAPABILITY_LABELS: Record<Capability, string> = {
  vision: 'Visión',
  audio: 'Audio',
  video: 'Vídeo',
  tools: 'Herramientas',
  reasoning: 'Razonamiento',
};

/** Palabras (sin tildes, en minúscula) que el buscador entiende como cada capacidad. */
const CAPABILITY_ALIASES: Record<Capability, string[]> = {
  vision: ['vision', 'imagen', 'imagenes', 'image', 'images'],
  tools: ['herramientas', 'herramienta', 'tools', 'tool', 'funciones'],
  audio: ['audio', 'voz'],
  video: ['video', 'videos'],
  reasoning: ['razonamiento', 'reasoning', 'thinking'],
};

export interface ModelPrice {
  /** Dólares por millón de tokens de entrada. */
  input?: number;
  /** Dólares por millón de tokens de salida. */
  output?: number;
}

export interface ModelRow {
  providerId: string;
  providerLabel: string;
  id: string;
  /** The name a person gave it, when it is a card of another model. */
  name?: string;
  /** De dónde salen los datos del modelo; vacío si el servidor no lo dice. */
  source: string;
  /** Qué es el modelo. Solo `chat` puede sostener una conversación. */
  kind: ListedKind;
  /** Nadie describe este modelo (lote 195): va en la lista de chat, marcado
   *  «tipo desconocido», en vez de desaparecer de todas. */
  kindUnknown?: boolean;
  capabilities: Capability[];
  context?: number;
  /** True when the window shown is the provider's generic default because
   *  nobody said what this model's is. The picker says so instead of letting the
   *  conversation be compacted early in silence (Ember, 08-12). */
  contextUnknown?: boolean;
  price?: ModelPrice;
  /** Whether the endpoint admits to serving it. Undefined when nobody asked. */
  served?: boolean;
}

/**
 * What a listed model is, as far as picking the model for a chat goes. The
 * server's `ModelKind` (`chat`, `image`, `video`, `speech`, `embedding`,
 * `transcription`) is the base; OCR, moderation and rerankers are split out
 * because they are what the picker must hide and the catalogue files them as
 * `chat` (text in, text out), so a non-chat kind from the server would not
 * catch them.
 */
export type ListedKind =
  | 'chat'
  | 'image'
  | 'video'
  | 'speech'
  | 'embedding'
  | 'ocr'
  | 'moderation'
  | 'transcription'
  | 'rerank';

/** The kinds the server can name. Everything else falls to the name. */
const DECLARED_NON_CHAT: readonly string[] = [
  'image',
  'video',
  'speech',
  'embedding',
  'transcription',
];

/**
 * Last resort: the model's own name, for the models nobody describes. Hiding a
 * model that CAN chat is the mistake this list must never make, so it holds
 * only families whose names cannot be anything else — no generic words like
 * "audio", "code" or "image". Tokens are matched whole (the id is split on
 * `-`, `_`, `.`, `/`, `:` and spaces) and a token may extend the pattern
 * (`embed` covers `embeddings`); `fragments` catch families whose names carry a
 * separator inside them (`dall-e-3`).
 */
const NON_CHAT_TOKENS: ReadonlyArray<readonly [ListedKind, readonly string[]]> = [
  ['embedding', ['embed', 'embedding', 'bge', 'gte', 'voyage', 'e5']],
  // `rerank` cubre `reranker`: el prefijo también vale.
  ['rerank', ['rerank']],
  ['ocr', ['ocr']],
  ['moderation', ['moderation']],
  ['speech', ['tts', 'playht', 'speech']],
  // `asr` es como firman el reconocimiento del habla varios proveedores
  // (Xiaomi, por ejemplo); la familia de OpenAI dice `whisper`/`transcribe`.
  ['transcription', ['transcribe', 'transcription', 'whisper', 'stt', 'asr']],
  ['image', ['dalle', 'sdxl', 'flux', 'imagen', 'seedream']],
  ['video', ['sora', 'veo', 'kling', 'runway', 'seedance', 'hailuo']],
];

const NON_CHAT_FRAGMENTS: ReadonlyArray<readonly [ListedKind, readonly string[]]> = [
  ['image', ['dall-e', 'stable-diffusion', 'gpt-image']],
];

/** The kind a model's name points at, or `chat` when it names nothing. */
function kindFromName(model: string): ListedKind {
  const id = model.toLowerCase();
  const tokens = id.split(/[^a-z0-9]+/).filter(Boolean);
  for (const [kind, patterns] of NON_CHAT_TOKENS) {
    if (patterns.some((pattern) => tokens.some((token) => token === pattern || token.startsWith(pattern)))) {
      return kind;
    }
  }
  for (const [kind, patterns] of NON_CHAT_FRAGMENTS) {
    if (patterns.some((pattern) => id.includes(pattern))) return kind;
  }
  return 'chat';
}

/**
 * What `model` is, trusting whoever knows it best: a non-chat kind the server
 * resolved (a hand-written override or the catalogue) is authoritative, and so
 * is a capability only a chat model has. `chat` from the server is NOT: it is
 * also what a model nobody describes resolves to, which is exactly when the
 * name has to answer.
 */
export function listedKind(
  model: string,
  options: { declared?: string | null; capabilities?: readonly string[] } = {},
): ListedKind {
  const declared = options.declared?.trim().toLowerCase();
  if (declared && DECLARED_NON_CHAT.includes(declared)) return declared as ListedKind;
  // No embedding, OCR, moderation or voice model calls tools or reasons.
  const capabilities = options.capabilities ?? [];
  if (capabilities.includes('tools') || capabilities.includes('reasoning')) return 'chat';
  return kindFromName(model);
}

/** Lo que el servidor manda por proveedor y que el modal puede usar. Todo
 *  opcional. */
export interface ProviderModelData {
  id: string;
  label?: string;
  activeModel?: string;
  /** What the endpoint itself says it is serving right now (`/v1/models`), for
   *  a local llama.cpp. Absent when nobody answered — a provider that is down
   *  must not read as one that serves nothing. */
  servedModels?: string[];
  visionSupported?: boolean;
  /** The window the provider serves its active model with, and whether that
   *  number is the generic default (nothing describes the model) rather than a
   *  real ceiling somebody configured. */
  contextSize?: number;
  contextIsDefault?: boolean;
  modelContextSizes?: Record<string, number>;
  modelMetadataSource?: Record<string, string>;
  modelCapabilities?: Record<string, string[]>;
  modelPricing?: Record<string, ModelPrice>;
  modelTypes?: Record<string, string>;
  /** Los ids que nadie describe: ni la mano de la persona, ni el catálogo, ni
   *  lo que el proveedor declara (lote 195). El servidor los sigue ofreciendo
   *  para el chat — esconder un modelo que probablemente charle es peor — y
   *  esto es lo que deja marcarlo «tipo desconocido» en vez de presentar la
   *  suposición como un hecho. */
  untypedModels?: string[];
  modelVariants?: BackendProvider['modelVariants'];
}

const KNOWN_CAPABILITIES = Object.keys(CAPABILITY_LABELS) as Capability[];

export function normalizeText(value: string): string {
  return value.normalize('NFD').replace(/[̀-ͯ]/g, '').toLowerCase().trim();
}

/**
 * One row per model. Every number comes from THIS provider and only this one:
 * `source` may name another provider's catalogue entry (the server gap-fills
 * from it), but borrowing that entry's capabilities or context when this
 * provider has none would describe a different endpoint. No data is «—», which
 * is honest, and a chat model stays pickable either way.
 *
 * `capabilities` is the list the modal draws with the capability itself as the
 * key, so it comes out de-duplicated: a provider that announces one twice used
 * to take the whole app to the «500» page with `each_key_duplicate` (07-12).
 */
export function buildRow(provider: ProviderModelData, model: string): ModelRow {
  const declaredCapabilities = provider.modelCapabilities?.[model] ?? [];
  const capabilities = uniqueBy(
    declaredCapabilities.filter((c): c is Capability =>
      (KNOWN_CAPABILITIES as string[]).includes(c),
    ),
    (capability) => capability,
  );
  // El servidor solo dice si el modelo activo del proveedor ve imágenes.
  if (provider.visionSupported && provider.activeModel === model && !capabilities.includes('vision')) {
    capabilities.unshift('vision');
  }
  const context = provider.modelContextSizes?.[model];
  const served = servedState(provider, model);
  // El servidor es el único que puede decir que nadie describe un modelo: la
  // mano de la persona, el catálogo y la declaración del proveedor ya están
  // cruzados en su tabla. Sin esa palabra, el nombre decide (como siempre).
  const kindUnknown = (provider.untypedModels ?? []).includes(model);
  const name = provider.modelVariants?.[model]?.label?.trim();
  return {
    providerId: provider.id,
    providerLabel: provider.label || provider.id,
    id: model,
    ...(name ? { name } : {}),
    source: provider.modelMetadataSource?.[model] ?? '',
    ...(served === undefined ? {} : { served }),
    kind: listedKind(model, {
      declared: provider.modelTypes?.[model],
      capabilities: declaredCapabilities,
    }),
    ...(kindUnknown ? { kindUnknown: true } : {}),
    capabilities,
    context: typeof context === 'number' && context > 0 ? context : undefined,
    // Only the server can tell a real provider-wide ceiling from the generic
    // default; without its word, nothing is claimed.
    contextUnknown:
      provider.contextIsDefault === true && typeof context !== 'number',
    price: provider.modelPricing?.[model],
  };
}

/**
 * Whether the endpoint admits to serving this model, or nothing when nobody
 * asked.
 *
 * A llama-server that was restarted with another `-m` keeps every model its
 * `providers.json` lists: nothing removes them, and the picker went on offering
 * `inkling-2-mini` as the local provider's active model while the server served
 * `qwen4-35b-a3b` (06-12). An empty `servedModels` is a server that did not
 * answer, not one that serves nothing — saying «nothing» there would hide a
 * working catalogue behind one failed probe.
 */
export function servedState(provider: ProviderModelData, model: string): boolean | undefined {
  const served = provider.servedModels;
  if (!served?.length) return undefined;
  return served.includes(model);
}

/**
 * The saved active model, when the endpoint says it does not serve it. What to
 * offer instead comes along, so the notice can name a way out.
 */
export function activeModelMissing(
  provider: ProviderModelData,
): { active: string; served: string[] } | null {
  const active = provider.activeModel?.trim();
  if (!active || servedState(provider, active) !== false) return null;
  return { active, served: [...(provider.servedModels ?? [])] };
}

/** Las filas con las que se puede charlar: las únicas que el modal enseña.
 *
 *  A row the endpoint says it does not serve is not one of them: offering it is
 *  offering a call that cannot work. «Mostrar todos» still shows it, badged.
 *
 *  A row nobody describes stays too (lote 195): it is marked «unknown type» in
 *  the list and never guessed out by its name, because a model newer than
 *  every table is exactly the one a person is looking for. */
export function chatModelRows(rows: ModelRow[]): ModelRow[] {
  return rows.filter(
    (row) => (row.kind === 'chat' || row.kindUnknown === true) && row.served !== false,
  );
}

/** La lista que dibuja el modal: solo las de chat, o todas si se piden todas. */
export function visibleModelRows(rows: ModelRow[], showAll: boolean): ModelRow[] {
  return showAll ? rows : chatModelRows(rows);
}

/**
 * De qué tipo es cada id de una lista, con las mismas reglas que el modal.
 *
 * Un selector que sirve para una tarea enseña solo los ids de ese tipo: el
 * chat (y el título, la decisión y el FIM) los de chat, el oído los de
 * transcripción, la voz los de voz. `showAll` es la salida: la lista entera,
 * en el orden en que el proveedor la anuncia, para cuando el tipo resuelto no
 * es el que la persona sabe.
 *
 * El tipo sale de lo que el servidor resolvió (`modelTypes`, que es la
 * declaración del proveedor y el catálogo), no del id; un modelo que nadie
 * describe lo dice el servidor en `untypedModels` y va en el de chat, marcado.
 */
export function modelsOfKind(
  provider: ProviderModelData,
  models: readonly string[],
  kind: ListedKind,
  showAll = false,
): string[] {
  if (showAll) return [...models];
  const unique = uniqueBy([...models], (model) => model);
  // Chat is also where a model nobody describes goes (lote 195). The server
  // said so; its name cannot overrule that, because the name is exactly what
  // is missing.
  const untyped = provider.untypedModels ?? [];
  return unique.filter((model) => {
    // The server's «nobody describes it» beats the name: it is the one word
    // that is not a guess, and every selector but chat leaves the model out.
    // The way back is the hand: Settings → Model data sets its type, and the
    // server stops calling it untyped.
    if (untyped.includes(model)) return kind === 'chat';
    return (
      listedKind(model, {
        declared: provider.modelTypes?.[model],
        capabilities: provider.modelCapabilities?.[model],
      }) === kind
    );
  });
}

/** Capacidad a la que apunta una palabra de búsqueda, si es una. */
export function capabilityForWord(word: string): Capability | null {
  const w = normalizeText(word);
  if (!w) return null;
  for (const cap of KNOWN_CAPABILITIES) {
    if (CAPABILITY_ALIASES[cap].includes(w)) return cap;
  }
  return null;
}

/**
 * Todas las palabras de la búsqueda tienen que cumplirse: o están en el nombre,
 * el id o la fuente, o nombran una capacidad que el modelo tiene.
 */
export function filterRows(rows: ModelRow[], query: string): ModelRow[] {
  const words = normalizeText(query).split(/\s+/).filter(Boolean);
  if (words.length === 0) return rows;
  return rows.filter((row) => {
    const haystack = normalizeText(`${row.name ?? ''} ${row.id} ${row.source}`);
    return words.every((word) => {
      const cap = capabilityForWord(word);
      if (cap && row.capabilities.includes(cap)) return true;
      return haystack.includes(word);
    });
  });
}

function trimDecimal(n: number): string {
  return String(Math.round(n * 10) / 10);
}

/** 128000 → «128k», 131072 → «128k», 1000000 → «1M». Sin dato: «—». */
export function formatContext(tokens: number | undefined): string {
  if (!tokens || tokens <= 0) return '—';
  if (tokens >= 1_000_000) {
    return `${trimDecimal(tokens % 1_048_576 === 0 ? tokens / 1_048_576 : tokens / 1_000_000)}M`;
  }
  if (tokens >= 1000 && tokens % 1000 === 0) return `${tokens / 1000}k`;
  if (tokens >= 1024 && tokens % 1024 === 0) return `${tokens / 1024}k`;
  if (tokens >= 1000) return `${Math.round(tokens / 1000)}k`;
  return String(tokens);
}

function formatUsd(value: number): string {
  if (value === 0) return '$0';
  const digits = value < 1 ? 2 : value < 10 ? 2 : 1;
  const text = value.toFixed(digits).replace(/\.?0+$/, '');
  return `$${text}`;
}

/** «$0.15 / $0.6» por millón de tokens (entrada / salida), o «desconocido». */
export function formatPrice(price: ModelPrice | undefined): string {
  if (!price) return 'desconocido';
  const hasIn = typeof price.input === 'number' && price.input >= 0;
  const hasOut = typeof price.output === 'number' && price.output >= 0;
  if (!hasIn && !hasOut) return 'desconocido';
  const i = hasIn ? formatUsd(price.input as number) : '?';
  const o = hasOut ? formatUsd(price.output as number) : '?';
  return `${i} / ${o}`;
}

/** Los modelos favoritos de los proveedores dados, en el orden en que se marcaron. */
export function favoriteRows(
  favorites: ModelRef[],
  providers: ProviderModelData[],
): ModelRow[] {
  const rows: ModelRow[] = [];
  for (const ref of favorites) {
    const provider = providers.find((p) => p.id === ref.provider);
    if (!provider) continue;
    const row = buildRow(provider, ref.model);
    if (!rows.some((r) => sameModel({ provider: r.providerId, model: r.id }, ref))) rows.push(row);
  }
  return rows;
}
