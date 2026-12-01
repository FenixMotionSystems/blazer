/**
 * The add-provider form's rules, out of the component so they can be driven
 * without a browser.
 *
 * The initial model is optional on purpose: a provider can be added before its
 * model is known (the endpoint is), the server asks it for its `/models` list,
 * and the model is picked later from the model selector. This module says what
 * still blocks the save — the id and the endpoint — and, just as important, what
 * no longer does.
 */

export interface NewProviderInput {
  id: string;
  baseUrl: string;
  /**
   * Optional. Empty (or absent) means "save it and pick the model later", so
   * it is never a reason to refuse the save.
   */
  model?: string;
}

/** Why the form cannot be saved. The message for each key lives in `i18n.ts`. */
export type NewProviderProblem =
  | 'providerIdRequired'
  | 'providerIdExists'
  | 'baseUrlRequired';

/**
 * The first reason this draft cannot be saved, or `null` when it can.
 *
 * `existingIds` is what the backend already lists; ids are compared lowercased
 * because that is how the server stores them.
 */
export function newProviderProblem(
  input: NewProviderInput,
  existingIds: Iterable<string>,
): NewProviderProblem | null {
  const providerId = input.id.trim().toLowerCase();
  if (!providerId) return 'providerIdRequired';
  for (const existing of existingIds) {
    if (existing.trim().toLowerCase() === providerId) return 'providerIdExists';
  }
  if (!input.baseUrl.trim()) return 'baseUrlRequired';
  // `input.model` is deliberately not read: an empty model is a save that
  // leaves the choice for later, not a mistake.
  return null;
}
