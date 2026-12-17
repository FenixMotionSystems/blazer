// The cards of a model (`modelVariants` in `providers.json`): the same model
// under a name of its own, with text added to its instructions and the LoRAs it
// switches on. Pure: the settings form paints what is here and sends what this
// builds.

import { formatModelLabel } from '$lib/modelLabel';
import type { BackendProvider, ModelVariant } from '$lib/types';

type CardProvider = Pick<
  BackendProvider,
  'id' | 'label' | 'models' | 'chatModels' | 'modelVariants'
>;

export interface CardRow {
  providerId: string;
  providerLabel: string;
  id: string;
  model: string;
  name: string;
}

export interface LoraChoice {
  id: number;
  scale: number;
}

/** One LoRA the endpoint has loaded, as the server names it. */
export interface LoraAdapter {
  id: number;
  name: string;
}

/** One LoRA as the form shows it. `scale` is what is in the box, so a half
 *  written number is still the person's text. */
export interface LoraRow {
  id: number;
  name: string;
  loaded: boolean;
  on: boolean;
  scale: string;
}

export interface CardForm {
  providerId: string;
  /** The card being edited; empty for a new one. */
  id: string;
  model: string;
  label: string;
  prompt: string;
  loras: LoraChoice[];
}

export interface CardRequest {
  providerId: string;
  id?: string;
  model: string;
  label: string;
  prompt?: string;
  loras?: LoraChoice[];
}

export type CardProblem = 'name' | 'model' | 'scale';

/** The name a person gave this model, when it is a card and has one. Without a
 *  provider — a few places only know the model — any provider's will do. */
export function cardName(
  providers: readonly Pick<BackendProvider, 'id' | 'modelVariants'>[] | null | undefined,
  providerId: string | null | undefined,
  model: string,
): string | undefined {
  for (const provider of providers ?? []) {
    if (providerId && provider.id !== providerId) continue;
    const label = provider.modelVariants?.[model]?.label?.trim();
    if (label) return label;
  }
  return undefined;
}

/** What a person reads for a model: the card's name, else its id made short. */
export function modelName(
  providers: Parameters<typeof cardName>[0],
  providerId: string | null | undefined,
  model: string,
): string {
  return cardName(providers, providerId, model) ?? formatModelLabel(model);
}

export function cardRows(providers: readonly CardProvider[]): CardRow[] {
  return providers.flatMap((provider) =>
    Object.entries(provider.modelVariants ?? {})
      .map(([id, variant]) => ({
        providerId: provider.id,
        providerLabel: provider.label || provider.id,
        id,
        model: variant.model,
        name: variant.label?.trim() || id,
      }))
      .sort((a, b) => a.id.localeCompare(b.id)),
  );
}

/** The models a new card can start from: the ones that chat and are not cards. */
export function baseModelOptions(
  providers: readonly CardProvider[],
): { value: string; providerId: string; model: string; label: string }[] {
  return providers.flatMap((provider) =>
    [...new Set(provider.chatModels ?? provider.models ?? [])]
      .filter((model) => !provider.modelVariants?.[model])
      .map((model) => ({
        value: `${provider.id}/${model}`,
        providerId: provider.id,
        model,
        label: `${model} · ${provider.label || provider.id}`,
      })),
  );
}

export function emptyCardForm(): CardForm {
  return { providerId: '', id: '', model: '', label: '', prompt: '', loras: [] };
}

function lorasOf(variant: ModelVariant | undefined): LoraChoice[] {
  const list = variant?.body?.lora;
  if (!Array.isArray(list)) return [];
  return list.flatMap((entry) =>
    typeof entry?.id === 'number'
      ? [{ id: entry.id, scale: typeof entry.scale === 'number' ? entry.scale : 1 }]
      : [],
  );
}

export function formFromCard(providerId: string, id: string, provider: CardProvider): CardForm {
  const variant = provider.modelVariants?.[id];
  return {
    providerId,
    id,
    model: variant?.model ?? '',
    label: variant?.label ?? '',
    prompt: variant?.prompt ?? '',
    loras: lorasOf(variant),
  };
}

/** The loaded LoRAs, then the ones the card names and the endpoint does not
 *  have: hidden, saving the form would drop them without a word. */
export function loraRows(adapters: readonly LoraAdapter[], chosen: readonly LoraChoice[]): LoraRow[] {
  const rows = adapters.map((adapter) => {
    const mine = chosen.find((lora) => lora.id === adapter.id);
    return {
      id: adapter.id,
      name: adapter.name,
      loaded: true,
      on: mine !== undefined && mine.scale !== 0,
      scale: String(mine?.scale || 1),
    };
  });
  const missing = chosen
    .filter((lora) => !adapters.some((adapter) => adapter.id === lora.id))
    .map((lora) => ({
      id: lora.id,
      name: `LoRA ${lora.id}`,
      loaded: false,
      on: true,
      scale: String(lora.scale),
    }));
  return [...rows, ...missing];
}

/** What the form sends. `loras` is `null` when nobody could say which ones are
 *  loaded: then the card keeps the ones it has. */
export function cardRequest(
  form: CardForm,
  loras: readonly LoraRow[] | null,
): { ok: true; body: CardRequest } | { ok: false; problem: CardProblem } {
  const label = form.label.trim();
  const prompt = form.prompt.trim();
  if (!form.providerId || !form.model) return { ok: false, problem: 'model' };
  if (!label) return { ok: false, problem: 'name' };
  const chosen: LoraChoice[] = [];
  for (const row of loras ?? []) {
    if (!row.on) continue;
    const text = row.scale.trim().replace(',', '.');
    const scale = Number(text);
    if (!text || !Number.isFinite(scale)) return { ok: false, problem: 'scale' };
    chosen.push({ id: row.id, scale });
  }
  return {
    ok: true,
    body: {
      providerId: form.providerId,
      ...(form.id ? { id: form.id } : {}),
      model: form.model,
      label,
      ...(prompt ? { prompt } : {}),
      ...(loras ? { loras: chosen } : {}),
    },
  };
}
