/**
 * The modes a chat that lives on the server can run in.
 *
 * Not the TUI's picker: the TUI offers `yolo` too, and the server folds every
 * name it does not know into `chat` (`normalize_client_mode` in
 * `crates/blazer-server/src/main.rs`), so offering `yolo` here would be a
 * button that does nothing. These five are exactly the ones the server reads
 * from the `mode` of a message and turns into a permission mode
 * (`permission_mode_for_client_mode`), which is why the list lives in one place
 * and `/mode` and the composer both read it.
 */

export const CHAT_MODES = ['chat', 'ask', 'edit', 'auto', 'plan'] as const;
export type ChatMode = (typeof CHAT_MODES)[number];

/**
 * The mode a conversation starts in.
 *
 * `auto`, not `chat` (decided 06-12): the web chat's tools run in the runner's
 * bubblewrap jail, one sandbox per session, and a write inside that sandbox
 * asked the person one by one for nothing — the sandbox is the containment.
 * `auto` is the mode with a net behind it (the reviewer judges what is High,
 * and on Linux the shell is jailed), which is why it is this one and not
 * `yolo`, the mode that asks nothing and contains nothing.
 */
export const DEFAULT_CHAT_MODE: ChatMode = 'auto';

/**
 * Where the chosen mode is remembered.
 *
 * One value for the window, not one per conversation: the mode is how much
 * this person wants to be asked *right now*, and re-picking it in every chat
 * they open is the friction this replaced. A reload keeps it — the old
 * in-memory-only rule protected a `chat` default that no longer exists.
 */
export const CHAT_MODE_STORAGE_KEY = 'blazer.chatMode';

/**
 * The two calls remembering a mode makes on `localStorage`.
 *
 * Narrower than `Storage` on purpose: a test builds one in three lines, and a
 * browser that has no storage at all is `null`.
 */
export type ChatModeStorage = Pick<Storage, 'getItem' | 'setItem'>;

/** The mode this browser last chose, or the default. */
export function loadChatMode(storage?: ChatModeStorage | null): ChatMode {
  const read = storage ?? (typeof localStorage === 'undefined' ? null : localStorage);
  const stored = read?.getItem(CHAT_MODE_STORAGE_KEY)?.trim() ?? '';
  return isChatMode(stored) ? stored : DEFAULT_CHAT_MODE;
}

/** Remember the mode for the next time this window is opened. */
export function saveChatMode(mode: ChatMode, storage?: ChatModeStorage | null): void {
  const write = storage ?? (typeof localStorage === 'undefined' ? null : localStorage);
  try {
    write?.setItem(CHAT_MODE_STORAGE_KEY, mode);
  } catch {
    // A browser with storage turned off keeps the mode in memory only: the
    // conversation still runs in it, it just forgets after a reload.
  }
}

/** What each one does, in the two languages of the window. */
export const CHAT_MODE_DESCRIPTION: Record<ChatMode, { es: string; en: string }> = {
  chat: {
    es: 'lo seguro pasa solo; lo demás pregunta',
    en: 'the safe things run; the rest asks',
  },
  ask: {
    es: 'pregunta antes de cada herramienta',
    en: 'asks before every tool',
  },
  edit: {
    es: 'las ediciones pasan; los comandos preguntan',
    en: 'edits run; commands ask',
  },
  auto: {
    es: 'no pregunta; el revisor juzga lo de riesgo alto',
    en: 'nothing asks; the reviewer judges the high-risk actions',
  },
  plan: {
    es: 'sólo lectura: planifica y no cambia nada',
    en: 'read-only: it plans and changes nothing',
  },
};

export function isChatMode(value: string): value is ChatMode {
  return (CHAT_MODES as readonly string[]).includes(value);
}

/** The names, in the order the picker would show them: `chat, ask, edit…`. */
export function chatModeNames(): string {
  return CHAT_MODES.join(', ');
}

/** One line per mode, `name — what it does`, in the reader's language. */
export function chatModeLines(locale: 'es' | 'en'): string[] {
  return CHAT_MODES.map((mode) => {
    const description = CHAT_MODE_DESCRIPTION[mode];
    return `${mode} — ${description[locale] ?? description.es}`;
  });
}
