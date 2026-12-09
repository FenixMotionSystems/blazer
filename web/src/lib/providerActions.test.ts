import { describe, test, expect } from 'bun:test';
import {
  addProviderAndCheck,
  cancelModelChecks,
  removeProviderById,
  setProviderEnabledById,
  snapshotFromAddProviderBody,
  type AddProviderFormState,
  type ProviderActionsDeps,
  type ProviderDraft,
  type ProviderSwitchState,
  type RemoveProviderState,
} from './providerActions';

const DRAFT: ProviderDraft = {
  id: 'mistral-1',
  provider: 'openai_compat',
  source: 'cloud',
  baseUrl: 'https://api.mistral.ai/v1',
  modelName: 'mistral-large-latest',
};

const LABELS = {
  saved: 'Provider añadido y activado',
  modelCheckFailed: 'No se pudieron listar los modelos',
  disconnected: 'Provider desconectado',
  enabled: 'Provider activado',
  disabled: 'Provider desactivado',
};

function form(): AddProviderFormState {
  return { busy: false, tone: 'idle', message: '', warnings: {} };
}

function removal(): RemoveProviderState {
  return { busyId: null, tone: 'idle', message: '' };
}

interface Harness {
  deps: ProviderActionsDeps;
  calls: string[];
  /** Resolves the pending save, as the network would. */
  finishSave(error?: Error): Promise<void>;
  /** Resolves the pending model-list check, as the network would. */
  finishCheck(error?: Error): Promise<void>;
  pendingCheckSignal(): AbortSignal | undefined;
}

/**
 * The two requests are gated so a test can look at the state *while* each one
 * is in flight: the whole point of the split is what the UI shows in between.
 */
function harness(): Harness {
  const calls: string[] = [];
  let releaseSave: (error?: Error) => void = () => {};
  let releaseCheck: (error?: Error) => void = () => {};
  let checkSignal: AbortSignal | undefined;

  const deps: ProviderActionsDeps = {
    addProvider: (draft) => {
      calls.push(`add:${draft.id}`);
      return new Promise<void>((resolve, reject) => {
        releaseSave = (error) => (error ? reject(error) : resolve());
      });
    },
    removeProvider: (id) => {
      calls.push(`remove:${id}`);
      return Promise.resolve();
    },
    setProviderEnabled: (id, enabled) => {
      calls.push(`enabled:${id}:${enabled}`);
      return Promise.resolve();
    },
    refreshModels: (id, signal) => {
      calls.push(`check:${id}`);
      checkSignal = signal;
      return new Promise<void>((resolve, reject) => {
        releaseCheck = (error) => (error ? reject(error) : resolve());
        signal.addEventListener('abort', () =>
          reject(signal.reason ?? new DOMException('aborted', 'AbortError')),
        );
      });
    },
  };

  return {
    deps,
    calls,
    finishSave: async (error) => {
      releaseSave(error);
      await Promise.resolve();
    },
    finishCheck: async (error) => {
      releaseCheck(error);
      await Promise.resolve();
    },
    pendingCheckSignal: () => checkSignal,
  };
}

