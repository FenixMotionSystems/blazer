/**
 * The pieces of the server, in the words the screens show.
 *
 * Design of 07-12 (`2026-12-07-servidor-por-piezas.md`, §5 step 2): the server
 * publishes in `/api/capabilities` one row per piece with the state the
 * background probe left it in. This module is what the web does with those
 * rows — a name, a state word, the reason it gives, what it turns on, and
 * which screen its outage blocks — so the components stay markup.
 *
 * Two rules of the design live here:
 *
 * - **What is missing is said, never guessed.** A server older than these rows
 *   publishes no `pieces`, and that is not "everything is down": no list means
 *   nothing to say, and every screen keeps working exactly as it did.
 * - **Decision f.** A piece that fell may be restartable through a supervisor
 *   the server has in `BLAZER_<ID>_RESTART_URL`. When it is, the row offers
 *   the button; when it is not, the row says which line would make it
 *   possible instead of offering something that cannot work.
 */

/** The four states the server publishes (§3.5). */
export type PieceState = 'on' | 'off' | 'broken' | 'no_key';

/** What was done about a piece that is not on (decision f). */
export type PieceRestart = 'not_needed' | 'restarted' | 'failed' | 'unavailable';

/** A piece's name in the two languages every screen speaks. */
export interface PieceName {
  es: string;
  en: string;
}

/** One row of `/api/capabilities`' `pieces`. */
export interface ServerPiece {
  id: string;
  /** `service` lives at an address; `builtin` is carried by this binary. */
  kind: 'service' | 'builtin' | string;
  name: PieceName;
  /** The capabilities this piece turns on, in the code's words. */
  capabilities: string[];
  /** The variable that would carry its address (`BLAZER_RUNNER_URL`). */
  urlEnv: string;
  /** The variable that says where a restart would be asked for. */
  restartEnv: string;
  address?: string | null;
  state: PieceState;
  /** Why it is in that state, in the server's words. `null` when it is on. */
  reason?: string | null;
  restart: PieceRestart;
  /** Whether a supervisor is addressed from here at all. */
  canRestart: boolean;
  version?: string | null;
  api?: number | null;
  checkedAt?: string | null;
}

type Copy = Record<string, string | undefined>;

/** The pieces a capabilities answer carries, or none when it carries none. */
export function piecesFromCapabilities(caps: unknown): ServerPiece[] {
  const rows = (caps as { pieces?: unknown } | null | undefined)?.pieces;
  if (!Array.isArray(rows)) return [];
  return rows.filter(
    (row): row is ServerPiece =>
      typeof row === 'object' && row !== null && typeof (row as ServerPiece).id === 'string',
  );
}

/** The name in the person's language, falling back to the other one. */
export function pieceLabel(piece: ServerPiece, locale: string): string {
  const spanish = locale.toLowerCase().startsWith('es');
  const first = spanish ? piece.name?.es : piece.name?.en;
  const other = spanish ? piece.name?.en : piece.name?.es;
  return (first || other || piece.id).trim();
}

/** `Ejecutor en jaula 0.4.0`, or just the name when it says no version. */
export function pieceHeading(piece: ServerPiece, locale: string): string {
  const label = pieceLabel(piece, locale);
  return piece.version ? `${label} ${piece.version}` : label;
}

/** On, off, down or wanting a key — in the person's language. */
export function pieceStateWord(piece: ServerPiece, copy: Copy): string {
  const key =
    piece.state === 'on'
      ? 'piecesStateOn'
      : piece.state === 'off'
        ? 'piecesStateOff'
        : piece.state === 'broken'
          ? 'piecesStateBroken'
          : piece.state === 'no_key'
            ? 'piecesStateNoKey'
            : null;
  return (key ? copy[key] : undefined) ?? String(piece.state);
}

/** `Enciende: el coder, ejecutar` — what starts working when it is on. */
export function pieceTurnsOn(piece: ServerPiece, copy: Copy): string {
  const what = (piece.capabilities ?? []).map(
    (capability) => copy[`piecesCapability_${capability}`] ?? capability,
  );
  return fill(copy.piecesTurnsOn ?? '{ $what }', { what: what.join(', ') });
}

/**
 * Whether the row offers the button: it fell, and there is somewhere to ask.
 *
 * Not for `off` (there is no address to bring back), and not for `no_key` (it
 * is alive; what it wants is a token).
 */
export function pieceWantsRestart(piece: ServerPiece): boolean {
  return piece.state === 'broken' && piece.canRestart;
}

/** What was done about the fall, when the server says anything. */
export function pieceRestartLine(piece: ServerPiece, copy: Copy): string | null {
  switch (piece.restart) {
    case 'restarted':
      return copy.piecesRestartDone ?? null;
    case 'failed':
      return copy.piecesRestartFailed ?? null;
    case 'unavailable':
      return fill(copy.piecesRestartUnavailable ?? '', { env: piece.restartEnv ?? '' });
    default:
      return null;
  }
}

/** The catalog piece that turns `capability` on, when the server has one. */
export function pieceForCapability(
  pieces: ServerPiece[] | null | undefined,
  capability: string,
): ServerPiece | null {
  return (pieces ?? []).find((piece) => (piece.capabilities ?? []).includes(capability)) ?? null;
}

/** What a screen says instead of offering a form that cannot work. */
export interface PieceBlocker {
  piece: ServerPiece;
  /** Its state in the person's language: `caída`. */
  state: string;
  /** The reason the server gave, verbatim — or the state word when it gave none. */
  detail: string;
}

/**
 * The piece that blocks `capability`, or `null` when nothing does.
 *
 * Null covers three different things on purpose, and none of them is a
 * failure: the piece is on, the server publishes no pieces at all (it is older
 * than this screen), or no catalog piece carries that capability.
 */
export function pieceBlocker(
  pieces: ServerPiece[] | null | undefined,
  capability: string,
  copy: Copy,
): PieceBlocker | null {
  const piece = pieceForCapability(pieces, capability);
  if (!piece || piece.state === 'on') return null;
  const state = pieceStateWord(piece, copy);
  return { piece, state, detail: (piece.reason ?? '').trim() || state };
}

/** Fluent-style `{ $name }` filling, the way the TUI writes its templates. */
function fill(template: string, values: Record<string, string>): string {
  let out = template;
  for (const [key, value] of Object.entries(values)) {
    out = out.split(`{ $${key} }`).join(value);
  }
  return out;
}
