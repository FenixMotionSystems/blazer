import {
  FAVORITES_KEY,
  RECENTS_KEY,
  parseModelList,
  pushRecent,
  toggleFavorite,
  type ModelRef,
} from '$lib/modelFavorites';

function readKey(key: string): ModelRef[] {
  if (typeof localStorage === 'undefined') return [];
  try {
    return parseModelList(localStorage.getItem(key));
  } catch {
    return [];
  }
}

function writeKey(key: string, list: ModelRef[]): void {
  if (typeof localStorage === 'undefined') return;
  try {
    localStorage.setItem(key, JSON.stringify(list));
  } catch {
    // Modo privado o almacenamiento bloqueado: se queda solo en memoria.
  }
}

/** Modelos favoritos y últimos usados, reactivos. Se cargan de localStorage al importar. */
export const modelPrefs = $state({
  favorites: readKey(FAVORITES_KEY) as ModelRef[],
  recents: readKey(RECENTS_KEY) as ModelRef[],
});

export function toggleFavoriteModel(ref: ModelRef): void {
  modelPrefs.favorites = toggleFavorite(modelPrefs.favorites, ref);
  writeKey(FAVORITES_KEY, modelPrefs.favorites);
}

export function noteModelUsed(ref: ModelRef): void {
  modelPrefs.recents = pushRecent(modelPrefs.recents, ref);
  writeKey(RECENTS_KEY, modelPrefs.recents);
}
