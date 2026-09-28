/** Building the web's compaction marker (design point D, 2026-09-28
 *  redesign): "which rung ran and «182k → 41k tokens»", expandable to show
 *  the auto rung's summary and/or the before/after report (messages/tokens,
 *  what was dropped, the error if the summary call failed).
 *
 *  Two sources feed the SAME marker shape:
 *   - `compactionMarkerFromReport`: a live `compacted` WS event, which
 *     carries the structured `report` JSON straight from `blazer-core`'s
 *     `CompactionReport` (see `ServerMessage::Compacted` in
 *     blazer-common/src/protocol.rs).
 *   - `parseLegacyCompactionContent`: a reload's `session_loaded` history,
 *     where the marker arrives as ALREADY-FORMATTED (Spanish-default)
 *     `content` text — `protocol_session_from_entries` in blazer-core has no
 *     access to the viewer's locale (see its doc comment) — in the shape
 *     `"[Compactado:{tag}]\n{collapsed}\n{expanded}"`, or, for entries
 *     written before the redesign, `"[Compactado]\n{summary}"`.
 */
import type { ChatMessageKind } from '$lib/types';

type Copy = Record<string, string>;

export type CompactionRung = 'auto' | 'micro' | 'emergency';

/** Mirrors `blazer_core::session::CompactionReport`, decoded from the raw
 *  JSON `ServerMessage::Compacted.report` carries (server has no typed
 *  shared struct for it — see that field's doc comment). */
export interface CompactionReport {
  rung: CompactionRung;
  trigger: 'threshold' | 'overflow' | 'manual';
  messages_before: number;
  messages_after: number;
  tokens_before: number;
  tokens_after: number;
  dropped: string;
  error?: string | null;
}

export interface CompactionMarkerFields {
  content: string;
  kind: ChatMessageKind;
  compactionDetail?: string;
}

function compactTokenCount(value: number): string {
  if (!Number.isFinite(value)) return '0';
  if (value < 1000) return String(Math.round(value));
  if (value < 999_950) return `${(value / 1_000).toFixed(1)}k`;
  return `${(value / 1_000_000).toFixed(1)}M`;
}

function fill(template: string, vars: Record<string, string | number>): string {
  return Object.entries(vars).reduce(
    (text, [key, value]) => text.replaceAll(`{${key}}`, String(value)),
    template,
  );
}

const RUNG_KEY: Record<CompactionRung, string> = {
  auto: 'compactMarkerAuto',
  micro: 'compactMarkerMicro',
  emergency: 'compactMarkerEmergency',
};

/** Build the marker from a live `compacted` event. `report` is `null` for
 *  entries written before the redesign added it (or the rare construction
 *  site that predates the field) — `fallback` (the event's own top-level
 *  `messages_compacted`/`tokens_before`/`tokens_after`) keeps those legible
 *  instead of showing nothing. */
export function compactionMarkerFromReport(
  copy: Copy,
  report: CompactionReport | null,
  summary: string,
  fallback?: { messagesCompacted: number; tokensBefore: number; tokensAfter: number },
): CompactionMarkerFields {
  if (!report) {
    const before = fallback?.tokensBefore ?? 0;
    const after = fallback?.tokensAfter ?? 0;
    const content = fill(copy.compactMarkerAuto, {
      before: compactTokenCount(before),
      after: compactTokenCount(after),
    });
    return {
      content,
      kind: 'compaction',
      compactionDetail: summary.trim() || undefined,
    };
  }

  const content = fill(copy[RUNG_KEY[report.rung]] ?? copy.compactMarkerAuto, {
    before: compactTokenCount(report.tokens_before),
    after: compactTokenCount(report.tokens_after),
  });

  const parts: string[] = [];
  if (summary.trim()) parts.push(summary.trim());
  parts.push(
    fill(copy.compactMarkerReport, {
      messagesBefore: report.messages_before,
      messagesAfter: report.messages_after,
      tokensBefore: report.tokens_before,
      tokensAfter: report.tokens_after,
      dropped: report.dropped,
    }),
  );
  if (report.error) {
    parts.push(fill(copy.compactMarkerError, { error: report.error }));
  }

  return { content, kind: 'compaction', compactionDetail: parts.join('\n\n') };
}

/** Parse the Rust-authored reload-time marker content (see module doc) into
 *  the same `{content, compactionDetail}` shape the live path produces —
 *  minus localization, which that text never had to begin with. */
export function parseLegacyCompactionContent(raw: string): {
  rung?: CompactionRung;
  content: string;
  compactionDetail?: string;
} {
  const tagged = raw.match(/^\[Compactado:(auto|micro|emergency)\]\n([^\n]*)\n([\s\S]*)$/);
  if (tagged) {
    const [, rung, collapsed, expanded] = tagged;
    return {
      rung: rung as CompactionRung,
      content: collapsed,
      compactionDetail: expanded.trim() || undefined,
    };
  }
  const legacy = raw.match(/^\[Compactado\]\n([\s\S]*)$/);
  if (legacy) {
    // Pre-redesign entries carry only the summary prose, no rung/report —
    // shown as-is (there is nothing structured to collapse behind a toggle).
    return { content: legacy[1], compactionDetail: undefined };
  }
  return { content: raw };
}
