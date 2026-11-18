import { describe, test, expect } from 'bun:test';
import {
  canRenameSession,
  cleanSessionTitle,
  renameSessionOnServer,
} from './sessionRename';

function recordingFetch(status = 200) {
  const calls: { url: string; init: RequestInit }[] = [];
  const doFetch = async (url: string, init: RequestInit): Promise<Response> => {
    calls.push({ url, init });
    return new Response('{}', { status });
  };
  return { calls, doFetch };
}

describe('cleanSessionTitle', () => {
  test('trims and folds a title onto one line', () => {
    expect(cleanSessionTitle('  Nuevo   título \n aquí ')).toBe('Nuevo título aquí');
  });
  test('a blank title has nothing to save', () => {
    expect(cleanSessionTitle('   ')).toBe('');
  });
});

describe('canRenameSession', () => {
  test('a session of this server can be renamed here', () => {
    expect(canRenameSession({})).toBe(true);
    expect(canRenameSession({ origin: null })).toBe(true);
  });
  test("a session running on somebody's computer keeps its title there", () => {
    expect(canRenameSession({ origin: 'remote' })).toBe(false);
  });
});

describe('renameSessionOnServer', () => {
  test('posts the title to the session rename endpoint', async () => {
    const { calls, doFetch } = recordingFetch();
    const outcome = await renameSessionOnServer(
      'http://localhost:8787',
      'a/b?c',
      '  Nuevo título ',
      doFetch,
    );
    expect(outcome).toEqual({ ok: true, title: 'Nuevo título' });
    expect(calls).toHaveLength(1);
    expect(calls[0].url).toBe(
      'http://localhost:8787/api/sessions/a%2Fb%3Fc/rename',
    );
    expect(calls[0].init.method).toBe('POST');
    expect(JSON.parse(String(calls[0].init.body))).toEqual({ title: 'Nuevo título' });
  });

  test('a blank title never reaches the server', async () => {
    const { calls, doFetch } = recordingFetch();
    const outcome = await renameSessionOnServer('http://x', 'id', '  ', doFetch);
    expect(outcome).toEqual({ ok: false, reason: 'empty' });
    expect(calls).toHaveLength(0);
  });

  test('a refused save is reported, not swallowed', async () => {
    const { doFetch } = recordingFetch(500);
    const outcome = await renameSessionOnServer('http://x', 'id', 'Título', doFetch);
    expect(outcome).toEqual({ ok: false, reason: 'server' });
  });

  test('a network that never answers is a refusal too', async () => {
    const doFetch = async (): Promise<Response> => {
      throw new Error('offline');
    };
    const outcome = await renameSessionOnServer('http://x', 'id', 'Título', doFetch);
    expect(outcome).toEqual({ ok: false, reason: 'server' });
  });
});
