/**
 * The configuration designer's panel, as data: what the draft is, what changed,
 * and whether «Guardar» may be pressed.
 *
 * The logic lives here, away from the Svelte component, for the same reason
 * `agentProjectPanel.ts` does: `bun test` can read it. The panel paints; this
 * decides.
 *
 * Nothing here knows where the key is. The secret field is a password input the
 * component owns, and the key never passes through any of these functions — the
 * draft only ever names the environment variable (`apiKeyEnv`).
 */

/** Which file the draft would change. The server spells them this way. */
export type ConfigKind = 'provider' | 'generation_model';

/** One draft, as `GET /api/config-designer-sessions/{id}/draft` sends it. */
export interface ConfigDraft {
  kind?: ConfigKind;
  /** `providers.json` or `generation-models.json`, for the person to read. */
  file?: string;
  /** The entry that would be written, with the file's own field names. */
  entry?: Record<string, unknown> | null;
  /** The provider id or the family id. */
  target?: string;
  /** What the strict reader said: empty means it would load. */
  problems?: string[];
  /** Whether saving it would write something Blazer can read back. */
  valid?: boolean;
  /** A family read from fal's schemas: the save goes through the importer. */
  fal_import?: boolean;
}

/** What the draft route answers: the draft, and the entry the file has now. */
export interface ConfigDraftEnvelope {
  session_id?: string;
  draft?: ConfigDraft;
  before?: Record<string, unknown> | null;
  key_present?: boolean;
}

/** One line of the diff. `before` empty means the field was not there. */
export interface ConfigFieldDiff {
  field: string;
  label: string;
  before: string;
  after: string;
}

export type ConfigLocale = 'es' | 'en';

const EMPTY: Record<ConfigLocale, string> = { es: '—', en: '—' };

const LABELS: Record<ConfigKind, Record<string, Record<ConfigLocale, string>>> = {
  provider: {
    id: { es: 'Identificador', en: 'Id' },
    label: { es: 'Nombre', en: 'Label' },
    baseUrl: { es: 'URL base', en: 'Base URL' },
    provider: { es: 'Formato', en: 'Format' },
    source: { es: 'Origen', en: 'Source' },
    models: { es: 'Modelos', en: 'Models' },
    defaultModel: { es: 'Modelo por defecto', en: 'Default model' },
    apiKeyEnv: { es: 'Variable de la clave', en: 'Key variable' },
    contextSize: { es: 'Contexto', en: 'Context' },
    // The per-model maps the panel writes: they are in the entry because the
    // draft is merged onto it, and a diff that hides them would be lying.
    modelNames: { es: 'Nombres por modelo', en: 'Names per model' },
    modelContextSizes: { es: 'Contexto por modelo', en: 'Context per model' },
    modelToolModes: { es: 'Herramientas por modelo', en: 'Tool mode per model' },
  },
  generation_model: {
    id: { es: 'Identificador', en: 'Id' },
    display_name: { es: 'Nombre', en: 'Display name' },
    provider: { es: 'Proveedor', en: 'Provider' },
    kind: { es: 'Tipo', en: 'Kind' },
    endpoints: { es: 'Endpoints', en: 'Endpoints' },
    aliases: { es: 'Alias', en: 'Aliases' },
    price: { es: 'Precio', en: 'Price' },
    price_by_quality: { es: 'Precio por calidad', en: 'Price by quality' },
    fal_import: { es: 'Importado de fal', en: 'Imported from fal' },
  },
};

/**
 * A field's name in the person's language.
 *
 * A field this build does not know is shown as the file spells it, not hidden:
 * an entry with a field nobody expected is exactly what the person has to see
 * before pressing «Guardar».
 */
export function fieldLabel(field: string, kind: ConfigKind, locale: ConfigLocale): string {
  return LABELS[kind]?.[field]?.[locale] ?? field;
}

/** A value as the diff paints it: lists as a sorted set, objects compactly. */
export function valueText(value: unknown, locale: ConfigLocale = 'es'): string {
  if (value === null || value === undefined) return EMPTY[locale];
  if (Array.isArray(value)) {
    const names = [...new Set(value.map(String).map((name) => name.trim()).filter(Boolean))].sort();
    return names.length ? names.join(', ') : EMPTY[locale];
  }
  if (typeof value === 'boolean') {
    return value ? (locale === 'es' ? 'sí' : 'yes') : locale === 'es' ? 'no' : 'no';
  }
  if (typeof value === 'number') return String(value);
  if (typeof value === 'object') {
    const keys = Object.keys(value as Record<string, unknown>);
    if (keys.length === 0) return EMPTY[locale];
    return JSON.stringify(value);
  }
  const text = String(value).trim();
  return text.length ? text : EMPTY[locale];
}

