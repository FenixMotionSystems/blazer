import { describe, expect, test } from 'bun:test';
import { fetchRecap } from './recap';

function answering(body: unknown, status = 200) {
  const seen: { url: string; init: RequestInit | undefined }[] = [];
  const doFetch = async (url: string, init?: RequestInit) => {
    seen.push({ url, init });
    return new Response(JSON.stringify(body), { status });
  };
  return { seen, doFetch };
}

describe('fetchRecap', () => {
  test('asks the session for its recap, by POST, and reads the card', async () => {
    const { seen, doFetch } = answering({ summary: 'Vas por el login.', nextAction: 'Probar el token' });
    const recap = await fetchRecap('http://localhost:8090', 's1', doFetch);
    expect(recap).toEqual({ summary: 'Vas por el login.', nextAction: 'Probar el token' });
    expect(seen[0].url).toBe('http://localhost:8090/api/sessions/s1/recap');
    expect(seen[0].init?.method).toBe('POST');
  });

  test('an answer with only a reason is a recap with nothing to say', async () => {
    const { doFetch } = answering({ reason: 'too_short' });
    expect(await fetchRecap('http://x', 's1', doFetch)).toEqual({ summary: null, nextAction: null, reason: 'too_short' });
  });

  test('a server that does not answer is null, not an exception', async () => {
    expect(await fetchRecap('http://x', 's1', async () => { throw new Error('offline'); })).toBeNull();
    const { doFetch } = answering({ error: 'no' }, 500);
    expect(await fetchRecap('http://x', 's1', doFetch)).toBeNull();
  });

  test('no session, no call', async () => {
    const { seen, doFetch } = answering({});
    expect(await fetchRecap('http://x', '  ', doFetch)).toBeNull();
    expect(seen).toEqual([]);
  });
});
