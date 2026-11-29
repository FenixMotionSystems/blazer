/**
 * The provider list and the selected value for the Deep Research role pickers
 * (Ajustes → Investigación profunda → Roles de ayuda).
 *
 * Two things went wrong there. The default spec is `session`, but the picker's
 * `<select>` was given the spec's *provider part* — `''` for the default — as
 * its value, which matches no option, so the dropdown opened blank instead of
 * on "Sesión (por defecto)". And every provider was offered, including the ones
 * that are not chat at all (the reviewer d1, the title generator, GLM-OCR,
 * embeddings, Granite FIM), which a research role can never point at.
 *
 * The backend already says which is which: `chatSelectable` on
 * `BackendProviderView` (the same flag the model picker reads), false for a
 * provider whose route is fim/vision/ocr/title/embeddings.
 */

export const SESSION_SPEC = 'session';

export interface RoleProviderLike {
  id: string;
  label?: string | null;
  configured?: boolean;
  chatSelectable?: boolean;
}

/** The providers a research role may point at: chat ones that are configured
 * (or the active one, which is offered even when it is not configured so the
 * picker never loses the current choice). */
export function roleProviders<T extends RoleProviderLike>(
  providers: readonly T[],
  activeProviderId?: string | null,
): T[] {
  return providers.filter(
    (provider) =>
      (provider.configured !== false || provider.id === activeProviderId) &&
      provider.chatSelectable !== false,
  );
}

/** What the role's provider `<select>` must show: the spec's provider id, or
 * the `session` option for the default. */
export function roleSelectValue(spec: string | null | undefined): string {
  if (!spec || spec === SESSION_SPEC) return SESSION_SPEC;
  const provider = spec.split('/')[0];
  return provider || SESSION_SPEC;
}

/** The model part of a role spec, or `''` when the role uses the provider's
 * own default model. */
export function roleModelValue(spec: string | null | undefined): string {
  if (!spec || spec === SESSION_SPEC) return '';
  return spec.split('/')[1] ?? '';
}
