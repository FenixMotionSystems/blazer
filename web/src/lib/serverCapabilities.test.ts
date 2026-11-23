import { describe, test, expect } from 'bun:test';
import type { ServerCapabilities } from './types';
import { CAPABILITIES_TIMEOUT_MS, readCapabilities, refreshCapabilitiesQuietly } from './serverCapabilities';

const BEFORE: ServerCapabilities = {
  chat: false,
  coder: false,
  fim: false,
  vision: false,
  webSearch: false,
  oracleCall: false,
  agentModel: '—',
};

const AFTER: ServerCapabilities = {
  chat: true,
  coder: false,
  fim: false,
  vision: false,
  webSearch: false,
  oracleCall: false,
  agentModel: 'mistral-large-latest',
  providerId: 'mistral-1',
  providerLabel: 'Mistral',
};

/** What the settings screen holds while the flags are refreshed. */
function screen(backend: unknown = { activeProviderId: 'mistral-1', providers: [{ id: 'mistral-1' }] }) {
  const holder: { caps: ServerCapabilities; backend: unknown } = { caps: { ...BEFORE }, backend };
  return {
    holder,
    apply: (caps: ServerCapabilities) => {
      holder.caps = caps;
    },
  };
}

describe('refreshCapabilitiesQuietly', () => {
  test('applies the flags the server answers', async () => {
    const { holder, apply } = screen();
    const applied = await refreshCapabilitiesQuietly({
      fetchCaps: async () => AFTER,
      apply,
    });

    expect(applied).toBe(true);
    expect(holder.caps).toEqual(AFTER);
    // A refresh of the flags has no business touching the provider snapshot.
    expect(holder.backend).toEqual({ activeProviderId: 'mistral-1', providers: [{ id: 'mistral-1' }] });
  });

  test('a failed refresh keeps the old flags and the saved provider list', async () => {
    const { holder, apply } = screen();
    const applied = await refreshCapabilitiesQuietly({
      fetchCaps: async () => {
        throw new Error('HTTP 502');
      },
      apply,
    });

    expect(applied).toBe(false);
    expect(holder.caps).toEqual(BEFORE);
    expect(holder.backend).toEqual({ activeProviderId: 'mistral-1', providers: [{ id: 'mistral-1' }] });
  });

  test('a body that is not capabilities is not applied', async () => {
    const { holder, apply } = screen();
    const applied = await refreshCapabilitiesQuietly({
      fetchCaps: async () => ({ error: 'backend not ready' }),
      apply,
    });

    expect(applied).toBe(false);
    expect(holder.caps).toEqual(BEFORE);
  });

  test('a hung refresh gives up on its own deadline', async () => {
    const { holder, apply } = screen();
    const applied = await refreshCapabilitiesQuietly({
      // Stops answering, and honours the signal the way `fetch` does.
      fetchCaps: (signal) =>
        new Promise<unknown>((_resolve, reject) => {
          signal.addEventListener('abort', () => reject(signal.reason));
        }),
      apply,
      timeoutMs: 1,
    });

    expect(applied).toBe(false);
    expect(holder.caps).toEqual(BEFORE);
  });

  test('the signal handed to the request carries the deadline', async () => {
    let seen: AbortSignal | undefined;
    await refreshCapabilitiesQuietly({
      fetchCaps: async (signal) => {
        seen = signal;
        return AFTER;
      },
      apply: () => {},
      timeoutMs: 5,
    });

    expect(seen).toBeInstanceOf(AbortSignal);
    expect(seen?.aborted).toBe(false);
  });

  test('the default deadline is five seconds', () => {
    expect(CAPABILITIES_TIMEOUT_MS).toBe(5000);
  });
});

describe('readCapabilities', () => {
  test('accepts a full payload', () => {
    expect(readCapabilities(AFTER)).toEqual(AFTER);
  });

  test('refuses anything it cannot render', () => {
    expect(readCapabilities(null)).toBeNull();
    expect(readCapabilities('nope')).toBeNull();
    expect(readCapabilities({ error: 'boom' })).toBeNull();
    expect(readCapabilities({ chat: true })).toBeNull();
    expect(readCapabilities({ agentModel: 'x' })).toBeNull();
  });
});