describe('addProviderAndCheck', () => {
  test('busy while the save is in flight, and only the save holds it', async () => {
    const h = harness();
    const state = form();
    const run = addProviderAndCheck(h.deps, state, DRAFT, LABELS);

    expect(state.busy).toBe(true);
    expect(state.tone).toBe('idle');

    await h.finishSave();
    const outcome = await run;

    // The save succeeded: the provider is in the list and the button is back.
    expect(outcome.saved).toBe(true);
    expect(state.busy).toBe(false);
    expect(state.tone).toBe('ok');
    expect(state.message).toBe(LABELS.saved);
    expect(h.calls).toEqual(['add:mistral-1', 'check:mistral-1']);
  });

  test('the model-list check runs after the save, not with it', async () => {
    const h = harness();
    const state = form();
    const run = addProviderAndCheck(h.deps, state, DRAFT, LABELS);

    // Nothing asked for the model list yet: the save has not answered.
    expect(h.calls).toEqual(['add:mistral-1']);

    await h.finishSave();
    const outcome = await run;

    // The form is done while the check is still out there.
    expect(state.busy).toBe(false);
    expect(h.calls).toEqual(['add:mistral-1', 'check:mistral-1']);

    await h.finishCheck();
    await outcome.checked;
    expect(state.warnings).toEqual({});
  });

  test('a failing check is a warning on that provider, never a stuck form', async () => {
    const h = harness();
    const state = form();
    const run = addProviderAndCheck(h.deps, state, DRAFT, LABELS);

    await h.finishSave();
    const outcome = await run;
    await h.finishCheck(new Error('HTTP 500: boom'));
    await outcome.checked;

    expect(outcome.saved).toBe(true);
    expect(state.busy).toBe(false);
    expect(state.tone).toBe('ok');
    expect(state.warnings).toEqual({
      'mistral-1': `${LABELS.modelCheckFailed}: HTTP 500: boom`,
    });
  });

  test('clears the busy flag when the save fails', async () => {
    const h = harness();
    const state = form();
    const run = addProviderAndCheck(h.deps, state, DRAFT, LABELS);

    await h.finishSave(new Error('HTTP 401: bad key'));
    const outcome = await run;

    expect(outcome.saved).toBe(false);
    expect(state.busy).toBe(false);
    expect(state.tone).toBe('error');
    expect(state.message).toBe('HTTP 401: bad key');
    // Nothing to check: there is no provider to check models for.
    expect(h.calls).toEqual(['add:mistral-1']);
  });

  test('clears the busy flag when the save times out', async () => {
    const h = harness();
    const state = form();
    const run = addProviderAndCheck(h.deps, state, DRAFT, LABELS);

    await h.finishSave(new DOMException('The operation timed out.', 'TimeoutError'));
    const outcome = await run;

    expect(outcome.saved).toBe(false);
    expect(state.busy).toBe(false);
    expect(state.tone).toBe('error');
    expect(state.message).toContain('timed out');
  });

  test('a save that fails for an empty reason still says something', async () => {
    const h = harness();
    const state = form();
    const run = addProviderAndCheck(h.deps, state, DRAFT, LABELS);

    await h.finishSave(new Error(''));
    await run;

    expect(state.tone).toBe('error');
    expect(state.message.length).toBeGreaterThan(0);
  });

  test('closing the modal cancels the check and keeps the saved provider', async () => {
    const h = harness();
    const state = form();
    const run = addProviderAndCheck(h.deps, state, DRAFT, LABELS);

    await h.finishSave();
    const outcome = await run;
    const signal = h.pendingCheckSignal();
    expect(signal?.aborted).toBe(false);

    // The ✕ closed the settings modal while the check was still running.
    cancelModelChecks();
    await outcome.checked;

    expect(signal?.aborted).toBe(true);
    // The save still landed: the provider shows up in the list.
    expect(outcome.saved).toBe(true);
    expect(state.busy).toBe(false);
    expect(state.tone).toBe('ok');
    // Cancelling is not a failure: nobody is left to read a warning.
    expect(state.warnings).toEqual({});
  });

  test('the check gives up on its own timeout', async () => {
    const calls: string[] = [];
    const state = form();
    const deps: ProviderActionsDeps = {
      addProvider: async (draft) => void calls.push(`add:${draft.id}`),
      removeProvider: async () => {},
      setProviderEnabled: async () => {},
      refreshModels: (_id, signal) =>
        new Promise<void>((_resolve, reject) => {
          signal.addEventListener('abort', () => reject(signal.reason));
        }),
      modelCheckTimeoutMs: 1,
    };

    const outcome = await addProviderAndCheck(deps, state, DRAFT, LABELS);
    await outcome.checked;

    expect(outcome.saved).toBe(true);
    expect(state.busy).toBe(false);
    expect(Object.keys(state.warnings)).toEqual(['mistral-1']);
  });

  test('a provider saved with no model does not send an empty modelName', async () => {
    // The model is optional: the server asks the provider for its list and the
    // person picks later. An empty `modelName` in the body would be read as a
    // model literally named "".
    const sent: ProviderDraft[] = [];
    const deps: ProviderActionsDeps = {
      addProvider: async (draft) => void sent.push(draft),
      removeProvider: async () => {},
      setProviderEnabled: async () => {},
      refreshModels: async () => {},
    };
    const state = form();

    const outcome = await addProviderAndCheck(
      deps,
      state,
      { ...DRAFT, modelName: '' },
      LABELS,
    );
    await outcome.checked;

    expect(outcome.saved).toBe(true);
    expect(sent).toHaveLength(1);
    expect('modelName' in sent[0]).toBe(false);
    expect(sent[0].id).toBe('mistral-1');
  });
});

