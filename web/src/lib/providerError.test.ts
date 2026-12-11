import { describe, expect, it } from 'bun:test';
import { providerErrorText } from './providerError';

/** The shape `blazer-common` composes: provider words, our label, our advice. */
const RATE_LIMITED =
  'Retry in 30s. HTTP 429 (rate limit / quota): too many requests\n\n' +
  'El proveedor limita el ritmo: espera 30 s o cambia de modelo con /model. / ' +
  'The provider is rate-limiting: wait 30 s, or switch model with /model.';

describe('providerErrorText', () => {
  // Lote 205 (17.1): label and advice in the language of the screen, never both.
  it('says the label and the advice in Spanish', () => {
    const said = providerErrorText(RATE_LIMITED, 'es');
    expect(said).toContain('límite de ritmo o cuota');
    expect(said).toContain('espera 30 s');
    expect(said).not.toContain('rate limit / quota');
    expect(said).not.toContain(' / The provider');
  });

  it('says them in English', () => {
    const said = providerErrorText(RATE_LIMITED, 'en');
    expect(said).toContain('rate limit or quota');
    expect(said).toContain('wait 30 s');
    expect(said).not.toContain('limita el ritmo');
  });

  // What the provider said is not reworded: only our two sentences move.
  it('keeps the provider’s own words and the status', () => {
    const said = providerErrorText(RATE_LIMITED, 'es');
    expect(said).toContain('HTTP 429');
    expect(said).toContain('too many requests');
    expect(said).toContain('Retry in 30s.');
  });

  // A sentence this module does not know is left as it came.
  it('leaves a failure it does not recognise alone', () => {
    const raw = 'HTTP 400: model "nope" does not exist';
    expect(providerErrorText(raw, 'es')).toBe(raw);
    expect(providerErrorText('', 'es')).toBe('');
  });

  // The advice with no wait named still translates, and the label goes with it.
  it('translates an advice that names no wait', () => {
    const key = 'HTTP 402 (provider balance exhausted): payment required\n\n' +
      'El saldo de la cuenta del proveedor está agotado: recárgala, o elige otro proveedor ' +
      'o modelo con /model. Reintentar no lo arregla. / The provider account is out of ' +
      'balance: top it up, or pick another provider or model with /model. Retrying does ' +
      'not fix it.';
    const said = providerErrorText(key, 'es');
    expect(said).toContain('saldo del proveedor agotado');
    expect(said).toContain('El saldo de la cuenta del proveedor está agotado');
    expect(said).not.toContain('/ The provider account');
  });
});
