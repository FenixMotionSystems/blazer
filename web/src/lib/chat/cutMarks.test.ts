import { describe, expect, it } from 'bun:test';
import {
  TURN_CUT_OUTPUT_LIMIT_KIND,
  TURN_CUT_OUTPUT_LIMIT_MARK,
  TURN_CUT_PROVIDER_KIND,
  TURN_CUT_PROVIDER_MARK,
  cutMarkInTheScreenLanguage,
  type CutMarks,
} from './cutMarks';

const CUT: CutMarks = {
  provider: '_[Turno cortado: el proveedor falló.]_',
  outputLimit: '_[Turno cortado: se agotó la salida.]_',
};

describe('cutMarkInTheScreenLanguage', () => {
  // The two constants have a twin in `crates/blazer-core/src/session.rs`. If
  // that one changes, this test is the one that says so.
  it('pins the marks and the kinds to the ones the core writes', () => {
    expect(TURN_CUT_PROVIDER_KIND).toBe('turn_cut_provider');
    expect(TURN_CUT_OUTPUT_LIMIT_KIND).toBe('turn_cut_output_limit');
    expect(TURN_CUT_PROVIDER_MARK).toBe('_[Turn cut: the provider failed.]_');
    expect(TURN_CUT_OUTPUT_LIMIT_MARK).toBe('_[Turn cut: it ran out of output.]_');
  });

  it('keeps what the model said and says the cut in the reader language', () => {
    const stored = `El plan era revisar la caché.\n\n${TURN_CUT_PROVIDER_MARK}`;
    expect(cutMarkInTheScreenLanguage(stored, TURN_CUT_PROVIDER_KIND, CUT)).toBe(
      `El plan era revisar la caché.\n\n${CUT.provider}`,
    );
  });

  it('words a turn that said nothing at all', () => {
    expect(cutMarkInTheScreenLanguage(TURN_CUT_OUTPUT_LIMIT_MARK, TURN_CUT_OUTPUT_LIMIT_KIND, CUT)).toBe(
      CUT.outputLimit,
    );
  });

  it('leaves an ordinary turn alone', () => {
    expect(cutMarkInTheScreenLanguage('La respuesta es 42.', null, CUT)).toBe('La respuesta es 42.');
  });

  // The kind says which cut it is; a stored turn whose text is not the mark the
  // core writes keeps its words instead of losing a line.
  it('does not invent a replacement for text it does not end with the mark', () => {
    expect(
      cutMarkInTheScreenLanguage('me quedé a medias', TURN_CUT_PROVIDER_KIND, CUT),
    ).toBe('me quedé a medias');
  });
});
