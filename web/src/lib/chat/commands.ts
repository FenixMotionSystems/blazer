/**
 * Slash commands for the web chat.
 *
 * A command answers INSTANTLY and is launchable mid-generation — it never
 * enters the message queue or the inject path (2026-10-21: "el comando slash
 * responde de forma instantanea, no a la cola… 100% necesario que se pueda
 * lanzar en plena generacion"). A settings change cannot retarget the call in
 * flight: it lands on the next turn (the server rebuilds the agent per turn),
 * and the reply says so when a generation is running.
 *
 * Pure over `SlashDeps` so the routing is unit-testable without stores.
 */

import type { Locale } from '$lib/stores/app.svelte';
import type { CommandCard } from '$lib/types';
import type { SessionCost } from '$lib/sessionCost';
import { costCard, statusCard, type SessionPair, type SessionStatus } from './statusCard';
import type { ChatRecap } from './recap';

/** What `/rename` got: the stored title, or why it was not stored. */
export type RenameOutcome =
  | { ok: true; title: string }
  | { ok: false; reason: 'empty' | 'server' | 'remote' };
import { chatModeNames, isChatMode } from './chatModes';

export type SlashResult =
  | { kind: 'answer'; text: string }
  /** A picture the chat draws in the conversation: `/status` and `/cost`. */
  | { kind: 'card'; card: CommandCard }
  /** `/compact`: an order to the server, not a turn. No message enters the
   *  transcript; the server answers with `compacting` and `compacted`. */
  | { kind: 'compact' }
  /** An order that configures opens the control it configures, instead of
   *  answering with a paragraph (decided 02-12). `focus` says which part of the
   *  selector the person came for: the model list, the provider column or the
   *  reasoning-effort menu. */
  | { kind: 'open-model'; focus: ModelFocus }
  /** `/mode`: the chat's permission mode has its picker right above the
   *  composer — the chip's own menu, the current mode marked (13-12, lote 39).
   *  Settings keeps its block; the order no longer travels there. */
  | { kind: 'open-mode-menu' }
  /** A near miss of a real order (lote 222, punto 8): the suggestion answers,
   *  nothing is sent, and the same line submitted again goes to the model as
   *  typed. `name` is what the composer has to remember to tell the insisted
   *  line apart from a fresh one. */
  | { kind: 'near-miss'; name: string; text: string }
  /** `/btw`: open the margin on this chat, with the question when the order
   *  came with one. Nothing enters the conversation, which is the point. */
  | { kind: 'aside'; question: string }
  | { kind: 'passthrough' };

/** Where the selector opens. */
export type ModelFocus = 'model' | 'provider' | 'effort';

export interface SlashDeps {
  isServerMode(): boolean;
  activeProviderId(): string | null;
  activeModel(): string | null;
  /** Server mode: provider + model selection through the backend API. */
  setServerModel(model: string): Promise<void>;
  /** Server mode: switch the active provider (keeps its own active model). */
  setServerProvider(providerId: string): Promise<void>;
  /** Direct mode: the model id in the local connection config. */
  setDirectModel(model: string): void;
  /** '' clears the level (auto). Server mode only. */
  setEffort(value: string): Promise<void>;
  setConnectionMode(mode: 'direct' | 'server'): void;
  /** `/status`: the session's own figures, measured by the server (null when it
   *  did not answer). */
  sessionStatus(): Promise<SessionStatus | null>;
  /** `/status`: the provider and model this chat's next turn is sent with. */
  sessionPair(): SessionPair;
  /** `/cost`: this conversation's row of the spending ledger, asked again. */
  sessionSpend(): Promise<SessionCost | null>;
  /** Ask the server to compact this chat with the session's own model. */
  compactSession(): void;
  /** `/rename`: the same save the sidebar's pencil makes. */
  renameChat(title: string): Promise<RenameOutcome>;
  /** `/recap`: the summary the server writes from this chat's transcript. */
  recapChat(): Promise<ChatRecap | null>;
  /** The permission mode this chat's next turn travels with (`chat` by
   *  default). One of the `CHAT_MODES` the server reads; anything else it
   *  folds into `chat`. */
  currentChatMode(): string;
  setChatMode(mode: string): void;
  newChat(): void;
  isBusy(): boolean;
}