/** Whether the draft is a brand-new entry: nothing there to compare against. */
export function isNewEntry(before: Record<string, unknown> | null | undefined): boolean {
  return !before || Object.keys(before).length === 0;
}

/**
 * What changed between the entry the file has and the one the draft proposes.
 *
 * Every field of the draft is a row; only the ones whose value really moved are
 * returned, plus the ones the draft removes (the merge keeps what it does not
 * name, so a removal is something the designer asked for on purpose). A new
 * entry answers all of its fields, `before` empty — that is how the panel says
 * «esto es nuevo».
 */
export function diffConfigEntry(
  before: Record<string, unknown> | null | undefined,
  after: Record<string, unknown> | null | undefined,
  kind: ConfigKind,
  locale: ConfigLocale = 'es',
): ConfigFieldDiff[] {
  if (!after) return [];
  const stored = before ?? {};
  const fields = [...new Set([...Object.keys(after), ...Object.keys(stored)])];
  const rows: ConfigFieldDiff[] = [];
  for (const field of fields) {
    const beforeText = valueText(stored[field], locale);
    const afterText = valueText(after[field], locale);
    if (beforeText === afterText) continue;
    rows.push({ field, label: fieldLabel(field, kind, locale), before: beforeText, after: afterText });
  }
  // The order the person reads the form in, then whatever else the file has.
  const order = Object.keys(LABELS[kind] ?? {});
  rows.sort((left, right) => {
    const a = order.indexOf(left.field);
    const b = order.indexOf(right.field);
    if (a === -1 && b === -1) return left.field.localeCompare(right.field);
    if (a === -1) return 1;
    if (b === -1) return -1;
    return a - b;
  });
  return rows;
}

/** Whether «Guardar» may be pressed, and the sentence when it may not. */
export interface SaveState {
  enabled: boolean;
  reason: string | null;
}

export function saveState(draft: ConfigDraft | null | undefined, locale: ConfigLocale = 'es'): SaveState {
  if (!draft || (!draft.entry && !draft.kind)) {
    return {
      enabled: false,
      reason: locale === 'es' ? 'Todavía no hay nada que guardar.' : 'There is nothing to save yet.',
    };
  }
  const problems = draft.problems ?? [];
  if (problems.length) {
    return {
      enabled: false,
      reason:
        locale === 'es'
          ? 'El borrador no valida: corrígelo en el chat antes de guardar.'
          : 'The draft does not validate: fix it in the chat before saving.',
    };
  }
  if (!draft.valid) {
    return {
      enabled: false,
      reason:
        locale === 'es'
          ? 'El borrador todavía no se puede guardar.'
          : 'The draft cannot be saved yet.',
    };
  }
  return { enabled: true, reason: null };
}

/** The one line over the diff: what this change is. */
export function draftHeadline(
  draft: ConfigDraft | null | undefined,
  before: Record<string, unknown> | null | undefined,
  locale: ConfigLocale = 'es',
): string {
  const target = draft?.target?.trim();
  const file = draft?.file?.trim() || 'configuración';
  if (isNewEntry(before)) {
    const what =
      draft?.kind === 'generation_model'
        ? locale === 'es' ? 'Modelo nuevo' : 'New model'
        : locale === 'es' ? 'Proveedor nuevo' : 'New provider';
    return target ? `${what}: ${target}` : what;
  }
  const changed = locale === 'es' ? 'Cambios en' : 'Changes to';
  return target ? `${changed} ${target} · ${file}` : `${changed} ${file}`;
}

/** What a saved change says afterwards, with the file it went into. */
export function applySummary(
  result: { target?: string; file?: string; key_stored?: boolean } | null | undefined,
  locale: ConfigLocale = 'es',
): string {
  const target = result?.target?.trim() || (locale === 'es' ? 'el modelo' : 'the model');
  const file = result?.file?.trim();
  const base =
    locale === 'es' ? `${target} guardado` : `${target} saved`;
  const where = file ? (locale === 'es' ? ` en ${file}` : ` in ${file}`) : '';
  const key =
    result?.key_stored
      ? locale === 'es'
        ? ', con su clave.'
        : ', with its key.'
      : '.';
  return `${base}${where}${key}`;
}

