/**
 * The web chat's last-word card for a paid generation (2026-11-29 decision):
 * the model proposes an image or a video, the person may change everything —
 * prompt, model, effort, size, aspect, duration, how many — sees the price,
 * and only then is anything paid for. It asks in EVERY mode, `auto` and YOLO
 * included; the core enforces that (`always_requires_approval`), this card is
 * where the answer is given.
 *
 * The card's fields and its price come from the server
 * (`POST /api/generation/card`, the same catalog and the same rate the TUI
 * reads), and the call that runs is the one the server last built from the
 * edit: one implementation of «what the edited call is», so the price and the
 * payload can never disagree.
 *
 * The rules are here, out of the component, so they can be driven without a
 * browser.
 */

import { formatUsd } from './spend';

export type GenerationKind = 'image' | 'video';

/** The two tools that cost money, exactly as the core names them. */
export const GENERATION_TOOLS = ['generate_image', 'generate_video'] as const;

export function isGenerationTool(name: string | null | undefined): boolean {
  return !!name && (GENERATION_TOOLS as readonly string[]).includes(name);
}

/** A call's arguments, as the card edits them. Anything unusable is no call. */
export function parseCallArgs(raw: unknown): Record<string, unknown> {
  if (typeof raw === 'object' && raw !== null && !Array.isArray(raw)) {
    return { ...(raw as Record<string, unknown>) };
  }
  if (typeof raw !== 'string' || !raw.trim()) return {};
  try {
    const parsed: unknown = JSON.parse(raw);
    return typeof parsed === 'object' && parsed !== null && !Array.isArray(parsed)
      ? (parsed as Record<string, unknown>)
      : {};
  } catch {
    return {};
  }
}

/** The fields the person owns. Everything else rides along untouched. */
export type EditableField =
  | 'prompt'
  | 'output_path'
  | 'model'
  | 'effort'
  | 'aspect_ratio'
  | 'duration'
  | 'count';

/**
 * One edit, applied to the call.
 *
 * `effortKey` is the argument the effort is written to: `quality` for an image,
 * `resolution` for a video — the server says which (`effort_key`), because the
 * two kinds read different fields. `null` means «the model's default», and the
 * argument is then removed rather than sent empty.
 */
export function withField(
  args: Record<string, unknown>,
  field: EditableField,
  value: string | number | null,
  effortKey: string,
  countMax = 4,
): Record<string, unknown> {
  const next = { ...args };
  const unset = () => {
    delete next[field === 'effort' ? effortKey : field];
  };
  if (value === null) {
    // `model`, `prompt` and `output_path` have no «unset»: an empty one is a
    // call that cannot run, and the card refuses it instead of sending it.
    if (field === 'model' || field === 'prompt' || field === 'output_path') next[field] = '';
    else unset();
    return next;
  }
  switch (field) {
    case 'effort':
      if (String(value).trim()) next[effortKey] = value;
      else unset();
      return next;
    case 'aspect_ratio':
      if (String(value).trim()) next.aspect_ratio = value;
      else unset();
      return next;
    case 'duration': {
      const seconds = Number(value);
      if (Number.isFinite(seconds) && seconds > 0) next.duration = Math.round(seconds);
      else unset();
      return next;
    }
    case 'count': {
      const howMany = Math.round(Number(value));
      // One is the default, so it is said by leaving the argument out — the
      // same rule `GenerationProposal::to_args` follows.
      if (Number.isFinite(howMany) && howMany > 1) next.count = Math.min(howMany, countMax);
      else unset();
      return next;
    }
    default:
      next[field] = value;
      return next;
  }
}

/** What the server answers: the call, the choices this model takes, the price. */
export interface CardView {
  kind: GenerationKind;
  tool: string;
  operation: string;
  description: string;
  prompt: string;
  output_path: string;
  model: string;
  effort_key: string;
  effort: string | null;
  aspect_ratio: string | null;
  duration: number | null;
  count: number;
  count_max: number;
  models: { value: string; label: string; enabled: boolean }[];
  efforts: string[];
  aspects: string[];
  durations: string[];
  resolved: {
    display_name: string;
    provider: string;
    endpoint: string;
    tier_label: string | null;
    default_effort: string | null;
  };
  warnings: string[];
  /**
   * Inputs the chosen endpoint has no field for, as the call names them. The
   * card warns before the person approves: they would be dropped and paid for
   * all the same.
   */
  dropped?: { slot: string; count: number }[];
  /** The call the tool runs if the person says yes. Echoed back untouched. */
  payload: Record<string, unknown>;
  /**
   * Whether the turn's stop would really stop this generation. A provider that
   * cannot cancel keeps working after Stop and bills in full, and the card says
   * so before the money is spent.
   */
  can_cancel: boolean;
  price?: CardPrice;
}

