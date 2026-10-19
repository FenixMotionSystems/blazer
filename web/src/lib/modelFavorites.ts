export interface ModelRef {
  provider: string;
  model: string;
}

export const FAVORITES_KEY = 'blazer.modelFavorites';
export const RECENTS_KEY = 'blazer.modelRecents';
export const MAX_RECENTS = 5;

export function sameModel(a: ModelRef, b: ModelRef): boolean {
  return a.provider === b.provider && a.model === b.model;
}

function isNonEmptyString(value: unknown): value is string {
  return typeof value === 'string' && value.trim() !== '';
}

/** Parsea una lista de modelos guardada como JSON. Descarta entradas inválidas y duplicados. */
export function parseModelList(raw: string | null | undefined): ModelRef[] {
  if (typeof raw !== 'string' || raw === '') return [];
  let data: unknown;
  try {
    data = JSON.parse(raw);
  } catch {
    return [];
  }
  if (!Array.isArray(data)) return [];

  const out: ModelRef[] = [];
  for (const entry of data) {
    if (typeof entry !== 'object' || entry === null) continue;
    const { provider, model } = entry as Record<string, unknown>;
    if (!isNonEmptyString(provider) || !isNonEmptyString(model)) continue;
    const ref: ModelRef = { provider, model };
    if (out.some((existing) => sameModel(existing, ref))) continue;
    out.push(ref);
  }
  return out;
}

/** Quita el modelo si ya está en la lista; si no está, lo añade al final. Devuelve lista nueva. */
export function toggleFavorite(list: ModelRef[], ref: ModelRef): ModelRef[] {
  if (list.some((item) => sameModel(item, ref))) {
    return list.filter((item) => !sameModel(item, ref)).map((item) => ({ ...item }));
  }
  return [...list.map((item) => ({ ...item })), { provider: ref.provider, model: ref.model }];
}

export function isFavorite(list: ModelRef[], ref: ModelRef): boolean {
  return list.some((item) => sameModel(item, ref));
}

/** Pone el modelo al principio de recientes, sin duplicar, máximo MAX_RECENTS. Devuelve lista nueva. */
export function pushRecent(list: ModelRef[], ref: ModelRef): ModelRef[] {
  const head = { provider: ref.provider, model: ref.model };
  const rest = list.filter((item) => !sameModel(item, ref)).map((item) => ({ ...item }));
  return [head, ...rest].slice(0, MAX_RECENTS);
}

/** Con favoritos, muestra favoritos; sin ellos, muestra recientes. */
export function menuModels(
  favorites: ModelRef[],
  recents: ModelRef[],
): { kind: 'favorites' | 'recents'; items: ModelRef[] } {
  if (favorites.length > 0) return { kind: 'favorites', items: favorites };
  return { kind: 'recents', items: recents };
}
