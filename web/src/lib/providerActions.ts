/**
 * The add/remove provider actions of the settings modal, kept out of the
 * component so they can be driven without a browser.
 *
 * Saving and checking are two separate steps. The save is what the form waits
 * for: once the server answers, the provider is in the list and the button is
 * usable again. Asking the provider for its model list is a *check* that runs
 * afterwards, with its own timeout, and can only ever leave a warning behind.
 * Chaining them (as `connection.svelte.ts` used to do with `probeServer`) left
 * the button on "Añadiendo…" for as long as every follow-up request took.
 */

/** The check is the slow, optional half: 15 s and then a warning. */
export const MODEL_CHECK_TIMEOUT_MS = 15_000;

export type FormTone = 'idle' | 'ok' | 'error';

export interface ProviderDraft {
  id: string;
  label?: string;
  provider?: string;
  source?: 'local' | 'lan' | 'cloud';
  baseUrl: string;
  /**
   * Optional: a provider can be added before its model is known. When it is
   * empty the save goes out without a `modelName` at all (a blank one would be
   * read as a model literally named ""), and the model is picked later from
   * the model selector.
   */
  modelName?: string;
  apiKey?: string;
  visionSupported?: boolean;
  audioSupported?: boolean;
  videoSupported?: boolean;
}

/** A `$state` object in the section; plain data here. */
export interface AddProviderFormState {
  busy: boolean;
  tone: FormTone;
  message: string;
  /** Model-list warnings, one per provider id. Empty when every check was fine. */
  warnings: Record<string, string>;
}

export interface RemoveProviderState {
  /** The row that is being disconnected right now, if any. */
  busyId: string | null;
  tone: FormTone;
  message: string;
}

export interface ProviderActionsDeps {
  addProvider(draft: ProviderDraft): Promise<void>;
  removeProvider(id: string): Promise<void>;
  /** `POST /api/backend/set-provider-enabled`: off leaves the key and the
   *  settings in `providers.json`, on takes the field away again. */
  setProviderEnabled(providerId: string, enabled: boolean): Promise<void>;
  /** `POST /api/backend/refresh-models`; must honour the signal. */
  refreshModels(providerId: string, signal: AbortSignal): Promise<void>;
  modelCheckTimeoutMs?: number;
}

export interface ProviderActionLabels {
  saved: string;
  /** Prefix of the per-provider warning, already translated. */
  modelCheckFailed: string;
  disconnected: string;
  /** After the switch saved: the provider is on again. */
  enabled: string;
  /** After the switch saved: it is off, with its key and settings kept. */
  disabled: string;
}

/** The state of a row's switch, one per list (lote 163). */
export interface ProviderSwitchState {
  /** The row whose switch is being saved right now, if any. */
  busyId: string | null;
  tone: FormTone;
  message: string;
}

export interface AddProviderOutcome {
  saved: boolean;
  /** Resolves when the model-list check is over. Never rejects. */
  checked: Promise<void>;
}

/**
 * The checks still running, so closing the modal can put them down. The *save*
 * is never in here: it must finish even if the user walks away from the form.
 */
const runningChecks = new Set<AbortController>();

/** Closing the settings modal: stop waiting for model lists nobody will read. */
export function cancelModelChecks(): void {
  for (const controller of runningChecks) controller.abort();
  runningChecks.clear();
}

function isAbort(error: unknown): boolean {
  return (error as { name?: string } | null)?.name === 'AbortError';
}

function messageOf(error: unknown): string {
  if (typeof error === 'string' && error.trim()) return error.trim();
  const message = (error as { message?: string } | null)?.message?.trim();
  return message || 'Error';
}

/**
 * One signal that fires when any of these does. `AbortSignal.any` would do the
 * same, but every other deadline in `src/lib` is a plain `AbortSignal.timeout`
 * and this way nothing new is needed on older browsers.
 */
function anySignal(signals: AbortSignal[]): AbortSignal {
  const merged = new AbortController();
  for (const signal of signals) {
    if (signal.aborted) {
      merged.abort((signal as { reason?: unknown }).reason);
      break;
    }
    signal.addEventListener(
      'abort',
      () => merged.abort((signal as { reason?: unknown }).reason),
      { once: true },
    );
  }
  return merged.signal;
}