/** A command is a slash followed by letters (dashes inside) or `?`, then the end
 *  or a space. Anything else that starts with "/" is text: a pasted path such as
 *  "/etc/hosts" or "/home/x.txt" must reach the model. */
export function parseSlash(input: string): { name: string; arg: string } | null {
  const trimmed = input.trim();
  const m = /^\/([a-z][a-z-]*|\?)(?:\s+([\s\S]*))?$/i.exec(trimmed);
  if (!m) return null;
  return { name: `/${m[1].toLowerCase()}`, arg: (m[2] ?? '').trim() };
}

const T = {
  es: {
    help: [
      'Comandos (responden al instante, también en plena generación):',
      '/model <modelo> — cambiar de modelo (siguiente turno); sin nombre abre el selector',
      '/effort <none|minimal|low|medium|high|xhigh|max|auto> — esfuerzo de razonamiento; cada modelo admite los suyos, y sin nivel abre el selector',
      '/provider <id> — cambiar de proveedor (modo server); sin id abre el selector',
      '/status — tarjeta con proveedor, modelo, contexto usado y modo de esta sesión',
      '/cost — tarjeta con el gasto de esta sesión',
      '/compact — compactar esta conversación con el modelo de la sesión',
      '/rename <título> — ponerle nombre a esta conversación (igual que el lápiz de la barra)',
      '/recap — tarjeta con lo hecho hasta aquí y el paso siguiente',
      '/btw — preguntar al margen: hereda esta conversación y al volver se descarta',
      '/mode [chat|ask|edit|auto|plan] — modo de permisos del chat; sin argumento abre Ajustes → Permisos',
      '/server | /direct — modo de conexión',
      '/clear, /new — chat nuevo',
      '/help — esto',
    ].join('\n'),
    nextTurn: '  ·  se aplica en el siguiente turno (la generación en curso sigue con lo anterior)',
    modelOk: (m: string) => `Modelo: ${m}`,
    modelUsage: 'Uso: /model <modelo>  (sin argumento abre el selector)',
    effortOk: (v: string) => `Esfuerzo de razonamiento: ${v}`,
    effortUsage: 'Uso: /effort <none|minimal|low|medium|high|xhigh|max|auto>',
    effortDirect: 'El modo directo no expone reasoning effort.',
    providerOk: (p: string) => `Proveedor: ${p}`,
    providerUsage: 'Uso: /provider <id>  (sin argumento abre el selector)',
    providerDirect: 'En modo directo no hay proveedor del server que cambiar.',
    figuresDirect: 'Las cifras de la sesión las lleva el servidor: en modo directo no hay.',
    modeOk: (m: string) => `Modo de conexión: ${m}`,
    compactDirect: 'Compactar es cosa del servidor: en modo directo no hay sesión que compactar.',
    renameUsage: 'Uso: /rename <título>',
    renameOk: (title: string) => `Título: ${title}`,
    renameRemote: 'Ese chat corre en otro equipo: su título se cambia desde allí.',
    renameFailed: 'No se pudo guardar el título: el servidor no lo aceptó.',
    recapDirect: 'El resumen lo escribe el servidor: en modo directo no hay.',
    recapTooShort: 'La conversación es corta todavía: no hay nada que resumir.',
    recapNoModel: 'No hay ningún modelo con el que escribir el resumen.',
    recapFailed: 'No se pudo escribir el resumen ahora mismo.',
    recapUnreachable: 'No se pudo leer la sesión para resumirla.',
    btwDirect: 'El margen lee la conversación en el servidor: en modo directo no hay.',
    chatModeOk: (m: string) => `Modo del chat: ${m}`,
    chatModeUnknown: (m: string) => `Modo desconocido: ${m}  —  aquí hay: ${chatModeNames()}`,
    chatModeDirect: 'En modo directo no hay modos de permiso: los aplica el servidor.',
    newChat: 'Chat nuevo listo.',
    unknown: (c: string) => `Comando desconocido: ${c}  —  /help lista los que hay.`,
    nearMiss: (c: string, s: string) => `«${c}» no es una orden. ¿Querías «${s}»? Nada se ha enviado; si vuelves a pulsar Enter con esa línea, se envía tal cual.`,
  },
  en: {
    help: [
      'Commands (instant answers, mid-generation included):',
      '/model <model> — switch model (next turn); with no name it opens the picker',
      '/effort <none|minimal|low|medium|high|xhigh|max|auto> — reasoning effort; each model takes its own, and with no level it opens the selector',
      '/provider <id> — switch provider (server mode); with no id it opens the picker',
      '/status — card with this session\'s provider, model, context used and mode',
      '/cost — card with this session\'s spend',
      '/compact — compact this conversation with the session\'s model',
      '/rename <title> — name this conversation (the sidebar pencil does the same)',
      '/recap — card with what has been done and the next step',
      '/btw — ask aside: it inherits this conversation and is discarded on the way back',
      '/mode [chat|ask|edit|auto|plan] — permission mode of the chat; with no argument it opens Settings → Permissions',
      '/server | /direct — connection mode',
      '/clear, /new — new chat',
      '/help — this',
    ].join('\n'),
    nextTurn: '  ·  takes effect next turn (the running generation keeps the old one)',
    modelOk: (m: string) => `Model: ${m}`,
    modelUsage: 'Usage: /model <model>  (no argument opens the picker)',
    effortOk: (v: string) => `Reasoning effort: ${v}`,
    effortUsage: 'Usage: /effort <none|minimal|low|medium|high|xhigh|max|auto>',
    effortDirect: 'Direct mode does not expose reasoning effort.',
    providerOk: (p: string) => `Provider: ${p}`,
    providerUsage: 'Usage: /provider <id>  (no argument opens the picker)',
    providerDirect: 'Direct mode has no server provider to switch.',
    figuresDirect: 'The session\'s figures live on the server: direct mode has none.',
    modeOk: (m: string) => `Connection mode: ${m}`,
    compactDirect: 'Compacting is the server\'s job: direct mode has no session to compact.',
    renameUsage: 'Usage: /rename <title>',
    renameOk: (title: string) => `Title: ${title}`,
    renameRemote: 'That chat runs on another computer: its title is changed there.',
    renameFailed: 'The title was not saved: the server did not take it.',
    recapDirect: 'The summary is written by the server: direct mode has none.',
    recapTooShort: 'The conversation is short yet: there is nothing to recap.',
    recapNoModel: 'There is no model to write the summary with.',
    recapFailed: 'The summary could not be written right now.',
    recapUnreachable: 'The session could not be read to recap it.',
    btwDirect: 'The margin reads the conversation on the server: direct mode has none.',
    chatModeOk: (m: string) => `Chat mode: ${m}`,
    chatModeUnknown: (m: string) => `Unknown mode: ${m}  —  this chat has: ${chatModeNames()}`,
    chatModeDirect: 'Direct mode has no permission modes: the server applies them.',
    newChat: 'New chat ready.',
    unknown: (c: string) => `Unknown command: ${c}  —  /help lists what exists.`,
    nearMiss: (c: string, s: string) => `«${c}» is not a command. Did you mean «${s}»? Nothing was sent; press Enter again with that line and it goes as you typed it.`,
  },
} as const;

