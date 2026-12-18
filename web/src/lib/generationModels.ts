import { uniqueBy } from '$lib/unique';

// Adding a generation model by its fal id, as Ajustes → Generación does it.
//
// The server does the real work (`POST /api/generation/models` downloads the
// schemas, reads the operations and writes `generation-models.json`). These are
// the two decisions the settings section must not get wrong: what counts as a
// fal id worth sending, and what a drifted response means.

/** The operations a family maps, in the order the section shows them. */
export const GENERATION_OPERATIONS = [
  't2i',
  'edit',
  't2v',
  'i2v',
  'ref',
  'v2v',
  'continue',
] as const;

/** One family as `GET /api/generation/models` returns it. */
export interface GenerationFamily {
  id: string;
  displayName: string;
  provider: string;
  kind: 'image' | 'video';
  operations: string[];
  /** Operation id (`t2i`) → the fal endpoint that runs it. */
  endpoints: Record<string, string>;
}

export interface GenerationModels {
  /** The JSON the server reads, shown so the person knows what is written. */
  file: string | null;
  /** Where the downloaded schemas are kept (next to that JSON). */
  cacheDir: string | null;
  families: GenerationFamily[];
  /** Problems the server found in the file; the families still work. */
  warnings: string[];
}

/**
 * Why this text is not a fal id, or null when it is.
 *
 * A model id always carries the account or vendor segment
 * (`microsoft/mai-image-2.7`); an endpoint does too. Checking it here means a
 * typo is answered at once, instead of a round trip that only says "no".
 */
export function falIdProblem(input: string): 'empty' | 'spaces' | 'no-slash' | null {
  const id = input.trim();
  if (id === '') return 'empty';
  if (/\s/.test(id)) return 'spaces';
  if (!id.includes('/')) return 'no-slash';
  return null;
}

function asFamily(raw: unknown): GenerationFamily | null {
  const value = (raw ?? {}) as Record<string, unknown>;
  const id = typeof value.id === 'string' ? value.id.trim() : '';
  if (id === '') return null;
  // Only the operations Blazer can run, in the order above: a drifted answer
  // must not put an unknown name on screen, and one family must read the same
  // way every time it is listed.
  const named = new Set(
    Array.isArray(value.operations)
      ? value.operations.filter((op): op is string => typeof op === 'string')
      : [],
  );
  const operations = GENERATION_OPERATIONS.filter((op) => named.has(op));
  const endpoints: Record<string, string> = {};
  const rawEndpoints = (value.endpoints ?? {}) as Record<string, unknown>;
  for (const [operation, endpoint] of Object.entries(rawEndpoints)) {
    if (typeof endpoint === 'string' && endpoint !== '') endpoints[operation] = endpoint;
  }
  return {
    id,
    displayName:
      typeof value.displayName === 'string' && value.displayName.trim() !== ''
        ? value.displayName
        : id,
    provider: typeof value.provider === 'string' ? value.provider : 'fal',
    kind: value.kind === 'video' ? 'video' : 'image',
    operations,
    endpoints,
  };
}

/**
 * A missing or malformed body reads as "nothing listed", never as an error the
 * section would show as if the server had refused something.
 */
export function parseGenerationModels(body: unknown): GenerationModels {
  const data = (body ?? {}) as Record<string, unknown>;
  // One family per id: the section draws them with the id as the key, and the
  // catalog is a file. The first one wins.
  const families = uniqueBy(
    Array.isArray(data.families)
      ? data.families
          .map(asFamily)
          .filter((family): family is GenerationFamily => family !== null)
      : [],
    (family) => family.id,
  );
  const warnings = Array.isArray(data.warnings)
    ? data.warnings.filter((warning): warning is string => typeof warning === 'string')
    : [];
  return {
    file: typeof data.file === 'string' && data.file !== '' ? data.file : null,
    cacheDir: typeof data.cacheDir === 'string' && data.cacheDir !== '' ? data.cacheDir : null,
    families,
    warnings,
  };
}

/**
 * The reason the server gave for refusing an add, or null when it gave none.
 * `POST /api/generation/models` answers 400 with `{"error": "…"}`, already
 * written in the person's language; the section shows it instead of a bare
 * status code that says nothing about the id.
 */
export function errorFromBody(body: unknown): string | null {
  const value = (body ?? {}) as Record<string, unknown>;
  return typeof value.error === 'string' && value.error.trim() !== '' ? value.error : null;
}
