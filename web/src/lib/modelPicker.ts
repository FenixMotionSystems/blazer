// The model modal's two slow actions — reloading a provider's model list and
// applying a model — as a small controller, with the note under the dialog.
// Pure (no Svelte) so bun can test the states: the component only mirrors
// `state` into $state and draws it.

export type NoteKind = 'idle' | 'ok' | 'error';

/** Everything the modal's toolbar and note strip need to know. */
export interface PickerState {
  /** A list is being reloaded. ONLY the refresh button reflects this. */
  refreshing: boolean;
  /** A model is being applied. The rows wait; the refresh button does not. */
  applying: boolean;
  note: string;
  noteKind: NoteKind;
  /** The last load failed: offer a retry instead of leaving the list empty. */
  retry: boolean;
}

export const IDLE_PICKER_STATE: PickerState = {
  refreshing: false,
  applying: false,
  note: '',
  noteKind: 'idle',
  retry: false,
};

/**
 * Longest a list reload may keep the button busy. Sits above the timeouts of
 * the individual fetches it goes through (15 s for the server's refresh-models,
 * 5 s for each probe), so it only fires on a genuine hang — a provider that
 * never answers. It stops the WAIT, not the request: the load keeps running in
 * the store and the modal simply stops listening to it.
 */
export const REFRESH_TIMEOUT_MS = 20_000;

/** Which provider the modal is listing, and how it reaches it. */
export interface RefreshTarget {
  /** Server mode: the provider whose list to reload (null in direct mode). */
  providerId: string | null;
  /** Named in a failure message, never a URL from the error itself. */
  providerLabel: string;
  mode: 'server' | 'direct';
}

export interface ModelPickerDeps {
  /** Reloads the list and answers how many models it now holds. */
  load(target: RefreshTarget): Promise<number>;
  /** Saves provider + model. Must NOT reload the list. */
  apply(model: string, providerId: string | null): Promise<void>;
  /** «7 modelos cargados desde el server», with the count in place. */
  loadedText(count: number, mode: RefreshTarget['mode']): string;
  /** The sentence for a failed load: the raw error never reaches the user. */
  loadFailedText(providerLabel: string): string;
  /** The sentence for a failed apply. */
  applyFailedText: string;
  timeoutMs?: number;
  onChange?(state: PickerState): void;
}

export interface ModelPicker {
  readonly state: PickerState;
  refresh(target: RefreshTarget): Promise<void>;
  /** True when the model was saved (the dialog then closes). */
  apply(model: string, providerId: string | null): Promise<boolean>;
  /** Report on something else that shares the strip (the effort selector). */
  setNote(note: string, kind: NoteKind, retry?: boolean): void;
  /** Close the dialog: no note, and nothing in flight may repaint it. */
  reset(): void;
}

/** Rejects after `ms` even when `promise` never settles. */
export function withTimeout<T>(promise: Promise<T>, ms: number): Promise<T> {
  if (!Number.isFinite(ms) || ms <= 0) return promise;
  return new Promise<T>((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error(`timeout after ${ms} ms`)), ms);
    promise.then(
      (value) => {
        clearTimeout(timer);
        resolve(value);
      },
      (error) => {
        clearTimeout(timer);
        reject(error);
      },
    );
  });
}

export function createModelPicker(deps: ModelPickerDeps): ModelPicker {
  const timeoutMs = deps.timeoutMs ?? REFRESH_TIMEOUT_MS;
  let state: PickerState = { ...IDLE_PICKER_STATE };
  // Bumped by every action, so a load that answers late (after its timeout,
  // after the user applied something, after the dialog closed) cannot paint
  // over whatever the user did meanwhile.
  let generation = 0;

  function publish(next: PickerState): void {
    state = next;
    deps.onChange?.(state);
  }

  async function refresh(target: RefreshTarget): Promise<void> {
    // An apply is the short, important action: it owns the strip while it
    // runs, and stealing the state from it would close nothing but confuse.
    if (state.applying) return;
    const mine = ++generation;
    publish({ ...state, refreshing: true, note: '', noteKind: 'idle', retry: false });

    try {
      const count = await withTimeout(deps.load(target), timeoutMs);
      if (mine !== generation) return;
      publish({ ...IDLE_PICKER_STATE, note: deps.loadedText(count, target.mode), noteKind: 'ok' });
    } catch {
      if (mine !== generation) return;
      // A busy llama.cpp answers with a URL in the message, the server's
      // `/models` failure with a stack: neither is help. The user gets which
      // provider failed and what they can do about it.
      publish({ ...IDLE_PICKER_STATE, note: deps.loadFailedText(target.providerLabel), noteKind: 'error', retry: true });
    } finally {
      // Whatever happened above, the button comes back: a load that timed out
      // (or blew up somewhere unexpected) may not leave «Refrescando…» set.
      if (mine === generation && state.refreshing) {
        publish({ ...IDLE_PICKER_STATE, note: deps.loadFailedText(target.providerLabel), noteKind: 'error', retry: true });
      }
    }
  }

  async function apply(model: string, providerId: string | null): Promise<boolean> {
    const trimmed = model.trim();
    if (!trimmed || state.applying) return false;

    const mine = ++generation;
    // `refreshing: false`: applying is not a reload, and the button next to
    // «Aplicar» must stop saying «Refrescando…» the moment it is pressed. A
    // load still in flight is abandoned; its answer is dropped below.
    publish({ ...IDLE_PICKER_STATE, applying: true });

    try {
      await deps.apply(trimmed, providerId);
      if (mine === generation) publish({ ...IDLE_PICKER_STATE });
      return true;
    } catch {
      if (mine === generation) {
        publish({ ...IDLE_PICKER_STATE, note: deps.applyFailedText, noteKind: 'error' });
      }
      return false;
    } finally {
      // Same belt as a reload: the rows may never stay disabled.
      if (mine === generation && state.applying) {
        publish({ ...IDLE_PICKER_STATE, note: deps.applyFailedText, noteKind: 'error' });
      }
    }
  }

  function setNote(note: string, kind: NoteKind, retry = false): void {
    publish({ ...state, note, noteKind: kind, retry });
  }

  function reset(): void {
    generation += 1;
    publish({ ...IDLE_PICKER_STATE });
  }

  return {
    get state() {
      return state;
    },
    refresh,
    apply,
    setNote,
    reset,
  };
}
