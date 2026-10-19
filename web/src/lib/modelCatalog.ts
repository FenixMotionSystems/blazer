// Lógica pura del modal de modelos: filas con sus datos, búsqueda por texto y
// por capacidad, y formato de contexto y precio. Sin Svelte para poder probarla.

import type { ModelRef } from '$lib/modelFavorites';
import { sameModel } from '$lib/modelFavorites';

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
  /** De dónde salen los datos del modelo; vacío si el servidor no lo dice. */
  source: string;
  capabilities: Capability[];
  context?: number;
  price?: ModelPrice;
}

/** Lo que el servidor manda por proveedor y que el modal puede usar. Todo opcional. */
export interface ProviderModelData {
  id: string;
  label?: string;
  activeModel?: string;
  visionSupported?: boolean;
  modelContextSizes?: Record<string, number>;
  modelMetadataSource?: Record<string, string>;
  modelCapabilities?: Record<string, string[]>;
  modelPricing?: Record<string, ModelPrice>;
}

const KNOWN_CAPABILITIES = Object.keys(CAPABILITY_LABELS) as Capability[];

export function normalizeText(value: string): string {
  return value.normalize('NFD').replace(/[̀-ͯ]/g, '').toLowerCase().trim();
}

export function buildRow(provider: ProviderModelData, model: string): ModelRow {
  const declared = (provider.modelCapabilities?.[model] ?? []).filter((c): c is Capability =>
    (KNOWN_CAPABILITIES as string[]).includes(c),
  );
  const capabilities = [...declared];
  // El servidor solo dice si el modelo activo del proveedor ve imágenes.
  if (provider.visionSupported && provider.activeModel === model && !capabilities.includes('vision')) {
    capabilities.unshift('vision');
  }
  const context = provider.modelContextSizes?.[model];
  return {
    providerId: provider.id,
    providerLabel: provider.label || provider.id,
    id: model,
    source: provider.modelMetadataSource?.[model] ?? '',
    capabilities,
    context: typeof context === 'number' && context > 0 ? context : undefined,
    price: provider.modelPricing?.[model],
  };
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
    const haystack = normalizeText(`${row.id} ${row.source}`);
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
