/**
 * The `run.*` contract, client side.
 *
 * These messages ride the existing authenticated `/ws/chat` connection rather
 * than a socket of their own, so anything arriving here shares a channel with
 * chat traffic. Two consequences shape this file:
 *
 *  - **Nothing is trusted by shape.** A frame is only a run message if it says
 *    so and carries the fields we need; anything else is ignored rather than
 *    coerced. A malformed frame that got treated as output would put arbitrary
 *    server text into the panel.
 *  - **Every frame carries the run id.** Runs can overlap — a slow one still
 *    streaming while the user starts another — so output has to be attributable
 *    or it lands in the wrong transcript.
 *
 * Server side: crates/blazer-server/src/run_snippets.rs.
 */

export type RunLang = 'python' | 'bash' | 'node' | 'lua';

/** Why the server refused. `unavailable` means no snippet runner is deployed. */
export type RunRejection = 'auth' | 'lang' | 'rate' | 'busy' | 'unavailable';

export type RunEvent =
  | { type: 'accepted'; id: string }
  | { type: 'rejected'; id: string; reason: RunRejection }
  | { type: 'stdout'; id: string; text: string }
  | { type: 'stderr'; id: string; text: string }
  | {
      type: 'exit';
      id: string;
      code: number | null;
      elapsedMs: number;
      truncated: boolean;
      stopped: boolean;
    }
  | { type: 'langs'; langs: RunLang[] };

const REJECTIONS: RunRejection[] = ['auth', 'lang', 'rate', 'busy', 'unavailable'];
const LANGS: RunLang[] = ['python', 'bash', 'node', 'lua'];

function str(value: unknown): string | null {
  return typeof value === 'string' && value.length > 0 ? value : null;
}

/**
 * Recognise a run frame, or return null.
 *
 * Returning null for anything unrecognised is the whole contract: the caller
 * passes every websocket frame through here, and a wrong "yes" is worse than a
 * missed message.
 */
export function parseRunEvent(data: unknown): RunEvent | null {
  if (typeof data !== 'object' || data === null) return null;
  const frame = data as Record<string, unknown>;
  const type = str(frame.type);
  if (!type || !type.startsWith('run.')) return null;

  // `run.langs` is the only frame with no run id: it describes the server, not
  // a run.
  if (type === 'run.langs') {
    const langs = Array.isArray(frame.langs)
      ? frame.langs.filter((l): l is RunLang => LANGS.includes(l as RunLang))
      : [];
    return { type: 'langs', langs };
  }

  const id = str(frame.id);
  if (!id) return null;

  switch (type) {
    case 'run.accepted':
      return { type: 'accepted', id };

    case 'run.rejected': {
      const reason = str(frame.reason);
      // An unknown reason is still a refusal — losing it would leave the panel
      // waiting for output that is never coming.
      return {
        type: 'rejected',
        id,
        reason: REJECTIONS.includes(reason as RunRejection)
          ? (reason as RunRejection)
          : 'busy',
      };
    }

    case 'run.stdout':
    case 'run.stderr': {
      const text = typeof frame.data === 'string' ? frame.data : null;
      if (text === null) return null;
      return { type: type === 'run.stderr' ? 'stderr' : 'stdout', id, text };
    }

    case 'run.exit':
      return {
        type: 'exit',
        id,
        // A process killed by a signal has no exit code; null says that, and 0
        // would be a lie that reads as success.
        code: typeof frame.code === 'number' ? frame.code : null,
        elapsedMs: typeof frame.elapsed_ms === 'number' ? frame.elapsed_ms : 0,
        truncated: frame.truncated === true,
        stopped: frame.stopped === true,
      };

    default:
      return null;
  }
}

/** What the user is told when the server refuses to run something. */
export function describeRejection(reason: RunRejection): string {
  switch (reason) {
    case 'unavailable':
      // Not an error on the user's part, and not a failure worth alarming
      // about: the deployment simply has no snippet runner, and the browser
      // engines still work.
      return 'No hay runner de snippets en este servidor — se ejecuta en el navegador.';
    case 'auth':
      return 'El servidor rechazó la ejecución: sesión no autorizada.';
    case 'lang':
      return 'Este lenguaje no está disponible en el runner.';
    case 'rate':
      return 'Demasiadas ejecuciones seguidas. Espera un momento.';
    case 'busy':
      return 'El runner está ocupado. Inténtalo de nuevo.';
  }
}

/** Client → server frames, built in one place so the names cannot drift. */
export const runMessages = {
  start(id: string, sessionId: string | null, lang: RunLang, code: string, timeoutS?: number) {
    return {
      type: 'run.start',
      id,
      session_id: sessionId,
      lang,
      code,
      ...(timeoutS ? { timeout_s: timeoutS } : {}),
    };
  },
  stdin(id: string, data: string) {
    return { type: 'run.stdin', id, data };
  },
  stop(id: string) {
    return { type: 'run.stop', id };
  },
  reset(id: string, sessionId: string | null, lang?: RunLang) {
    return { type: 'run.reset', id, session_id: sessionId, ...(lang ? { lang } : {}) };
  },
};
