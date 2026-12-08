// A model's facts as the server resolves them, and the form that edits the
// hand-written layer over them.
//
// The server answers `GET /api/backend/model-metadata` with every field
// resolved and labelled with where it came from: written by hand, inherited
// from the catalogue, or a built-in default. `POST` takes the COMPLETE manual
// override for that model: a field left out goes back to automatic, and `{}`
// removes the override. So the form only ever holds what is manual; anything
// else is "auto" and shows the resolved value next to it, read-only.

export type SourceKind = 'manual' | 'inherited' | 'default';

export interface MetaSource {
  kind: SourceKind;
  from?: string;
}

export interface MetaValue<T> {
  value: T | null;
  source: MetaSource;
}

export type ModelKind =
  | 'chat'
  | 'image'
  | 'video'
  | 'speech'
  | 'embedding'
  | 'transcription';
export const MODEL_KINDS: ModelKind[] = [
  'chat',
  'image',
  'video',
  'speech',
  'embedding',
  'transcription',
];

export interface ModelMetadata {
  providerId: string;
  model: string;
  kind: MetaValue<ModelKind>;
  contextSize: MetaValue<number>;
  outputTokens: MetaValue<number>;
  inputs: {
    image: MetaValue<boolean>;
    audio: MetaValue<boolean>;
    video: MetaValue<boolean>;
  };
  toolCall: MetaValue<boolean>;
  reasoning: MetaValue<boolean>;
  effortValues: MetaValue<string[]>;
  cost: {
    plan: MetaValue<boolean>;
    input: MetaValue<number>;
    output: MetaValue<number>;
    cacheRead: MetaValue<number>;
    cacheWrite: MetaValue<number>;
  };
}

export interface ModelOverride {
  kind?: ModelKind;
  contextSize?: number;
  outputTokens?: number;
  inputs?: { image?: boolean; audio?: boolean; video?: boolean };
  toolCall?: boolean;
  reasoning?: boolean;
  effortValues?: string[];
  cost?: { input?: number; output?: number; cacheRead?: number; cacheWrite?: number };
  plan?: boolean;
}

/** A yes/no fact that can also be left to the catalogue. */
export type Tri = 'auto' | 'yes' | 'no';

/** What the form holds. Empty string and `'auto'` both mean "not set by hand". */
export interface ModelMetadataForm {
  kind: ModelKind | '';
  contextSize: string;
  outputTokens: string;
  image: Tri;
  audio: Tri;
  video: Tri;
  toolCall: Tri;
  reasoning: Tri;
  /** Comma-separated effort levels, in the order the model lists them. */
  effortValues: string;
  plan: Tri;
  costInput: string;
  costOutput: string;
  costCacheRead: string;
  costCacheWrite: string;
}

export function emptyForm(): ModelMetadataForm {
  return {
    kind: '',
    contextSize: '',
    outputTokens: '',
    image: 'auto',
    audio: 'auto',
    video: 'auto',
    toolCall: 'auto',
    reasoning: 'auto',
    effortValues: '',
    plan: 'auto',
    costInput: '',
    costOutput: '',
    costCacheRead: '',
    costCacheWrite: '',
  };
}

function manual<T>(field: MetaValue<T> | undefined): T | null {
  if (!field || field.source?.kind !== 'manual') return null;
  return field.value ?? null;
}

function triFrom(field: MetaValue<boolean> | undefined): Tri {
  const value = manual(field);
  if (value === null) return 'auto';
  return value ? 'yes' : 'no';
}

function numberFrom(field: MetaValue<number> | undefined): string {
  const value = manual(field);
  return value === null ? '' : String(value);
}

/** The form for a model: only what was written by hand; the rest stays auto. */
export function formFromMetadata(meta: ModelMetadata): ModelMetadataForm {
  return {
    kind: manual(meta.kind) ?? '',
    contextSize: numberFrom(meta.contextSize),
    outputTokens: numberFrom(meta.outputTokens),
    image: triFrom(meta.inputs?.image),
    audio: triFrom(meta.inputs?.audio),
    video: triFrom(meta.inputs?.video),
    toolCall: triFrom(meta.toolCall),
    reasoning: triFrom(meta.reasoning),
    effortValues: (manual(meta.effortValues) ?? []).join(', '),
    plan: triFrom(meta.cost?.plan),
    costInput: numberFrom(meta.cost?.input),
    costOutput: numberFrom(meta.cost?.output),
    costCacheRead: numberFrom(meta.cost?.cacheRead),
    costCacheWrite: numberFrom(meta.cost?.cacheWrite),
  };
}

export type FormField = keyof ModelMetadataForm;

export interface OverrideResult {
  override: ModelOverride;
  /** Fields whose text is not a usable number. Nothing is sent while any is set. */
  invalid: FormField[];
}

function wholeNumber(text: string): number | null | 'invalid' {
  const trimmed = text.trim();
  if (!trimmed) return null;
  // Digits only, with the thousands separators people type: 1.000.000, 1,000,000, 1 000 000.
  const digits = trimmed.replace(/[.,\s_]/g, '');
  if (!/^\d+$/.test(digits)) return 'invalid';
  const value = Number(digits);
  return Number.isSafeInteger(value) && value > 0 ? value : 'invalid';
}

