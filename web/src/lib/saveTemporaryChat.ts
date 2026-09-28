// Saving a temporary chat is one click on the incognito button, and it used to
// happen instantly: a stray click turned a chat the user meant to throw away
// into a stored one. It now asks first, in the app's own confirm modal.

export interface AskToSaveTemporaryChat {
  /** The open chat, or null when there is none. */
  id: string | null;
  message: string;
  confirmLabel: string;
  /** Opens the confirm dialog; `onConfirm` runs only if the user accepts. */
  ask: (message: string, onConfirm: () => void, confirmLabel?: string) => void;
  save: (id: string) => void;
}

export function askToSaveTemporaryChat({ id, message, confirmLabel, ask, save }: AskToSaveTemporaryChat): void {
  if (!id) return;
  ask(message, () => save(id), confirmLabel);
}
