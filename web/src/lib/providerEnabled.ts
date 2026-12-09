/**
 * Which providers take part in a choice (lote 163).
 *
 * A provider can be switched off without being deleted: its key and its
 * settings stay in `providers.json`, and the server stops routing anything to
 * it. The payload says which ones are off with `enabled: false` on the entry —
 * and leaves the field out entirely when the provider is on, so the JSON of an
 * enabled provider is exactly what it was before this existed.
 *
 * The rule is therefore `enabled !== false`, and it lives here, once, because
 * every list that offers a provider or one of its models has to ask the same
 * question: the model modal, the chip's short menu, the coder form, the agent
 * panel, the routing and research pickers, the local-slot panels. A picker that
 * writes the test by hand is how two surfaces start disagreeing about which
 * providers exist.
 *
 * The exception is Ajustes → Providers: that list is the one place a
 * switched-off provider must still be drawn, because the switch on its row is
 * the only way back.
 */

export interface ProviderEnabledFlag {
  /** `false` only when someone turned the provider off; absent means enabled. */
  enabled?: boolean;
}

/** True unless the server said otherwise. Absent, `null` and `undefined` are on. */
export function isProviderEnabled(provider: ProviderEnabledFlag | null | undefined): boolean {
  return provider?.enabled !== false;
}

/** The providers a picker may offer, in the order the server sent them. */
export function selectableProviders<T extends ProviderEnabledFlag>(
  providers: readonly T[] | null | undefined,
): T[] {
  return (providers ?? []).filter(isProviderEnabled);
}

/**
 * The routes the server documents, in the order it documents them. The note on
 * a switched-off provider names its fallen-back routes in this order, so the
 * sentence does not reshuffle itself on every reload.
 */
const ROUTE_ORDER = [
  'agent',
  'fim',
  'vision',
  'oracle',
  'ocr',
  'title',
  'web_filter',
  'decision',
  'designer',
  'embeddings',
] as const;

/**
 * The routes that used to point at this provider and no longer do — what
 * `disabledRoutes` says for it. A route name this build does not know is still
 * named (last, alphabetically): losing it would leave a person wondering why a
 * route changed with nothing on screen about it.
 */
export function routesThatLeftProvider(
  disabledRoutes: Record<string, string> | null | undefined,
  providerId: string | null | undefined,
): string[] {
  if (!disabledRoutes || !providerId) return [];

  const mine = Object.entries(disabledRoutes)
    .filter(([route, id]) => id === providerId && route.trim() !== '')
    .map(([route]) => route);

  const known = ROUTE_ORDER.filter((route) => mine.includes(route));
  const unknown = mine
    .filter((route) => !(ROUTE_ORDER as readonly string[]).includes(route))
    .sort();
  return [...known, ...unknown];
}