/** The shortcuts `runSlash` accepts. Exported so the composer's completion menu
 *  finds the order a shortcut reaches instead of teaching a name of its own. */
export const SLASH_ALIASES: Record<string, string> = {
  '/lm': '/model',
  '/e': '/effort',
  '/p': '/provider',
  '/srv': '/server',
  '/c': '/clear',
  '/n': '/new',
  '/h': '/help',
  '/?': '/help',
};

/** Every name a person can actually order here, spellings and aliases too:
 *  what the near-miss suggestion is measured against (lote 222, punto 8). */
const KNOWN_SLASH_NAMES: string[] = [
  '/help',
  '/model',
  '/effort',
  '/provider',
  '/status',
  '/cost',
  '/compact',
  '/rename',
  '/recap',
  '/btw',
  '/mode',
  '/server',
  '/direct',
  '/new',
  '/clear',
  ...Object.keys(SLASH_ALIASES),
];

/** Damerau–Levenshtein (optimal string alignment), counting an adjacent
 *  transposition as one edit — the measure the TUI's suggestion uses, so
 *  `/mdoe` is one letter away from `/mode` on both surfaces. */
function editDistance(a: string, b: string): number {
  const d: number[][] = Array.from({ length: a.length + 1 }, (_, i) =>
    Array.from({ length: b.length + 1 }, (_, j) => (i === 0 ? j : j === 0 ? i : 0)),
  );
  for (let i = 1; i <= a.length; i += 1) {
    for (let j = 1; j <= b.length; j += 1) {
      const cost = a[i - 1] === b[j - 1] ? 0 : 1;
      d[i][j] = Math.min(d[i - 1][j] + 1, d[i][j - 1] + 1, d[i - 1][j - 1] + cost);
      if (i > 1 && j > 1 && a[i - 1] === b[j - 2] && a[i - 2] === b[j - 1]) {
        d[i][j] = Math.min(d[i][j], d[i - 2][j - 2] + 1);
      }
    }
  }
  return d[a.length][b.length];
}

