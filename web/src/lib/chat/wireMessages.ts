// What the server puts on the wire for a stored conversation, and how this
// client draws it.
//
// Two readers share it: the ordinary chat (a `session_loaded` answer) and the
// remote pane (the snapshot a session on somebody's computer sends when a
// watcher arrives). Same wire shape, same bubbles — that is the point of the
// remote design, so the mapping lives in one place.

import type { Attachment, ChatMessage, ChatMessageKind } from '$lib/types';
import { parseLegacyCompactionContent } from '$lib/chat/compactionMarker';
import { cutMarkInTheScreenLanguage, type CutMarks } from '$lib/chat/cutMarks';

export type WireToolStatus =
  | 'pending'
  | 'awaiting_approval'
  | { running?: { percent?: number; elapsed_ms?: number } }
  | { success?: { duration_ms?: number } }
  | { error?: { message?: string } }
  | 'rejected';

export interface WireToolResult {
  success?: boolean;
  output?: string;
  error?: string | null;
}

export interface WireToolCall {
  id: string;
  tool_name: string;
  args: unknown;
  status: WireToolStatus;
  result?: WireToolResult | null;
}

export interface WireChatMessage {
  id: string;
  role: 'user' | 'assistant' | 'system';
  content: string;
  thinking?: string | null;
  tools?: WireToolCall[];
  attachments?: Array<{
    id: string;
    name: string;
    mimeType?: string | null;
    kind?: string | null;
    relativePath?: string | null;
    sizeBytes?: number | null;
  }>;
  /** What kind of message this is when it is not just prose. Free-form on the
   *  wire; `mapWireMessageKind` keeps only the values this client renders. */
  kind?: string | null;
  timestamp: string;
}

/** Kinds the server sends that this client knows how to render. Anything else
 *  is dropped rather than passed through, so an unknown kind falls back to the
 *  ordinary bubble instead of silently matching nothing. */
const WIRE_MESSAGE_KINDS: readonly string[] = ['injected', 'research_report', 'compaction'];

/** A failed turn's sentence, on the wire. See `SessionEntry::TurnFailed` in
 *  blazer-core: the card the live chat paints from its `error` frame, kept in
 *  the transcript so a reload paints it again. Not in `WIRE_MESSAGE_KINDS`
 *  because it is not a bubble — `mapWireMessages` folds it into the message it
 *  belongs to and never yields a row of its own. */
const TURN_FAILED_KIND = 'turn_failed';

export function mapWireMessageKind(kind: string | null | undefined): ChatMessageKind | undefined {
  return kind && WIRE_MESSAGE_KINDS.includes(kind) ? (kind as ChatMessageKind) : undefined;
}

export function mapWireToolStatus(status: WireToolStatus): 'running' | 'done' | 'error' {
  if (status === 'pending' || status === 'awaiting_approval') return 'running';
  if (status === 'rejected') return 'error';
  if (typeof status === 'object' && status !== null) {
    if ('error' in status) return 'error';
    if ('success' in status) return 'done';
    return 'running';
  }
  return 'running';
}

export function mapWireAttachmentKind(kind?: string | null, mimeType?: string | null): Attachment['type'] {
  const normalizedKind = (kind ?? '').toLowerCase();
  const normalizedMime = (mimeType ?? '').toLowerCase();

  if (normalizedKind === 'markdown') return 'md';
  if (normalizedKind === 'code') return 'code';
  if (normalizedKind === 'image' || normalizedMime.startsWith('image/')) return 'img';
  if (normalizedKind === 'audio' || normalizedMime.startsWith('audio/')) return 'aud';
  if (normalizedKind === 'pdf' || normalizedMime === 'application/pdf') return 'pdf';
  if (normalizedKind === 'spreadsheet') return 'xls';
  if (normalizedKind === 'presentation') return 'ppt';
  if (normalizedKind === 'document' || normalizedKind === 'docx') return 'doc';
  if (normalizedMime.includes('markdown')) return 'md';
  if (normalizedMime.includes('sheet') || normalizedMime.includes('excel')) return 'xls';
  if (normalizedMime.includes('presentation') || normalizedMime.includes('powerpoint')) return 'ppt';
  if (normalizedMime.includes('word') || normalizedMime.includes('document')) return 'doc';
  return 'code';
}