export interface PriceDetail {
  quality?: string;
  width?: number;
  height?: number;
  count?: number;
  usd_per_image?: number | null;
}

export interface CardPrice {
  state:
    | 'estimated'
    | 'not_published'
    | 'unknown_quality'
    | 'no_rate'
    | 'fetching'
    | 'failed'
    | 'no_key';
  cost?: { usd: number; basis: string; how: string; floor?: boolean; detail?: PriceDetail | null };
  detail?: PriceDetail | null;
  /**
   * The closest published figure at or below the asked quality, when the asked
   * one has none: a floor the card shows as «from», never as the price.
   */
  floor_usd?: number | null;
  why?: string;
}

/** The price line, in the reader's language, and never a figure nobody knows. */
export function priceSentence(
  price: CardPrice | null | undefined,
  locale: string | undefined,
): string {
  const en = locale === 'en';
  if (!price) return en ? 'fetching the price…' : 'consultando el precio…';
  const detail = price.cost?.detail ?? price.detail ?? null;
  switch (price.state) {
    case 'estimated': {
      if (!price.cost) return en ? 'fetching the price…' : 'consultando el precio…';
      // A figure that does not cover what was asked (a shape that is not the
      // canonical 1024×1024, a quality a single listed rate cannot reflect) is
      // a floor: said as «from», never as the price.
      const from = price.cost.floor ? (en ? 'from ' : 'desde ') : '';
      const money = `${from}≈ ${formatUsd(price.cost.usd)}`;
      if (!detail || detail.width === undefined || detail.height === undefined) {
        // No table to phrase it from: the server's own words («1 image × $0.011»).
        return `${money} — ${price.cost.how}`;
      }
      const count = detail.count ?? 1;
      const where = en ? "per fal's price page" : 'según la página de precios de fal';
      const what = en
        ? `${count} image${count === 1 ? '' : 's'} at ${detail.quality} quality, ${detail.width}×${detail.height}`
        : `${count} ${count === 1 ? 'imagen' : 'imágenes'} en calidad ${detail.quality}, ${detail.width}×${detail.height}`;
      return `${money} — ${what} ${where}`;
    }
    case 'unknown_quality': {
      const quality = detail?.quality ?? '';
      const size = detail ? `${detail.width}×${detail.height}` : '';
      const unknown = en
        ? `unknown: fal's price page publishes no ${quality} price for ${size}`
        : `no lo sé: la página de precios de fal no publica la calidad ${quality} para ${size}`;
      // The closest published figure below the asked quality is a floor.
      if (price.floor_usd != null) {
        const from = en ? 'from' : 'desde';
        return `${from} ≈ ${formatUsd(price.floor_usd)} — ${unknown}`;
      }
      return unknown;
    }
    case 'fetching':
      return en ? 'fetching the price…' : 'consultando el precio…';
    case 'failed':
      return en
        ? `unknown: could not fetch the price (${price.why ?? 'no answer'})`
        : `desconocido: no se pudo consultar el precio (${price.why ?? 'sin respuesta'})`;
    case 'no_key':
      return en
        ? 'unknown: this server has no fal key, so the price cannot be looked up'
        : 'desconocido: este servidor no tiene clave de fal, así que el precio no se puede consultar';
    case 'not_published':
      return en
        ? 'known only after it runs: this provider does not publish a price up front'
        : 'se sabe al ejecutarse: este proveedor no publica el precio de antemano';
    case 'no_rate':
    default:
      return en
        ? "unknown: fal's published rate does not say what this call will cost"
        : 'desconocido: la tarifa publicada de fal no dice cuánto costará esta llamada';
  }
}

/**
 * The warning for an input the chosen endpoint has no field for, in the
 * reader's language: it would be dropped and paid for all the same, so the
 * card says so before the person approves.
 */
export function droppedSentence(
  dropped: { slot: string; count: number },
  model: string,
  locale: string | undefined,
): string {
  const en = locale === 'en';
  return en
    ? `${model} has no field for «${dropped.slot}» (${dropped.count}); it will not reach the model and you are charged either way`
    : `${model} no tiene campo para «${dropped.slot}» (${dropped.count}); no llegará al modelo y se cobra igual`;
}

/** The two things the card cannot invent, or nothing to worry about. */
export function canGenerate(
  view: Pick<CardView, 'prompt' | 'output_path'> | null | undefined,
): { ok: true } | { ok: false; reason: 'no_prompt' | 'no_output_path' } {
  if (!view?.prompt?.trim()) return { ok: false, reason: 'no_prompt' };
  if (!view.output_path?.trim()) return { ok: false, reason: 'no_output_path' };
  return { ok: true };
}
