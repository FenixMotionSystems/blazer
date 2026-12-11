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
  return parseModelEntries(data);
}

/** The same validation over a value that is already parsed: what a server
 *  answers goes through it too, so a list comes out the same either way. */
export function parseModelEntries(data: unknown): ModelRef[] {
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

/** Lo que el servidor contesta sobre los modelos marcados con la estrella
 *  (lote 206, decisión 5.3). */
export interface FavoritesAnswer {
  favorites: ModelRef[];
  /** Si alguien ha marcado algo alguna vez allí. `false` es la invitación a
   *  subir lo que este navegador recuerda: la migración. Sin esta mitad, «no hay
   *  ninguno» y «nadie ha mirado todavía» serían la misma respuesta, y un
   *  segundo aparato resucitaría una lista que el primero borró. */
  stored: boolean;
}

/** Lee la respuesta del servidor. `null` cuando no se entiende: una respuesta
 *  que no se entiende no puede pisar la caché. */
export function parseFavoritesAnswer(data: unknown): FavoritesAnswer | null {
  if (typeof data !== 'object' || data === null) return null;
  const { favorites, stored } = data as Record<string, unknown>;
  if (!Array.isArray(favorites) || typeof stored !== 'boolean') return null;
  return { favorites: parseModelEntries(favorites), stored };
}

/** Qué hacer con las dos listas cuando el servidor contesta.
 *
 *  Con lista guardada, manda el servidor: es la misma en todos los aparatos, y
 *  la del navegador es solo lo último que este vio. Sin nada guardado todavía,
 *  el primer navegador que pregunta sube lo que tiene —una vez— y a partir de
 *  ahí la lista es la del servidor. */
export function favoritesPlan(
  local: ModelRef[],
  answer: FavoritesAnswer,
): { favorites: ModelRef[]; upload: boolean } {
  if (answer.stored) return { favorites: answer.favorites, upload: false };
  return { favorites: local, upload: local.length > 0 };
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