/** The stored conversation as chat bubbles. `clock` turns a stored timestamp
 *  into the short label the bubble shows (the caller owns the language), and
 *  `cut` are the two sentences a cut turn is worded with in that language. */
export function mapWireMessages(
  messages: WireChatMessage[],
  clock: (timestamp: string) => string,
  cut: CutMarks,
): ChatMessage[] {
  const mapped: ChatMessage[] = [];
  // A reload's `SessionEntry::Compaction` marker is role System (see
  // `protocol_session_from_entries` in blazer-core) — everything else this
  // client ever renders is user/assistant, so it is singled out here rather
  // than opening the filter to every System message.
  const renderable = messages.filter(
    (message) =>
      message.role === 'user' ||
      message.role === 'assistant' ||
      (message.role === 'system' && message.kind === 'compaction'),
  );

  for (const message of renderable) {
    // A failed turn is not a bubble: it is the sentence the live chat puts on
    // the message the turn belongs to (see `markTurnUnanswered` in
    // ws.svelte.ts). On the person's message when nothing answered it — that is
    // the one carrying the retry — and on the answer when the turn died after
    // writing (the live path's `last.errorText`). Attaching it here keeps the
    // drawing in `MessageList` untouched: same card, same button, same place.
    if (message.kind === TURN_FAILED_KIND) {
      const owner = mapped[mapped.length - 1];
      if (owner) {
        owner.errorText = message.content;
      } else {
        // Nothing came before it: a card with nothing under it is still better
        // than a session that answers nothing and explains nothing.
        mapped.push({
          id: message.id,
          role: 'assistant' as const,
          content: '',
          timestamp: clock(message.timestamp),
          done: true,
          errorText: message.content,
        });
      }
      continue;
    }

    // The reload path's marker text is Rust-authored, Spanish-default,
    // rung-tagged prose (design point B/D) — split it into the same
    // {content, compactionDetail} shape the live `compacted` event
    // produces, so both render through the same `<details>` in
    // MessageList.svelte.
    if (message.kind === 'compaction') {
      const parsed = parseLegacyCompactionContent(message.content);
      mapped.push({
        id: message.id,
        role: 'assistant' as const,
        content: parsed.content,
        compactionDetail: parsed.compactionDetail,
        kind: 'compaction' as ChatMessageKind,
        timestamp: clock(message.timestamp),
        done: true,
      });
      continue;
    }

    mapped.push({
      id: message.id,
      role: message.role,
      content: cutMarkInTheScreenLanguage(message.content, message.kind, cut),
      kind: mapWireMessageKind(message.kind),
      timestamp: clock(message.timestamp),
      thinkingContent: message.thinking ?? undefined,
      isThinking: Boolean(message.thinking && message.thinking.trim().length > 0),
      done: true,
      attachments: (message.attachments ?? []).map((attachment) => ({
        id: attachment.id,
        name: attachment.name,
        type: mapWireAttachmentKind(attachment.kind, attachment.mimeType),
        mimeType: attachment.mimeType ?? undefined,
        kind: attachment.kind ?? undefined,
        relativePath: attachment.relativePath ?? undefined,
        size: attachment.sizeBytes ? `${attachment.sizeBytes} B` : undefined,
        sizeBytes: attachment.sizeBytes ?? undefined,
      })),
      toolCalls: (message.tools ?? []).map((tool) => ({
        id: tool.id,
        name: tool.tool_name,
        args: JSON.stringify(tool.args),
        status: mapWireToolStatus(tool.status),
        output: tool.result?.output,
      })),
    });
  }

  return mapped;
}
