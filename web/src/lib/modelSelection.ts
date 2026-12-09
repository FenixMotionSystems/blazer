import type { ModelRef } from '$lib/modelFavorites';

/** Niveles de razonamiento que algún proveedor puede exponer, del más flojo al más fuerte. */
export const EFFORT_VALUES = ['', 'none', 'on', 'minimal', 'low', 'medium', 'high', 'xhigh', 'max'] as const;

export interface EffortLabels {
  reasoningEffortAuto: string;
  reasoningEffortOff: string;
  reasoningEffortOn: string;
  reasoningEffortMinimal: string;
  reasoningEffortLow: string;
  reasoningEffortMedium: string;
  reasoningEffortHigh: string;
  reasoningEffortXhigh: string;
  reasoningEffortMax: string;
}

export interface EffortOption {
  value: string;
  label: string;
}

/** Proveedor con el que se guardan favoritos y recientes en modo directo. */
export const DIRECT_PROVIDER_REF = 'direct';

/** Etiqueta de un nivel, sin filtrar por capacidades (chip y notas). */
export function effortLabelOf(copy: EffortLabels, value: string): string {
  switch (value) {
    case 'none': return copy.reasoningEffortOff;
    case 'on': return copy.reasoningEffortOn;
    case 'minimal': return copy.reasoningEffortMinimal;
    case 'low': return copy.reasoningEffortLow;
    case 'medium': return copy.reasoningEffortMedium;
    case 'high': return copy.reasoningEffortHigh;
    case 'xhigh': return copy.reasoningEffortXhigh;
    case 'max': return copy.reasoningEffortMax;
    default: return copy.reasoningEffortAuto;
  }
}

/**
 * Niveles que admite el modelo. `allowed === null` o vacío = nadie ha dicho qué
 * niveles lleva: solo «Auto» (''), que no es vocabulario del backend sino «usa
 * el valor del proveedor».
 *
 * Antes, desconocido significaba TODOS los niveles: un modelo que ni el
 * catálogo, ni `/props`, ni una escalera escrita describían ofrecía
 * Bajo/Medio/Alto inventados, y elegirlos era mandar un nivel que el modelo
 * podía rechazar con su propio 400 (08-12).
 */
export function effortOptions(copy: EffortLabels, allowed: string[] | null): EffortOption[] {
  const all = EFFORT_VALUES.map((value) => ({ value: value as string, label: effortLabelOf(copy, value) }));
  const levels = allowed ?? [];
  return all.filter((option) => option.value === '' || levels.includes(option.value));
}

/** La etiqueta de un nivel guardado, esté o no en la escalera de hoy: un nivel
 *  escrito por la persona no deja de llamarse como se llama porque el servidor
 *  no lo anuncie. */
export function effortLabel(copy: EffortLabels, allowed: string[] | null, value: string): string {
  return effortOptions(copy, allowed).find((option) => option.value === value)?.label ?? effortLabelOf(copy, value);
}

/** Lo mínimo que hace falta del provider del backend para leer su escalera. */
export interface EffortLadderProvider {
  modelEffortValues?: Record<string, string[]>;
}

/**
 * La escalera que el servidor ya anuncia para este modelo (`modelEffortValues`
 * en `/api/backend`), o `null` cuando no dice nada de él.
 *
 * Es la MISMA respuesta que lee la TUI: un modelo, una escalera. El endpoint
 * `/api/backend/valid-efforts` queda para un servidor que calle sobre este par
 * (una versión vieja, o un modelo que no lleva ninguna escalera), y el
 * vocabulario completo solo mientras se carga.
 */
export function serverEffortLadder(
  provider: EffortLadderProvider | null | undefined,
  model: string,
): string[] | null {
  if (!provider || !model) return null;
  const values = provider.modelEffortValues?.[model];
  return Array.isArray(values) && values.length > 0 ? values : null;
}

/** Modelo sobre el que se lee/guarda el esfuerzo: solo en modo server; el borrador manda sobre el activo. */
export function reasoningModelFor(isServerMode: boolean, draftModel: string, activeModel: string | undefined): string {
  if (!isServerMode) return '';
  return draftModel.trim() || activeModel || '';
}

/**
 * El modelo con el que arranca la caja de «pega un ID exacto».
 *
 * Se sembraba con el texto del chip, que cuando el proveedor no tiene modelo es
 * la etiqueta «Elige un modelo»: pulsar Aplicar guardaba esa frase como id. Un
 * proveedor sin modelo deja la caja vacía y espera a que se escriba uno.
 */
export function seedManualModel(activeModel: string | null | undefined): string {
  return activeModel?.trim() ?? '';
}

export function storedEffort(efforts: Record<string, string> | undefined, model: string): string {
  return model ? (efforts?.[model] ?? '') : '';
}

/** Referencia que se guarda en favoritos/recientes para un modelo. */
export function modelRefFor(isServerMode: boolean, providerId: string | null | undefined, model: string): ModelRef | null {
  const trimmed = model.trim();
  if (!trimmed) return null;
  if (!isServerMode) return { provider: DIRECT_PROVIDER_REF, model: trimmed };
  if (!providerId) return null;
  return { provider: providerId, model: trimmed };
}

/** Solo los modelos que valen para el modo actual: en directo los guardados con «direct», en server los de un proveedor real. */
export function refsForMode(isServerMode: boolean, refs: ModelRef[]): ModelRef[] {
  return refs.filter((ref) => (ref.provider === DIRECT_PROVIDER_REF) !== isServerMode);
}
