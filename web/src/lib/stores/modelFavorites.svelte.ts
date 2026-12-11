import {
  FAVORITES_KEY,
  RECENTS_KEY,
  favoritesPlan,
  parseFavoritesAnswer,
  parseModelList,
  pushRecent,
  toggleFavorite,
  type FavoritesAnswer,
  type ModelRef,
} from '$lib/modelFavorites';
import { conn, effectiveServerUrl, isServerMode, serverFetch } from '$lib/stores/connection.svelte';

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

/** Modelos favoritos y últimos usados, reactivos.
 *
 *  Los favoritos son del servidor (lote 206, decisión 5.3): los mismos en el
 *  móvil y en cualquier PC. Lo que hay aquí al importar es la caché de lo último
 *  que este navegador vio, para pintar el chip antes de que el servidor
 *  conteste; `syncModelFavorites` la cambia por la del servidor en cuanto la
 *  sabe. Los recientes siguen siendo de este navegador: son lo último que se usó
 *  aquí, no una preferencia. */
export const modelPrefs = $state({
  favorites: readKey(FAVORITES_KEY) as ModelRef[],
  recents: readKey(RECENTS_KEY) as ModelRef[],
});

function favoritesUrl(): string | null {
  if (!isServerMode(conn.config)) return null;
  const base = effectiveServerUrl();
  return base ? `${base}/api/model-favorites` : null;
}

/** Deja la lista en el servidor. Best-effort: el chip y la caché ya se han
 *  movido, y un servidor que no contesta no puede deshacer eso ni romper la
 *  pantalla. La próxima vez que pregunte, la lista del servidor manda. */
async function saveFavorites(list: ModelRef[]): Promise<void> {
  const url = favoritesUrl();
  if (!url) return;
  try {
    await serverFetch(url, {
      method: 'PUT',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ favorites: list }),
      signal: AbortSignal.timeout(5000),
    });
  } catch {
    // Sin guardar: se queda en la caché y el siguiente cambio lo reintenta.
  }
}

/** Una vuelta al servidor al abrir la app: se adopta su lista o se le entrega la
 *  que este navegador recuerda (la migración de 5.3). Se puede llamar más de una
 *  vez —una reconexión vuelve a preguntar—; la caché solo cambia cuando el
 *  servidor contesta algo que se entiende. */
export async function syncModelFavorites(): Promise<void> {
  const url = favoritesUrl();
  if (!url) return;
  let answer: FavoritesAnswer | null = null;
  try {
    const res = await serverFetch(url, { signal: AbortSignal.timeout(5000) });
    if (res.ok) answer = parseFavoritesAnswer(await res.json());
  } catch {
    // Servidor ausente: se queda la caché, y el próximo cambio vuelve a probar.
    return;
  }
  if (!answer) return;
  const plan = favoritesPlan(modelPrefs.favorites, answer);
  modelPrefs.favorites = plan.favorites;
  writeKey(FAVORITES_KEY, plan.favorites);
  if (plan.upload) await saveFavorites(plan.favorites);
}

export function toggleFavoriteModel(ref: ModelRef): void {
  modelPrefs.favorites = toggleFavorite(modelPrefs.favorites, ref);
  writeKey(FAVORITES_KEY, modelPrefs.favorites);
  void saveFavorites(modelPrefs.favorites);
}

export function noteModelUsed(ref: ModelRef): void {
  modelPrefs.recents = pushRecent(modelPrefs.recents, ref);
  writeKey(RECENTS_KEY, modelPrefs.recents);
}
