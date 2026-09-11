import { describe, expect, it } from 'bun:test';
import { downloadBaseName } from './downloadName';

describe('downloadBaseName', () => {
  it('folds accents to the base letter instead of a dash', () => {
    // The reported bug, verbatim: this title produced
    // "origen-historia-y-evoluci-n-de-transformers-y-modelos-de-difusi-n".
    expect(downloadBaseName('Origen, historia y evolución de Transformers y modelos de difusión')).toBe(
      'origen-historia-y-evolucion-de-transformers-y-modelos-de-difusion'
    );
  });

  it('folds every Spanish accented vowel and the enye', () => {
    expect(downloadBaseName('áéíóú ÁÉÍÓÚ ñÑ üÜ')).toBe('aeiou-aeiou-nn-uu');
  });

  it('collapses a run of undecomposable non-ascii into one dash, then trims it', () => {
    expect(downloadBaseName('日本語 report')).toBe('report');
  });

  it('collapses runs of dashes, including ones the title supplied itself', () => {
    expect(downloadBaseName('¿¡Qué  --  tal!?')).toBe('que-tal');
  });

  it('keeps dots, underscores and dashes', () => {
    expect(downloadBaseName('REPORT_C.md — v2')).toBe('report_c.md-v2');
  });

  it('trims leading and trailing dashes', () => {
    expect(downloadBaseName('¡¿Existe una investigación?!')).toBe('existe-una-investigacion');
  });

  it('falls back when the title has nothing usable', () => {
    expect(downloadBaseName('¿¿¿???')).toBe('canvas');
    expect(downloadBaseName('')).toBe('canvas');
    expect(downloadBaseName(null)).toBe('canvas');
    expect(downloadBaseName(undefined, 'informe')).toBe('informe');
  });
});