/** The fixed greeting, before the first message: text, never a turn. */
export function designerGreeting(kind: ConfigKind, locale: ConfigLocale = 'es'): string {
  if (kind === 'generation_model') {
    return locale === 'es'
      ? 'Pega la ficha del modelo de fal y te preparo el cambio. Antes de guardar verás qué cambia.'
      : 'Paste the fal model page and I will prepare the change. You will see what changes before anything is saved.';
  }
  return locale === 'es'
    ? 'Pega la documentación del proveedor o la dirección de tu servidor local y te preparo el cambio. Antes de guardar verás qué cambia.'
    : 'Paste the provider documentation or your local server address and I will prepare the change. You will see what changes before anything is saved.';
}

/** A few first asks, so the person does not face an empty box. */
export function designerOpeners(kind: ConfigKind, locale: ConfigLocale = 'es'): string[] {
  if (kind === 'generation_model') {
    return locale === 'es'
      ? [
          'Añádeme fal-ai/mai-image-2.7',
          'Quiero un modelo de vídeo de fal',
        ]
      : ['Add fal-ai/mai-image-2.7', 'I want a video model from fal'];
  }
  return locale === 'es'
    ? [
        'Añádeme Mistral: https://docs.mistral.ai/getting-started/models/',
        'Mi LM Studio está en http://192.168.1.20:1234',
        'Añádeme OpenRouter con meta/muse-ember-1.1',
      ]
    : [
        'Add Mistral: https://docs.mistral.ai/getting-started/models/',
        'My LM Studio is at http://192.168.1.20:1234',
        'Add OpenRouter with meta/muse-ember-1.1',
      ];
}

/**
 * What the person's own bubble paints where a pasted key was (lote 222,
 * tanda A6: «tapada también en tu burbuja»).
 *
 * Four dots, not the server's notice: the notice is the model's words for the
 * model's copy of the message, and the bubble has a button that teaches the
 * key instead.
 */
export const KEY_BUBBLE_MASK = '••••';

/**
 * The notice the server puts where a key was.
 *
 * The panel does not filter anything itself — the server does, before the model
 * reads the message — but the person should be told why their paste came back
 * as a notice, so the chat says it too when the words appear.
 */
export const KEY_NOTICE = '[clave quitada: ponla en el campo de la clave]';

export function messageCarriesKeyNotice(text: string): boolean {
  return text.includes(KEY_NOTICE);
}

/**
 * What a credential looks like when Blazer has never seen it, in the server's
 * own words.
 *
 * These are the patterns of `crates/blazer-core/src/tools/secrets.rs`, in the
 * same order, written out because the browser cannot call Rust. They are a
 * copy on purpose and a test compares the two lists, so they cannot drift: the
 * panel paints the person's own message with these, the server takes the key
 * out of what the model reads with those, and a hole on one side that the
 * other does not see is exactly what must not happen.
 *
 * `(?i)` is not JavaScript syntax: `maskKeyShapes` turns it into the `i` flag.
 */
export const KEY_SHAPE_PATTERNS: string[] = [
  '\\b(?:sk|pk|rk|fal|hf|gsk|nvapi|xox[abposr])-[A-Za-z0-9_-]{20,}',
  '\\bgithub_pat_[A-Za-z0-9_]{20,}',
  '\\b(?:ghp|gho|ghs|ghu)_[A-Za-z0-9]{20,}',
  '\\bAKIA[0-9A-Z]{16}\\b',
  '\\bAIza[0-9A-Za-z_-]{20,}',
  '(?i)\\bBearer\\s+[A-Za-z0-9._~+/=-]{12,}',
];

/**
 * The same key shapes, taken out of a message and replaced by
 * {@link KEY_BUBBLE_MASK}.
 *
 * Answers how many holes were made, the way the server counts them, so a
 * message with two keys says so twice. Text with no key comes back untouched,
 * byte for byte. The raw text is the caller's to keep: the bubble's reveal
 * button needs it.
 */
export function maskKeyShapes(text: string): { text: string; holes: number } {
  let out = text;
  for (const pattern of KEY_SHAPE_PATTERNS) {
    const insensitive = pattern.startsWith('(?i)');
    const source = insensitive ? pattern.slice(4) : pattern;
    out = out.replace(new RegExp(source, insensitive ? 'gi' : 'g'), KEY_BUBBLE_MASK);
  }
  return { text: out, holes: out.split(KEY_BUBBLE_MASK).length - 1 };
}