function price(text: string): number | null | 'invalid' {
  const trimmed = text.trim();
  if (!trimmed) return null;
  // A price has decimals, so a comma is the decimal mark, never a separator.
  const normalised = trimmed.replace(',', '.');
  if (!/^\d+(\.\d+)?$/.test(normalised)) return 'invalid';
  const value = Number(normalised);
  return Number.isFinite(value) && value >= 0 ? value : 'invalid';
}

function bool(tri: Tri): boolean | undefined {
  return tri === 'auto' ? undefined : tri === 'yes';
}

/** The complete override the form describes. Fields left on auto are absent. */
export function overrideFromForm(form: ModelMetadataForm): OverrideResult {
  const override: ModelOverride = {};
  const invalid: FormField[] = [];

  if (form.kind) override.kind = form.kind;

  const numbers: Array<[FormField, 'contextSize' | 'outputTokens']> = [
    ['contextSize', 'contextSize'],
    ['outputTokens', 'outputTokens'],
  ];
  for (const [field, key] of numbers) {
    const value = wholeNumber(form[field] as string);
    if (value === 'invalid') invalid.push(field);
    else if (value !== null) override[key] = value;
  }

  const inputs: NonNullable<ModelOverride['inputs']> = {};
  for (const key of ['image', 'audio', 'video'] as const) {
    const value = bool(form[key]);
    if (value !== undefined) inputs[key] = value;
  }
  if (Object.keys(inputs).length) override.inputs = inputs;

  const toolCall = bool(form.toolCall);
  if (toolCall !== undefined) override.toolCall = toolCall;
  const reasoning = bool(form.reasoning);
  if (reasoning !== undefined) override.reasoning = reasoning;

  const efforts = form.effortValues
    .split(',')
    .map((level) => level.trim())
    .filter(Boolean);
  if (efforts.length) override.effortValues = efforts;

  const plan = bool(form.plan);
  if (plan !== undefined) override.plan = plan;

  const cost: NonNullable<ModelOverride['cost']> = {};
  const prices: Array<[FormField, keyof NonNullable<ModelOverride['cost']>]> = [
    ['costInput', 'input'],
    ['costOutput', 'output'],
    ['costCacheRead', 'cacheRead'],
    ['costCacheWrite', 'cacheWrite'],
  ];
  for (const [field, key] of prices) {
    const value = price(form[field] as string);
    if (value === 'invalid') invalid.push(field);
    else if (value !== null) cost[key] = value;
  }
  if (Object.keys(cost).length) override.cost = cost;

  return { override, invalid };
}

/** True when the form would send exactly what is already stored by hand. */
export function sameAsStored(form: ModelMetadataForm, meta: ModelMetadata): boolean {
  const current = overrideFromForm(form);
  if (current.invalid.length) return false;
  const stored = overrideFromForm(formFromMetadata(meta)).override;
  return JSON.stringify(sortKeys(current.override)) === JSON.stringify(sortKeys(stored));
}

function sortKeys(value: unknown): unknown {
  if (Array.isArray(value) || value === null || typeof value !== 'object') return value;
  return Object.fromEntries(
    Object.entries(value as Record<string, unknown>)
      .sort(([a], [b]) => a.localeCompare(b))
      .map(([key, inner]) => [key, sortKeys(inner)]),
  );
}

export interface AutoHint {
  /** The value the server resolves when nothing is written by hand, or null. */
  value: string | null;
  origin: 'catalogue' | 'default' | 'none';
  /** `models.dev:<provider>/<model>` when inherited. */
  from?: string;
}

function show(value: unknown, locale: string): string {
  if (typeof value === 'boolean') return value ? 'yes' : 'no';
  if (typeof value === 'number') return value.toLocaleString(locale);
  if (Array.isArray(value)) return value.join(', ');
  return String(value);
}

/**
 * What "auto" means for one field right now. When the stored value is manual
 * the server does not say what lies underneath, so there is nothing to show.
 */
export function autoHint<T>(field: MetaValue<T> | undefined, locale = 'es'): AutoHint {
  if (!field || field.source?.kind === 'manual') return { value: null, origin: 'none' };
  if (field.value === null || field.value === undefined) return { value: null, origin: 'none' };
  if (Array.isArray(field.value) && field.value.length === 0) return { value: null, origin: 'none' };
  return {
    value: show(field.value, locale),
    origin: field.source.kind === 'inherited' ? 'catalogue' : 'default',
    from: field.source.from,
  };
}

/** How many fields of this model are written by hand. */
export function manualCount(meta: ModelMetadata): number {
  const fields: Array<MetaValue<unknown> | undefined> = [
    meta.kind,
    meta.contextSize,
    meta.outputTokens,
    meta.inputs?.image,
    meta.inputs?.audio,
    meta.inputs?.video,
    meta.toolCall,
    meta.reasoning,
    meta.effortValues,
    meta.cost?.plan,
    meta.cost?.input,
    meta.cost?.output,
    meta.cost?.cacheRead,
    meta.cost?.cacheWrite,
  ];
  return fields.filter((field) => field?.source?.kind === 'manual').length;
}
