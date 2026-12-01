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
