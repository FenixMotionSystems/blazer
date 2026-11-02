import { describe, test, expect } from 'bun:test';
import { copyTextWith } from './clipboard';

function recorder(result: boolean | 'throw' = true) {
  const calls: string[] = [];
  const fn = (text: string) => {
    calls.push(text);
    if (result === 'throw') throw new Error('boom');
    return result;
  };
  return { calls, fn };
}

function writer(behaviour: 'ok' | 'reject') {
  const written: string[] = [];
  return {
    written,
    clipboard: {
      writeText: async (text: string) => {
        if (behaviour === 'reject') throw new Error('NotAllowedError');
        written.push(text);
      },
    },
  };
}

describe('copyTextWith', () => {
  test('uses clipboard.writeText when the context is secure and the API exists', async () => {
    const w = writer('ok');
    const fb = recorder();
    const ok = await copyTextWith({ clipboard: w.clipboard, isSecureContext: true, fallback: fb.fn }, 'hola');
    expect(ok).toBe(true);
    expect(w.written).toEqual(['hola']);
    expect(fb.calls).toEqual([]);
  });

  test('falls back when navigator.clipboard is undefined (plain http)', async () => {
    const fb = recorder(true);
    const ok = await copyTextWith({ clipboard: undefined, isSecureContext: false, fallback: fb.fn }, 'clave');
    expect(ok).toBe(true);
    expect(fb.calls).toEqual(['clave']);
  });

  test('falls back when the context is not secure even if the API is present', async () => {
    const w = writer('ok');
    const fb = recorder(true);
    const ok = await copyTextWith({ clipboard: w.clipboard, isSecureContext: false, fallback: fb.fn }, 'x');
    expect(ok).toBe(true);
    expect(w.written).toEqual([]);
    expect(fb.calls).toEqual(['x']);
  });

  test('falls back when writeText rejects', async () => {
    const w = writer('reject');
    const fb = recorder(true);
    const ok = await copyTextWith({ clipboard: w.clipboard, isSecureContext: true, fallback: fb.fn }, 'y');
    expect(ok).toBe(true);
    expect(fb.calls).toEqual(['y']);
  });

  test('returns false without throwing when the API is unavailable and the fallback fails', async () => {
    const fb = recorder(false);
    const ok = await copyTextWith({ clipboard: undefined, isSecureContext: false, fallback: fb.fn }, 'z');
    expect(ok).toBe(false);
  });

  test('returns false without throwing when the fallback itself throws', async () => {
    const fb = recorder('throw');
    const ok = await copyTextWith({ clipboard: undefined, isSecureContext: false, fallback: fb.fn }, 'z');
    expect(ok).toBe(false);
  });

  test('returns false without throwing when both writeText and the fallback fail', async () => {
    const w = writer('reject');
    const fb = recorder(false);
    const ok = await copyTextWith({ clipboard: w.clipboard, isSecureContext: true, fallback: fb.fn }, 'z');
    expect(ok).toBe(false);
  });
});