export async function addProviderAndCheck(
  deps: ProviderActionsDeps,
  form: AddProviderFormState,
  draft: ProviderDraft,
  labels: ProviderActionLabels,
): Promise<AddProviderOutcome> {
  form.busy = true;
  form.tone = 'idle';
  form.message = '';
  // A retry must not inherit the warning of the attempt that failed.
  delete form.warnings[draft.id];

  try {
    await deps.addProvider(withoutEmptyModel(draft));
  } catch (error) {
    form.tone = 'error';
    form.message = messageOf(error);
    return { saved: false, checked: Promise.resolve() };
  } finally {
    // The save is the only thing the button waits for.
    form.busy = false;
  }

  form.tone = 'ok';
  form.message = labels.saved;

  return { saved: true, checked: checkModels(deps, form, draft.id, labels) };
}

/** The draft as the request carries it: no `modelName` key when there is none. */
function withoutEmptyModel(draft: ProviderDraft): ProviderDraft {
  const modelName = draft.modelName?.trim();
  if (modelName) return { ...draft, modelName };
  const { modelName: _dropped, ...rest } = draft;
  return rest;
}

async function checkModels(
  deps: ProviderActionsDeps,
  form: AddProviderFormState,
  providerId: string,
  labels: ProviderActionLabels,
): Promise<void> {
  const cancelled = new AbortController();
  runningChecks.add(cancelled);
  const timeout = AbortSignal.timeout(deps.modelCheckTimeoutMs ?? MODEL_CHECK_TIMEOUT_MS);
  const signal = anySignal([cancelled.signal, timeout]);

  try {
    await deps.refreshModels(providerId, signal);
  } catch (error) {
    // Cancelled is not failed: the modal is gone, there is nobody to tell.
    if (!cancelled.signal.aborted && !isAbort(error)) {
      form.warnings[providerId] = `${labels.modelCheckFailed}: ${messageOf(error)}`;
    }
  } finally {
    runningChecks.delete(cancelled);
  }
}

export async function removeProviderById(
  deps: ProviderActionsDeps,
  state: RemoveProviderState,
  id: string,
  labels: ProviderActionLabels,
): Promise<boolean> {
  // The row flips to "Quitando…" before the request leaves: a removal that
  // takes seconds with nothing on screen reads as a click that did nothing.
  state.busyId = id;
  state.tone = 'idle';
  state.message = '';

  try {
    await deps.removeProvider(id);
    state.tone = 'ok';
    state.message = `${labels.disconnected}: '${id}'`;
    return true;
  } catch (error) {
    state.tone = 'error';
    state.message = messageOf(error);
    return false;
  } finally {
    state.busyId = null;
  }
}

/**
 * The switch on a provider's row: off keeps the key and the settings, on takes
 * the field away again (lote 163). Same shape as a removal — the row goes busy
 * before the request leaves, and a failure is a sentence next to the list, with
 * the switch back where it was because nothing optimistic was ever written.
 */
export async function setProviderEnabledById(
  deps: ProviderActionsDeps,
  state: ProviderSwitchState,
  id: string,
  enabled: boolean,
  labels: ProviderActionLabels,
): Promise<boolean> {
  state.busyId = id;
  state.tone = 'idle';
  state.message = '';

  try {
    await deps.setProviderEnabled(id, enabled);
    state.tone = 'ok';
    state.message = `${enabled ? labels.enabled : labels.disabled}: '${id}'`;
    return true;
  } catch (error) {
    state.tone = 'error';
    state.message = messageOf(error);
    return false;
  } finally {
    state.busyId = null;
  }
}

/**
 * `/api/backend/add-provider` answers `{ providerId, models, needsManualModel,
 * state }`, with the whole backend snapshot nested under `state`. Reading that
 * body as a snapshot (as this used to) left `conn.backend.providers` undefined
 * and every reader of it threw while rendering. The flat shape is still
 * accepted for older servers.
 */
export function snapshotFromAddProviderBody<S extends object>(
  body: (Partial<S> & { state?: S | null }) | null | undefined,
): S | null {
  if (!body || typeof body !== 'object') return null;

  const nested = body.state;
  if (nested && typeof nested === 'object') return nested;

  const providers = (body as { providers?: unknown }).providers;
  return Array.isArray(providers) ? (body as S) : null;
}
