import { describe, test, expect } from 'bun:test';
import {
  compactionMarkerFromReport,
  compactionNoticeText,
  parseLegacyCompactionContent,
} from './compactionMarker';
import { copyFor } from '$lib/i18n';

// Design point D (2026-09-28, compaction redesign): the web's compaction
// marker must say which rung ran and "182k → 41k tokens", and expand to show
// the auto rung's summary and/or the before/after report. Same numbers, two
// sources: a live `compacted` WS event (structured JSON `report`) and a
// reload's `session_loaded` history (Rust-authored `[Compactado:tag]\n...`
// text in `content` — `parseLegacyCompactionContent` reads that shape).

const reportBase = {
  rung: 'auto' as const,
  trigger: 'threshold' as const,
  messages_before: 40,
  messages_after: 10,
  tokens_before: 182_000,
  tokens_after: 41_000,
  dropped: '30 mensajes reemplazados por un resumen',
  error: null as string | null,
};

describe('compactionMarkerFromReport', () => {
  test('collapsed line names the rung and the before/after tokens, es', () => {
    const copy = copyFor('es');
    const marker = compactionMarkerFromReport(copy, reportBase, '');
    expect(marker.content).toContain('182');
    expect(marker.content).toContain('41');
    expect(marker.content.toLowerCase()).toContain('resumen');
  });

  test('collapsed line names the rung, en, for micro and emergency too', () => {
    const copy = copyFor('en');
    const micro = compactionMarkerFromReport(copy, { ...reportBase, rung: 'micro' }, '');
    const emergency = compactionMarkerFromReport(copy, { ...reportBase, rung: 'emergency' }, '');
    expect(micro.content).toMatch(/pruning/i);
    expect(emergency.content).toMatch(/emergency/i);
  });

  test('detail carries the auto summary AND the before/after report', () => {
    const copy = copyFor('es');
    const marker = compactionMarkerFromReport(copy, reportBase, 'resumen de la charla');
    expect(marker.compactionDetail).toContain('resumen de la charla');
    expect(marker.compactionDetail).toContain('40');
    expect(marker.compactionDetail).toContain('10');
    expect(marker.compactionDetail).toContain('30 mensajes reemplazados por un resumen');
  });

  test('a failed summary call surfaces the error in the detail', () => {
    const copy = copyFor('en');
    const marker = compactionMarkerFromReport(
      copy,
      { ...reportBase, error: 'provider timed out' },
      '',
    );
    expect(marker.compactionDetail).toContain('provider timed out');
  });

  test('with no report at all, falls back to messages_compacted/tokens', () => {
    const copy = copyFor('es');
    const marker = compactionMarkerFromReport(copy, null, 'resumen', {
      messagesCompacted: 12,
      tokensBefore: 90_000,
      tokensAfter: 20_000,
    });
    expect(marker.content).toContain('90');
    expect(marker.content).toContain('20');
  });
});

describe('parseLegacyCompactionContent (reload path)', () => {
  test('splits the rung-tagged shape into collapsed + detail', () => {
    const content = '[Compactado:auto]\nSesión compactada · resumen · 182.0k → 41.0k tokens\nresumen\n\nMensajes: 40 → 10 · Tokens: 182000 → 41000\n30 mensajes reemplazados';
    const parsed = parseLegacyCompactionContent(content);
    expect(parsed.rung).toBe('auto');
    expect(parsed.content).toBe('Sesión compactada · resumen · 182.0k → 41.0k tokens');
    expect(parsed.compactionDetail).toContain('30 mensajes reemplazados');
  });

  test('the old pre-redesign shape ("[Compactado]\\nsummary") has no rung and the whole rest is the detail', () => {
    const parsed = parseLegacyCompactionContent('[Compactado]\nresumen antiguo');
    expect(parsed.rung).toBeUndefined();
    expect(parsed.content.length).toBeGreaterThan(0);
  });

  test('content with no [Compactado prefix at all is returned unchanged, no detail', () => {
    const parsed = parseLegacyCompactionContent('texto normal');
    expect(parsed.content).toBe('texto normal');
    expect(parsed.compactionDetail).toBeUndefined();
  });
});

// Lote 260: the core sends the facts of a compaction notice and the web words
// them in the reader's language — never one bilingual "es / en" string.
describe('compactionNoticeText', () => {
  test('the tail notice speaks Spanish to an es reader, with the count', () => {
    const text = compactionNoticeText(copyFor('es'), {
      kind: 'tail_condensed',
      stubbed_results: 30,
      chars_removed: 12_000,
    });
    expect(text).toContain('conservó enteros');
    expect(text).toContain('30');
    expect(text).not.toContain('Compaction kept');
    expect(text).not.toContain(' / ');
  });

  test('the tail notice speaks English to an en reader', () => {
    const text = compactionNoticeText(copyFor('en'), {
      kind: 'tail_condensed',
      stubbed_results: 30,
      chars_removed: 12_000,
    });
    expect(text).toContain('Compaction kept');
    expect(text).toContain('30');
    expect(text).not.toContain('conservó enteros');
    expect(text).not.toContain(' / ');
  });

  test('the summary-cut notice carries the finish reason, in either language', () => {
    const es = compactionNoticeText(copyFor('es'), { kind: 'summary_cut', finish_reason: 'length' });
    const en = compactionNoticeText(copyFor('en'), { kind: 'summary_cut', finish_reason: 'length' });
    expect(es).toContain('no se aplicó');
    expect(es).toContain('length');
    expect(en).toContain('not applied');
    expect(en).toContain('length');
    expect(es).not.toContain(' / ');
    expect(en).not.toContain(' / ');
  });

  test('a kind this build does not know is dropped, not shown half-translated', () => {
    expect(compactionNoticeText(copyFor('es'), { kind: 'something_else' })).toBeNull();
    expect(compactionNoticeText(copyFor('es'), {})).toBeNull();
  });
});
