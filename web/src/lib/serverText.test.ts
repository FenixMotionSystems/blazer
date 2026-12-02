import { describe, expect, test } from 'bun:test';
import { serverText } from './serverText';

// 2026-12-01: the launch refusal came from the server in English, with the web
// in Spanish ("No GitHub account connected. Connect GitHub first."). The server
// now sends the key beside the sentence, and the words are ours.
describe('a sentence the server worded, in the reader language', () => {
  const refusal = 'No GitHub account connected. Connect GitHub first.';

  test('the launch refusal is Spanish in Spanish and English in English', () => {
    expect(serverText('coder_no_github_account', refusal, 'es')).toContain('Conecta GitHub');
    expect(serverText('coder_no_github_account', refusal, 'en')).toContain('Connect GitHub first');
  });

  test('the restart that cut a job short too', () => {
    const restart = 'Server restarted while this coder job was running';
    expect(serverText('coder_server_restarted', restart, 'es')).toContain('reinició');
    expect(serverText('coder_server_restarted', restart, 'en')).toContain('restarted');
  });

  // Lote 14 added a launch refusal of its own (a provider the server does not
  // have) and it reached a Spanish form in English.
  test('the provider the server does not have', () => {
    const unknown = "Provider 'moonshot' does not exist on this server.";
    expect(serverText('coder_unknown_provider', unknown, 'es')).toContain('no existe');
    expect(serverText('coder_unknown_provider', unknown, 'en')).toContain('does not exist');
  });

  // Lote 15: the line that says the job stopped was Spanish only.
  test('the stop that ends a job', () => {
    const stopped = 'Parado. Tus cambios quedan en el workspace del runner.';
    expect(serverText('coder_stopped', stopped, 'es')).toContain('Parado');
    expect(serverText('coder_stopped', stopped, 'en')).toContain('Stopped');
  });

  // Lote 35: a session another window holds. The core's sentence is English
  // and says who and since when; the chat says it in the reader's language.
  test('a session another window holds', () => {
    const held = 'session 6f1c2b7a is open in another window (pid 4242, since 09:12)';
    expect(serverText('session_open_elsewhere', held, 'es')).toContain('otra ventana de Blazer');
    expect(serverText('session_open_elsewhere', held, 'es')).not.toContain('is open');
    expect(serverText('session_open_elsewhere', held, 'en')).toContain('another window of Blazer');
    expect(serverText('session_open_elsewhere', held, 'en')).not.toContain('otra ventana');
    // An older server sends no key: the sentence it did send is not lost.
    expect(serverText(undefined, held, 'es')).toBe(held);
  });

  // Nothing is lost when the two ends disagree: an older server sends no key and
  // a newer one may send one this build has not learned yet.
  test('an unknown or missing key keeps the words the server sent', () => {
    expect(serverText(undefined, refusal, 'es')).toBe(refusal);
    expect(serverText(null, refusal, 'es')).toBe(refusal);
    expect(serverText('coder_from_the_future', refusal, 'es')).toBe(refusal);
    expect(serverText('', '', 'es')).toBe('');
  });
});