/** The order a near miss looks like, or `null` when nothing is close enough —
 *  the same rule the TUI applies: one edit for short words, two for the rest,
 *  and a tie suggests nothing rather than the wrong order. */
export function suggestSlashCommand(name: string): string | null {
  if (KNOWN_SLASH_NAMES.includes(name)) return null;
  const word = name.replace(/^\//, '').toLowerCase();
  if (!word || word.includes('/') || word.includes('.')) return null;
  const max = word.length <= 4 ? 1 : 2;
  let best: { distance: number; name: string } | null = null;
  let tied = false;
  for (const known of KNOWN_SLASH_NAMES) {
    // An alias suggests the order it reaches, never the alias itself — the
    // same name the TUI's suggestion answers with.
    const target = SLASH_ALIASES[known] ?? known;
    const targetWord = target.replace(/^\//, '');
    if (Math.abs(word.length - targetWord.length) > max) continue;
    const distance = editDistance(word, targetWord);
    if (distance === 0 || distance > max) continue;
    if (!best || distance < best.distance) {
      best = { distance, name: target };
      tied = false;
    } else if (distance === best.distance && best.name !== target) {
      tied = true;
    }
  }
  return tied ? null : (best?.name ?? null);
}

// The whole ladder models publish (Inkling's template takes all seven). Which
// of them a given model honours is the provider's business; refusing `max` or
// `none` here only hid levels the model has.
const EFFORTS = new Set(['none', 'minimal', 'low', 'medium', 'high', 'xhigh', 'max', 'auto']);

function canonical(name: string): string {
  return SLASH_ALIASES[name] ?? name;
}

function answer(text: string): SlashResult {
  return { kind: 'answer', text };
}

/** Run a slash command. `passthrough` means: not a command — send as chat. */
export async function runSlash(
  input: string,
  deps: SlashDeps,
  locale: Locale = 'es',
): Promise<SlashResult> {
  const parsed = parseSlash(input);
  if (!parsed) return { kind: 'passthrough' };
  const t = T[locale] ?? T.es;
  const name = canonical(parsed.name);
  const busy = deps.isBusy();
  const whenBusy = (base: string) => (busy ? `${base}${t.nextTurn}` : base);

  switch (name) {
    case '/help':
      return answer(t.help);

    case '/model': {
      if (!parsed.arg) return { kind: 'open-model', focus: 'model' };
      const model = parsed.arg.split(/\s+/)[0];
      if (deps.isServerMode()) await deps.setServerModel(model);
      else deps.setDirectModel(model);
      return answer(whenBusy(t.modelOk(model)));
    }

    case '/effort': {
      // Direct mode has no reasoning effort to show: the selector's effort row
      // stays hidden there, so answering is the only useful thing left.
      if (!deps.isServerMode()) return answer(t.effortDirect);
      const value = parsed.arg.toLowerCase();
      // No level: open the menu it configures. It must never be read as «auto».
      if (!value) return { kind: 'open-model', focus: 'effort' };
      if (!EFFORTS.has(value)) return answer(t.effortUsage);
      await deps.setEffort(value === 'auto' ? '' : value);
      return answer(whenBusy(t.effortOk(value)));
    }

    case '/provider': {
      if (!deps.isServerMode()) return answer(t.providerDirect);
      if (!parsed.arg) return { kind: 'open-model', focus: 'provider' };
      const provider = parsed.arg.split(/\s+/)[0];
      await deps.setServerProvider(provider);
      return answer(whenBusy(t.providerOk(provider)));
    }

    // Both draw a card in the conversation and change nothing: the figures are
    // read, not computed here, and neither ever reaches the model.
    case '/status':
      if (!deps.isServerMode()) return answer(t.figuresDirect);
      return { kind: 'card', card: statusCard(await deps.sessionStatus(), deps.sessionPair(), locale) };

    case '/cost':
      if (!deps.isServerMode()) return answer(t.figuresDirect);
      return { kind: 'card', card: costCard(await deps.sessionSpend(), locale) };

    // `/compact` does not answer here: it asks the server, which owns the
    // transcript, and the `compacting`/`compacted` frames are the answer.
    case '/compact':
      if (!deps.isServerMode()) return answer(t.compactDirect);
      deps.compactSession();
      return { kind: 'compact' };

    case '/rename': {
      // The same call as the sidebar's pencil: a title is one line, so a paste
      // with newlines is folded first (that is the dep's job).
      if (!parsed.arg) return answer(t.renameUsage);
      const outcome = await deps.renameChat(parsed.arg);
      if (outcome.ok) return answer(t.renameOk(outcome.title));
      switch (outcome.reason) {
        case 'empty':
          return answer(t.renameUsage);
        case 'remote':
          return answer(t.renameRemote);
        default:
          return answer(t.renameFailed);
      }
    }

    case '/recap': {
      // A side call on the server: it never enters the conversation, so it can
      // be asked mid-generation without touching the running turn.
      if (!deps.isServerMode()) return answer(t.recapDirect);
      const recap = await deps.recapChat();
      if (!recap) return answer(t.recapUnreachable);
      if (recap.summary) {
        return answer(recap.nextAction ? `${recap.summary}\n\n→ ${recap.nextAction}` : recap.summary);
      }
      switch (recap.reason) {
        case 'too_short':
          return answer(t.recapTooShort);
        case 'no_model':
          return answer(t.recapNoModel);
        default:
          return answer(t.recapFailed);
      }
    }

    // `/btw`: Codex's side conversation. Not a turn: the panel opens and the
    // server answers from a copy of the transcript, writing nothing. A chat
    // that has not said anything yet has nothing to copy.
    case '/btw': {
      if (!deps.isServerMode()) return answer(t.btwDirect);
      return { kind: 'aside', question: parsed.arg };
    }

    case '/mode': {
      // Modes are the server's: it reads one from each message and the chat
      // runs on it. Direct mode talks to the provider with no tools of the
      // server's, so there is nothing to choose there.
      if (!deps.isServerMode()) return answer(t.chatModeDirect);
      const requested = parsed.arg.split(/\s+/)[0].toLowerCase();
      // Without an argument the picker opens on the spot, like the TUI's: a
      // small menu above the composer with the mode in force marked. It is
      // not Settings and it is not a paragraph (13-12, tanda A6).
      if (!requested) return { kind: 'open-mode-menu' };
      if (!isChatMode(requested)) return answer(t.chatModeUnknown(parsed.arg));
      deps.setChatMode(requested);
      return answer(whenBusy(t.chatModeOk(requested)));
    }

    case '/server':
      deps.setConnectionMode('server');
      return answer(whenBusy(t.modeOk('server')));

    case '/direct':
      deps.setConnectionMode('direct');
      return answer(whenBusy(t.modeOk('direct')));

    // /clear used to only empty the screen: the server session kept everything.
    case '/clear':
    case '/new':
      deps.newChat();
      return answer(t.newChat);

    default: {
      // Lote 222, punto 8: a typo that looks like an order suggests the order;
      // the composer remembers the line, and insisting (a second Enter with
      // the same line) sends it as chat. Anything that resembles no order
      // keeps the plain refusal.
      const suggestion = suggestSlashCommand(parsed.name);
      if (suggestion) {
        return {
          kind: 'near-miss',
          name: parsed.name,
          text: t.nearMiss(parsed.name, suggestion),
        };
      }
      return answer(t.unknown(parsed.name));
    }
  }
}