describe('removeProviderById', () => {
  test('the row goes busy before the request answers and clears afterwards', async () => {
    let release: () => void = () => {};
    const state = removal();
    const deps: ProviderActionsDeps = {
      addProvider: async () => {},
      removeProvider: () =>
        new Promise<void>((resolve) => {
          release = resolve;
        }),
      setProviderEnabled: async () => {},
      refreshModels: async () => {},
    };

    const run = removeProviderById(deps, state, 'mistral-1', LABELS);
    expect(state.busyId).toBe('mistral-1');
    expect(state.message).toBe('');

    release();
    expect(await run).toBe(true);
    expect(state.busyId).toBeNull();
    expect(state.tone).toBe('ok');
    expect(state.message).toBe(`${LABELS.disconnected}: 'mistral-1'`);
  });

  test('shows why the removal failed and frees the row again', async () => {
    const state = removal();
    const deps: ProviderActionsDeps = {
      addProvider: async () => {},
      removeProvider: async () => {
        throw new Error('cannot disconnect the last backend provider');
      },
      setProviderEnabled: async () => {},
      refreshModels: async () => {},
    };

    expect(await removeProviderById(deps, state, 'mistral-1', LABELS)).toBe(false);
    expect(state.busyId).toBeNull();
    expect(state.tone).toBe('error');
    expect(state.message).toBe('cannot disconnect the last backend provider');
  });
});

describe('snapshotFromAddProviderBody', () => {
  const snapshot = { activeProviderId: 'mistral-1', providers: [{ id: 'mistral-1' }] };

  test('reads the snapshot the server nests under state', () => {
    const body = {
      providerId: 'mistral-1',
      models: [],
      needsManualModel: false,
      state: snapshot,
    };
    expect(snapshotFromAddProviderBody(body)).toBe(snapshot);
  });

  test('still accepts a flat snapshot from an older server', () => {
    expect(snapshotFromAddProviderBody(snapshot)).toBe(snapshot);
  });

  test('a body with no snapshot at all is null, not a broken backend', () => {
    expect(snapshotFromAddProviderBody(null)).toBeNull();
    expect(snapshotFromAddProviderBody({ providerId: 'mistral-1' })).toBeNull();
  });
});

describe('setProviderEnabledById', () => {
  function switching(): ProviderSwitchState {
    return { busyId: null, tone: 'idle', message: '' };
  }

  test('the row goes busy while the request is out, then says it is off', async () => {
    let release: () => void = () => {};
    const sent: string[] = [];
    const state = switching();
    const deps: ProviderActionsDeps = {
      addProvider: async () => {},
      removeProvider: async () => {},
      setProviderEnabled: (id, enabled) => {
        sent.push(`${id}:${enabled}`);
        return new Promise<void>((resolve) => {
          release = resolve;
        });
      },
      refreshModels: async () => {},
    };

    const run = setProviderEnabledById(deps, state, 'old-cloud', false, LABELS);
    expect(state.busyId).toBe('old-cloud');
    expect(state.tone).toBe('idle');
    expect(state.message).toBe('');

    release();
    expect(await run).toBe(true);
    expect(sent).toEqual(['old-cloud:false']);
    expect(state.busyId).toBeNull();
    expect(state.tone).toBe('ok');
    expect(state.message).toBe(`${LABELS.disabled}: 'old-cloud'`);
  });

  test('turning it back on says the opposite, and asks for true', async () => {
    const sent: string[] = [];
    const state = switching();
    const deps: ProviderActionsDeps = {
      addProvider: async () => {},
      removeProvider: async () => {},
      setProviderEnabled: async (id, enabled) => void sent.push(`${id}:${enabled}`),
      refreshModels: async () => {},
    };

    expect(await setProviderEnabledById(deps, state, 'old-cloud', true, LABELS)).toBe(true);
    expect(sent).toEqual(['old-cloud:true']);
    expect(state.message).toBe(`${LABELS.enabled}: 'old-cloud'`);
  });

  // A refused switch must not leave the row stuck on «Guardando…»: the message
  // is where the person reads why, and the switch is back where it was.
  test('a failure frees the row and says why', async () => {
    const state = switching();
    const deps: ProviderActionsDeps = {
      addProvider: async () => {},
      removeProvider: async () => {},
      setProviderEnabled: async () => {
        throw new Error('the last enabled provider cannot be switched off');
      },
      refreshModels: async () => {},
    };

    expect(await setProviderEnabledById(deps, state, 'home-box', false, LABELS)).toBe(false);
    expect(state.busyId).toBeNull();
    expect(state.tone).toBe('error');
    expect(state.message).toBe('the last enabled provider cannot be switched off');
  });
});
