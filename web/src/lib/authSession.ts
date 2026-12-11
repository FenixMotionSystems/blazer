// Lo que la pestaña hace con el token que lleva: renovarlo mientras se usa y
// anularlo al salir.
//
// Está aquí, fuera del store, porque es lo único de esto que se puede probar sin
// un navegador: la decisión de si toca renovar, y las dos llamadas al servidor
// con su `fetch` delante. El store pone el temporizador y guarda el token.

/** Cada cuánto mira la pestaña si toca renovar. */
export const RENEW_EVERY_MS = 30 * 60 * 1000;

/** Sin señales de vida en este rato, la sesión no se renueva: no la está usando
 *  nadie, y una pestaña olvidada no debe mantener viva una sesión para siempre. */
export const RENEW_IDLE_MS = 60 * 60 * 1000;

/**
 * Si toca renovar ahora.
 *
 * Tres condiciones y ninguna adivinanza: la pestaña se ve (una pestaña en
 * segundo plano no es alguien usando Blazer), hubo señales de vida hace poco, y
 * hay un token que renovar.
 */
export function renewalDue(now: {
  visible: boolean;
  hasToken: boolean;
  lastActivity: number;
  now: number;
}): boolean {
  if (!now.visible || !now.hasToken) return false;
  return now.now - now.lastActivity <= RENEW_IDLE_MS;
}

/** El nuevo token, o `null` si el servidor no dio uno (respuesta sin cuerpo). */
export async function renewSession(
  base: string,
  token: string,
  fetchImpl: typeof fetch,
): Promise<{ token: string | null; refused: boolean }> {
  const res = await fetchImpl(`${base}/api/auth/refresh`, {
    method: 'POST',
    headers: { authorization: `Bearer ${token}` },
  });
  if (res.status === 401) return { token: null, refused: true };
  if (!res.ok) return { token: null, refused: false };
  const body = (await res.json().catch(() => ({}))) as { token?: string };
  return { token: body.token ?? null, refused: false };
}

/**
 * Anular el token en el servidor. Devuelve si el servidor lo dio por anulado.
 *
 * Un fallo de red no se propaga: la pestaña se va igual, y el token caducará
 * solo. Lo que no puede pasar es que alguien se quede dentro porque el servidor
 * no contestó.
 */
export async function revokeSession(
  base: string,
  token: string,
  fetchImpl: typeof fetch,
): Promise<boolean> {
  try {
    const res = await fetchImpl(`${base}/api/auth/logout`, {
      method: 'POST',
      headers: { authorization: `Bearer ${token}` },
      signal: AbortSignal.timeout(5000),
    });
    return res.ok;
  } catch {
    return false;
  }
}
