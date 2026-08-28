import { parseRunEvent } from '$lib/runnerProtocol';
import { codeRunner } from '$lib/codeRunner.svelte';
import type { Attachment, ChatMessage, ChatMessageKind, CanvasState } from '$lib/types';
import { CanvasParser, type ParsedCanvasEditState, type ParsedCanvasState } from '$lib/canvas-parser';
import {
  app,
  fetchCoderJobs,
  fetchGithubAccounts,
  hydrateServerChatSession,
  ensureCanvasState,
  fetchProjects,
  replaceChatSessions,
  removeChatSession,
  setChatSessionMetadata,
  updateActiveChatSession,
  syncResearchCanvas,
  openResearchCanvas,
} from './app.svelte';
import { conn, directBaseUrl, isServerMode as isServerConnectionMode, openAiCompatUrl, serverFetch, serverWebSocketUrl, effectiveServerUrl } from './connection.svelte';
import { buildPromptProfile } from '$lib/promptProfiles';
import { splitThinkingChunk } from '$lib/thinkStream';
import { projectSlugFromWorkspace } from '$lib/projectBinding';
import { copyFor } from '$lib/i18n';
import type { ResearchCardData } from '$lib/types';

export type WsStatus = 'idle' | 'connecting' | 'connected' | 'error' | 'closed';

export const ws = $state({
  status: 'idle' as WsStatus,
  builderSessionId: null as string | null,
  builderMessages: [] as ChatMessage[],
  /// Which project slug the current builder session/draft belongs to. Lets the
  /// panel RESUME (instead of restart) when it remounts after the user visits
  /// another tab — the draft form used to be component-local state and died
  /// with the component (live finding 2026-07-08: "el borrador se ha perdido").
  builderSlug: null as string | null,
  /// The ACTIVE agent draft form, survives panel remounts. Cleared on save or
  /// when a different project's builder opens. The active draft's chat lives in
  /// builderMessages/builderSessionId above; parked (non-active) drafts are
  /// snapshotted into `agentDrafts` below.
  agentDraft: null as any | null,
  /// All open agent drafts for the current builder project, each shown as a
  /// discardable tab. Snapshots (not live refs) — the active draft's snapshot
  /// is refreshed from the live form/chat whenever the user switches away.
  /// In-memory only (lost on full reload), reset when a different project opens.
  agentDrafts: [] as Array<{ id: string; form: any; messages: ChatMessage[]; sessionId: string }>,
  builderGenerating: false,
  onUpdateAgentDraft: null as ((args: any) => boolean) | null,
  /// True while the in-flight turn was sent with the Deep Research toggle on.
  /// Drives the "Investigando…" affordance on the pending message (spec §B1).
  pendingDeepResearch: false,
});

let _socket: WebSocket | null = null;
const _labelingSessions = new Set<string>();
let _pendingInitialSessionLoad = false;
let _lastSendSignature = '';
let _lastSendAt = 0;
// Tracks whether the current stream is inside a <think>…</think> block.
// Reset on every new user message so it never leaks between turns.
let _inThinking = false;
// True once at least one thinking chunk has been received in the current turn.
// Used to detect the transition from thinking → normal content and set isThinkingDone.
let _hadThinkingInTurn = false;
// Buffer to hold back partial <think> or </think> tags that span chunk boundaries.
let _thinkTagBuffer = '';
// Canvas streaming parser — one instance per streaming turn.
const _canvasParser = new CanvasParser();
const _canvasGeneratedContent = new Map<string, string>();
// When the agent emits a tool request, the next streamed thinking/content should
// start a fresh assistant message so reasoning after tools doesn't collapse into
// the previous pre-tool block.
let _needsAssistantRollover = false;

function clientContext() {
  const canvas = ensureCanvasState();
  const active = canvas.canvases.find((entry) => entry.id === canvas.activeCanvasId) ?? null;
  return {
    canvas_active: canvas.active,
    active_canvas: active ? {
      id: active.id,
      title: active.title,
      type: active.type,
      language: active.language,
      content_length: active.content.length,
    } : null,
    canvases: canvas.canvases.map((entry) => ({
      id: entry.id,
      title: entry.title,
      type: entry.type,
      language: entry.language,
      content_length: entry.content.length,
    })),
    canvas_instruction: 'If the user asks to edit or improve an existing canvas by title, use canvas_edit plus a :::canvasedit ... :::end SEARCH/REPLACE patch. Use canvas with a different title only for a separate artifact.',
  };
}

function normalizeCanvasType(value: unknown): import('$lib/types').CanvasType {
  return value === 'markdown' || value === 'code' || value === 'slides' ? value : 'html';
}

function canvasIdentity(title: string, type: import('$lib/types').CanvasType): string {
  return `${type}:${title.trim().toLowerCase().replace(/\s+/g, ' ') || 'canvas'}`;
}

function findCanvasByIdentity(
  canvas: CanvasState,
  title: string,
  type: import('$lib/types').CanvasType,
) {
  const key = canvasIdentity(title, type);
  return canvas.canvases.find((entry) => canvasIdentity(entry.title, entry.type) === key);
}

function upsertCanvas(
  canvas: CanvasState,
  attrs: {
    title?: string;
    type?: unknown;
    language?: string;
    content?: string;
  },
  options: { clearGenerated?: boolean } = {},
) {
  const type = normalizeCanvasType(attrs.type);
  const title = attrs.title?.trim() || 'Canvas';
  const content = attrs.content ?? '';
  let target = findCanvasByIdentity(canvas, title, type);
  if (!target) {
    target = {
      id: crypto.randomUUID(),
      title,
      type,
      content,
      language: attrs.language,
      createdAt: Date.now(),
    };
    canvas.canvases.push(target);
  } else {
    target.title = title;
    target.type = type;
    if (attrs.language !== undefined) target.language = attrs.language;
    if (attrs.content !== undefined) target.content = content;
  }
  if (options.clearGenerated) {
    _canvasGeneratedContent.set(target.id, content);
  }
  canvas.activeCanvasId = target.id;
  if (!canvas.userClosed) {
    canvas.active = true;
  }
  return target;
}

function stripOneTrailingNewline(value: string): string {
  return value.replace(/\r?\n$/, '');
}

function replaceWithLineEndingFallback(source: string, oldText: string, newText: string) {
  if (source.includes(oldText)) {
    return { ok: true, content: source.replace(oldText, newText) };
  }

  const strippedOld = stripOneTrailingNewline(oldText);
  const strippedNew = stripOneTrailingNewline(newText);
  if (strippedOld !== oldText && source.includes(strippedOld)) {
    return { ok: true, content: source.replace(strippedOld, strippedNew) };
  }

  const normalizedSource = source.replace(/\r\n/g, '\n');
  const normalizedOld = oldText.replace(/\r\n/g, '\n');
  if (normalizedSource.includes(normalizedOld)) {
    const normalizedNew = newText.replace(/\r\n/g, '\n');
    return { ok: true, content: normalizedSource.replace(normalizedOld, normalizedNew) };
  }

  const normalizedStrippedOld = stripOneTrailingNewline(normalizedOld);
  if (normalizedStrippedOld !== normalizedOld && normalizedSource.includes(normalizedStrippedOld)) {
    return {
      ok: true,
      content: normalizedSource.replace(normalizedStrippedOld, stripOneTrailingNewline(newText.replace(/\r\n/g, '\n'))),
    };
  }

  return { ok: false, content: source };
}

function applySearchReplacePatch(source: string, patch: string) {
  const blockRe = /<<<<<<< SEARCH\r?\n([\s\S]*?)\r?\n=======\r?\n([\s\S]*?)\r?\n>>>>>>> REPLACE/g;
  let match: RegExpExecArray | null;
  let next = source;
  let count = 0;

  while ((match = blockRe.exec(patch)) !== null) {
    const oldText = match[1] ?? '';
    const newText = match[2] ?? '';
    const result = replaceWithLineEndingFallback(next, oldText, newText);
    if (!result.ok) {
      return {
        ok: false,
        content: source,
        error: `SEARCH block not found:\n${stripOneTrailingNewline(oldText).slice(0, 600)}`,
      };
    }
    next = result.content;
    count += 1;
  }

  if (count > 0) {
    return { ok: true, content: next, count };
  }

  const insertRe = /^@@\s+insert\s+(before|after)\s+(?:"([^"]+)"|'([^']+)')\s*\r?\n([\s\S]*)$/i;
  const insert = patch.trimEnd().match(insertRe);
  if (insert) {
    const where = insert[1] as 'before' | 'after';
    const needle = insert[2] ?? insert[3] ?? '';
    const text = insert[4] ?? '';
    const idx = source.indexOf(needle);
    if (idx === -1) {
      return { ok: false, content: source, error: `Insert anchor not found: ${needle.slice(0, 200)}` };
    }
    const at = where === 'before' ? idx : idx + needle.length;
    return {
      ok: true,
      content: `${source.slice(0, at)}${text}${source.slice(at)}`,
      count: 1,
    };
  }

  return {
    ok: false,
    content: source,
    error: 'No valid SEARCH/REPLACE or @@ insert operation found in canvas edit block.',
  };
}

function applyCanvasEdit(edit: ParsedCanvasEditState): void {
  const canvas = ensureCanvasState();
  const type = normalizeCanvasType(edit.type);
  const title = edit.title?.trim() || canvas.canvases.find(c => c.id === canvas.activeCanvasId)?.title || 'Canvas';
  const target = findCanvasByIdentity(canvas, title, type)
    ?? canvas.canvases.find(c => c.id === canvas.activeCanvasId);

  if (!target) {
    sendRuntimeContext(`Canvas edit failed: no canvas named "${title}" (${type}) is open.`);
    return;
  }

  const result = applySearchReplacePatch(target.content, edit.content);
  if (!result.ok) {
    sendRuntimeContext(
      `Canvas edit failed in "${target.title}" (${target.language || target.type}).\n${result.error}\n\nCurrent canvas starts with:\n${target.content.slice(0, 1200)}`,
    );
    return;
  }

  target.content = result.content;
  if (edit.language) target.language = edit.language;
  canvas.activeCanvasId = target.id;
  if (!canvas.userClosed) {
    canvas.active = true;
  }
  canvas.viewMode = target.type === 'code' ? 'code' : 'preview';
  _canvasGeneratedContent.set(target.id, target.content);
}

// A :::canvas block is taken as literal, final content — unlike :::canvasedit
// it never runs through applySearchReplacePatch. If a model puts diff syntax
// there by mistake (confusing "open a new canvas" with "patch an existing
// one"), the raw <<<<<<< SEARCH / ======= / >>>>>>> REPLACE markers would
// otherwise render verbatim as if they were real content. Catch that instead
// of showing it to the user, and tell the model which block type to use.
const LEAKED_PATCH_SYNTAX_RE = /<<<<<<< SEARCH\r?\n[\s\S]*?\r?\n=======\r?\n[\s\S]*?\r?\n>>>>>>> REPLACE/;

function flagLeakedPatchSyntaxInCanvas(parsed: ParsedCanvasState): void {
  if (!LEAKED_PATCH_SYNTAX_RE.test(parsed.content)) return;

  const canvas = ensureCanvasState();
  const type = normalizeCanvasType(parsed.type);
  const title = parsed.title?.trim() || 'Canvas';
  const target = findCanvasByIdentity(canvas, title, type);
  if (target) {
    target.content = `<!-- canvas open failed: contained SEARCH/REPLACE patch syntax instead of real content -->`;
    _canvasGeneratedContent.set(target.id, target.content);
  }

  sendRuntimeContext(
    `Canvas "${title}" (${type}) failed: its content contained SEARCH/REPLACE patch markers ` +
    `(<<<<<<< SEARCH / ======= / >>>>>>> REPLACE) instead of real ${type} content. ` +
    `Those markers are only valid inside a :::canvasedit block when patching an EXISTING canvas. ` +
    `To open a NEW canvas, use :::canvas with the actual rendered content, not a patch. Try again.`,
  );
}

function defaultSessionTitle(): string {
  return copyFor(app.locale).newConversation;
}

function normalizeWhitespace(text: string | undefined | null): string {
  return (text ?? '').replace(/\s+/g, ' ').trim();
}

function truncate(text: string, maxChars: number): string {
  const normalized = normalizeWhitespace(text);
  if (normalized.length <= maxChars) return normalized;
  return `${normalized.slice(0, maxChars).trim()}…`;
}

function rollingContextSummary(omitted: ChatMessage[]): { role: 'assistant'; content: string } | null {
  if (omitted.length === 0) return null;

  const copy = copyFor(app.locale);
  const header = copy.rollingContextSummary.replace('{count}', String(omitted.length));
  const lines = [header];

  for (const message of omitted.slice(-6)) {
    const cleanMsgContent = message.content.replace(/:::(?:canvas|canvasedit)[^\n]*\n[\s\S]*?(?::::end|$)/g, '').trim();
    const snippet = truncate(cleanMsgContent, 160);
    if (!snippet) continue;
    const role = message.role === 'assistant' ? copy.roleAssistant : copy.roleUser;
    lines.push(`- ${role}: ${snippet}`);
  }

  return {
    role: 'assistant',
    content: lines.join('\n'),
  };
}

function windowedHistory(messages: ChatMessage[], assistantIdToExclude?: string): Array<{ role: 'user' | 'assistant'; content: string }> {
  const conversation = messages
    .filter((message) => message.role === 'user' || message.role === 'assistant')
    .filter((message) => message.id !== assistantIdToExclude)
    .filter((message) => normalizeWhitespace(message.content).length > 0);

  const keepRecent = 10;
  const maxChars = 12_000;
  const recentStart = Math.max(0, conversation.length - keepRecent);
  const recent = conversation.slice(recentStart);
  let consumed = recent.reduce((sum, message) => sum + normalizeWhitespace(message.content).length, 0);
  const included = new Set(recent.map((message) => message.id));

  for (let index = recentStart - 1; index >= 0; index -= 1) {
    const candidate = conversation[index];
    const size = normalizeWhitespace(candidate.content).length;
    if (consumed + size > maxChars) continue;
    included.add(candidate.id);
    consumed += size;
  }

  const omitted = conversation.filter((message) => !included.has(message.id));
  const result: Array<{ role: 'user' | 'assistant'; content: string }> = [];
  const summary = rollingContextSummary(omitted);
  if (summary) result.push(summary);

  for (const message of conversation) {
    if (!included.has(message.id)) continue;
    // conversation is pre-filtered to user/assistant above, so the role narrows.
    result.push({
      role: message.role as 'user' | 'assistant',
      content: message.content,
    });
  }

  return result;
}

function extractTag(raw: string, tag: string): string {
  const match = raw.match(new RegExp(`<${tag}>([\\s\\S]*?)<\\/${tag}>`, 'i'));
  return normalizeWhitespace(match?.[1] ?? '');
}

type WireToolStatus =
  | 'pending'
  | 'awaiting_approval'
  | { running?: { percent?: number; elapsed_ms?: number } }
  | { success?: { duration_ms?: number } }
  | { error?: { message?: string } }
  | 'rejected';

interface WireToolResult {
  success?: boolean;
  output?: string;
  error?: string | null;
}

interface WireToolCall {
  id: string;
  tool_name: string;
  args: unknown;
  status: WireToolStatus;
  result?: WireToolResult | null;
}

interface WireSession {
  id: string;
  name: string;
  preview?: string | null;
  mode: string;
  workspace: string;
  agent_slug?: string | null;
  created_at: string;
  updated_at: string;
  message_count: number;
  ephemeral?: boolean;
}

interface WireChatMessage {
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
const WIRE_MESSAGE_KINDS: readonly string[] = ['injected', 'research_report'];

function mapWireMessageKind(kind: string | null | undefined): ChatMessageKind | undefined {
  return kind && WIRE_MESSAGE_KINDS.includes(kind) ? (kind as ChatMessageKind) : undefined;
}

/// Artifacts published during the turn in flight, waiting to be moved onto the
/// turn's final assistant message when it closes.
let _pendingArtifacts: Attachment[] = [];

/// Build an attachment from an `artifact_publish` tool result. The tool returns
/// the catalog record itself, so the UI needs nothing the server isn't already
/// sending — which matters because the only other delivery path is the session
/// reload, and an ephemeral chat never reloads.
function parsePublishedArtifact(output: string | undefined): Attachment | null {
  if (!output) return null;
  try {
    const record = JSON.parse(output) as Record<string, unknown>;
    const id = record.id as string | undefined;
    const name = record.originalName as string | undefined;
    const relativePath = record.relativePath as string | undefined;
    if (!id || !name) return null;
    const mimeType = record.mimeType as string | undefined;
    const kind = record.kind as string | undefined;
    const sizeBytes = record.sizeBytes as number | undefined;
    return {
      id,
      name,
      type: mapWireAttachmentKind(kind ?? null, mimeType ?? null),
      mimeType,
      kind,
      relativePath,
      size: sizeBytes ? `${sizeBytes} B` : undefined,
    };
  } catch {
    return null;
  }
}

function formatClock(timestamp: string): string {
  if (!timestamp || timestamp.includes('Invalid')) return now();
  const date = new Date(timestamp);
  if (Number.isNaN(date.getTime())) return now();
  return date.toLocaleTimeString(app.locale === 'en' ? 'en-US' : 'es-ES', {
    hour: '2-digit',
    minute: '2-digit',
  });
}

function mapWireSession(session: WireSession) {
  // The server stamps the project slug into `workspace` (or the "server"
  // sentinel when the session isn't in a project). Trust that field directly
  // instead of gating on app.projects being loaded — on F5 the project list is
  // fetched asynchronously and is usually still empty when session_list
  // arrives, which used to drop the grouping and dump the session into
  // "Recientes". See projectSlugFromWorkspace + projectBinding.ts.
  const projectSlug = projectSlugFromWorkspace(session.workspace);
  return {
    id: session.id,
    title: session.name,
    preview: session.preview ?? '',
    // lastAt must stay a parseable date (Sidebar sorts via Date.parse) — this
    // file's now() intentionally returns display text ("23:24") for chat
    // bubbles, so it can't be reused here if updated_at is missing.
    lastAt: session.updated_at || new Date().toISOString(),
    mode: session.mode,
    projectSlug,
    agentSlug: session.agent_slug ?? undefined,
    ephemeral: session.ephemeral ?? false,
  };
}

function mapWireToolStatus(status: WireToolStatus): 'running' | 'done' | 'error' {
  if (status === 'pending' || status === 'awaiting_approval') return 'running';
  if (status === 'rejected') return 'error';
  if (typeof status === 'object' && status !== null) {
    if ('error' in status) return 'error';
    if ('success' in status) return 'done';
    return 'running';
  }
  return 'running';
}

function refreshProjectsForSessionHierarchy(): void {
  if (!isServerConnectionMode(conn.config) || conn.status !== 'connected') return;
  fetchProjects();
}

function mapWireAttachmentKind(kind?: string | null, mimeType?: string | null): Attachment['type'] {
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

function mapWireMessages(messages: WireChatMessage[]): ChatMessage[] {
  return messages
    .filter((message) => message.role === 'user' || message.role === 'assistant')
    .map((message) => ({
      id: message.id,
      role: message.role,
      content: message.content,
      kind: mapWireMessageKind(message.kind),
      timestamp: formatClock(message.timestamp),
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
      })),
      toolCalls: (message.tools ?? []).map((tool) => ({
        id: tool.id,
        name: tool.tool_name,
        args: JSON.stringify(tool.args),
        status: mapWireToolStatus(tool.status),
        output: tool.result?.output,
      })),
    }));
}

export function sendSocketMessage(payload: Record<string, unknown>): void {
  if (!_socket || _socket.readyState !== WebSocket.OPEN) {
    console.warn('[blazer:ws] blocked send because WebSocket is not open:', payload.type);
    return;
  }
  _socket.send(JSON.stringify(payload));
}

export function sendRuntimeContext(content: string): void {
  if (!app.activeChatId || !content.trim()) return;
  sendSocketMessage({
    type: 'runtime_context',
    session_id: app.activeChatId,
    content,
  });
}

// ── Coder job controls (stop / clarify / answer) ───────────────────────────

/** Hard-stop a running coder job. Leaves the worktree on the server as-is. */
export function cancelCoderJob(sessionId: string): void {
  sendSocketMessage({ type: 'cancel_coder_job', session_id: sessionId });
}

/** Send a clarification/pointer to a running job without stopping it. */
export function steerCoderJob(sessionId: string, text: string): void {
  if (!text.trim()) return;
  sendSocketMessage({ type: 'steer_coder_job', session_id: sessionId, text });
}

/** Answer a question the agent asked (AskUserQuestion). */
export function answerCoderQuestion(sessionId: string, answer: string): void {
  if (!answer.trim()) return;
  sendSocketMessage({ type: 'answer_coder_question', session_id: sessionId, answer });
}

/** Answer the research plan gate (Aceptar/Rechazar) over the ask channel. */
/** Gate asks already answered, so a second click cannot answer one twice.
 *  The card's state does not flip until the server replies, which leaves a
 *  window of a few hundred milliseconds where Accept is still live — long
 *  enough for an impatient double-click to approve the plan twice and put two
 *  answers on the same ask. */
const answeredGates = new Set<string>();

export function answerResearchGate(answer: string): void {
  const card = app.researchCard;
  if (!card?.askId || card.state !== 'plan') return;
  if (answeredGates.has(card.askId)) return;
  const trimmed = answer.trim();
  if (!trimmed) return;
  answeredGates.add(card.askId);
  sendSocketMessage({
    type: 'answer_user_question',
    session_id: app.activeChatId ?? '',
    id: card.askId,
    answer: trimmed,
  });
}

export function requestSessionList(): void {
  sendSocketMessage({ type: 'list_sessions', surface: 'web' });
}

export function requestLoadSession(id: string): void {
  if (!id.trim()) return;
  sendSocketMessage({ type: 'load_session', id, surface: 'web' });
}

export function requestDeleteSession(id: string): void {
  if (!id.trim()) return;
  sendSocketMessage({ type: 'delete_session', id, surface: 'web' });
}

export function requestMoveSessionToProject(id: string, projectSlug: string | null): void {
  if (!id.trim()) return;
  sendSocketMessage({ type: 'move_session_to_project', id, project_slug: projectSlug, surface: 'web' });
}

function updateServerSessionMetadata(id: string, title?: string, preview?: string): void {
  if (!isServerConnectionMode(conn.config)) return;
  sendSocketMessage({
    type: 'update_session_metadata',
    id,
    title,
    preview,
    surface: 'web',
  });
}

export function toggleIncognitoSessionPersistence(id: string): void {
  if (!isServerConnectionMode(conn.config)) return;
  sendSocketMessage({
    type: 'update_session_metadata',
    id,
    ephemeral: false,
    surface: 'web',
  });
}

async function runMetadataCompletion(system: string, prompt: string): Promise<string> {
  if (conn.config.mode === 'direct') {
    const baseUrl = directBaseUrl();
    const model = conn.config.model?.trim();
    const apiKey = conn.config.apiKey?.trim();
    if (!baseUrl || !model) throw new Error('Direct provider is not configured');

    const headers: HeadersInit = { 'content-type': 'application/json' };
    if (apiKey) headers.authorization = `Bearer ${apiKey}`;

    const response = await fetch(openAiCompatUrl(baseUrl, '/chat/completions'), {
      method: 'POST',
      headers,
      body: JSON.stringify({
        model,
        stream: false,
        temperature: 0.2,
        max_tokens: 120,
        messages: [
          { role: 'system', content: system },
          { role: 'user', content: prompt },
        ],
      }),
    });

    if (!response.ok) throw new Error(await response.text() || `HTTP ${response.status}`);
    const body = await response.json() as {
      choices?: Array<{ message?: { content?: string } }>;
    };
    return body.choices?.[0]?.message?.content?.trim() ?? '';
  }

  const response = await serverFetch(`${effectiveServerUrl()}/api/backend/complete`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({
      system,
      prompt,
      maxTokens: 120,
      temperature: 0.2,
    }),
  });

  if (!response.ok) throw new Error(await response.text() || `HTTP ${response.status}`);
  const body = await response.json() as { content?: string };
  return body.content?.trim() ?? '';
}

async function maybeGenerateSessionMetadata(sessionId: string | null): Promise<void> {
  if (!sessionId || _labelingSessions.has(sessionId)) return;
  if (app.incognito) return;

  // In server mode the server already generates metadata and sends SessionUpdated.
  // Running a second client-side completion would race and could overwrite the
  // server title with template placeholder text, so bail out early.
  if (conn.config.mode !== 'direct') return;

  const session = app.chatSessions.find((entry) => entry.id === sessionId);
  const messages = sessionId === app.activeChatId ? app.messages : (app.chatMessages[sessionId] ?? []);
  const firstUser = messages.find((message) => message.role === 'user' && normalizeWhitespace(message.content).length > 0);
  const firstAssistant = messages.find((message) => message.role === 'assistant' && normalizeWhitespace(message.content).length > 0);
  if (!firstUser || !firstAssistant) return;

  const rawFallbackTitle = truncate(firstUser.content, 60);
  const shouldRetitle = !session
    || !session.title
    || session.title === defaultSessionTitle()
    || session.title === rawFallbackTitle;
  const cleanFirstAssistant = firstAssistant.content.replace(/:::(?:canvas|canvasedit)[^\n]*\n[\s\S]*?(?::::end|$)/g, '').trim();
  const shouldResummarize = !session?.preview || session.preview === truncate(cleanFirstAssistant, 120);
  if (!shouldRetitle && !shouldResummarize) return;

  _labelingSessions.add(sessionId);
  try {
    const copy = copyFor(app.locale);
    const system = copy.metadataSystemPrompt;
    const prompt = copy.metadataUserPrompt
      .replace('{userContent}', truncate(firstUser.content, 500))
      .replace('{assistantContent}', truncate(cleanFirstAssistant, 700));

    const raw = await runMetadataCompletion(system, prompt);
    const titleRaw = extractTag(raw, 'TITLE');
    const summary = extractTag(raw, 'SUMMARY');

    // Guard: discard if the model echoed the system-prompt template text verbatim
    // (e.g. "short chat title, 2 to 6 words, no quotes" or its Spanish equivalent).
    const isTemplatePlaceholder = (t: string) =>
      /words|palabras/i.test(t) || t.length > 80;
    const title = titleRaw && !isTemplatePlaceholder(titleRaw) ? titleRaw : '';

    setChatSessionMetadata(sessionId, {
      title: title || rawFallbackTitle || defaultSessionTitle(),
      preview: summary || truncate(cleanFirstAssistant, 120),
    });
    updateServerSessionMetadata(
      sessionId,
      title || rawFallbackTitle || defaultSessionTitle(),
      summary || truncate(cleanFirstAssistant, 120),
    );
  } catch {
    // Session metadata is best-effort only.
  } finally {
    _labelingSessions.delete(sessionId);
  }
}

// Used to drop chunks if user switches chat during streaming
let _generatingSessionId: string | null = null;

export function connectWs(): void {
  if (!isServerConnectionMode(conn.config)) {
    disconnectWs();
    return;
  }
  if (_socket?.readyState === WebSocket.OPEN || _socket?.readyState === WebSocket.CONNECTING) return;

  const url = serverWebSocketUrl(effectiveServerUrl());

  ws.status = 'connecting';
  _socket = new WebSocket(url);

  _socket.onopen  = () => {
    ws.status = 'connected';
    _pendingInitialSessionLoad = true;
    requestSessionList();
    fetchCoderJobs();
  };
  _socket.onclose = () => { ws.status = 'closed'; _socket = null; };
  _socket.onerror = (ev) => { console.error('[blazer:ws] error', ev); ws.status = 'error'; };
  _socket.onmessage = (ev: MessageEvent) => {
    try { handleMessage(JSON.parse(ev.data as string) as Record<string, unknown>); }
    catch { /* ignore malformed messages */ }
  };
}

export function disconnectWs(): void {
  _socket?.close();
  _socket = null;
  ws.status = 'idle';
}

export function stopGeneration(): void {
  if (app.isGenerating || ws.builderGenerating) {
    if (conn.config.mode === 'server' && _socket?.readyState === WebSocket.OPEN) {
      const activeId = ws.builderGenerating ? ws.builderSessionId : app.activeChatId;
      _socket.send(JSON.stringify({ type: 'stop_generation', session_id: activeId ?? '' }));
    }
    if (ws.builderGenerating) {
      const last = ws.builderMessages.at(-1);
      if (last && last.role === 'assistant') last.done = true;
      ws.builderGenerating = false;
    } else {
      const last = app.messages.at(-1);
      if (last && last.role === 'assistant') last.done = true;
      app.isGenerating = false;
    }
    _generatingSessionId = null;
  }
}

export function sendChatMessage(content: string, attachments: Attachment[] = []): void {
  if (conn.config.mode === 'direct') {
    void sendDirectChatMessage(content, attachments);
    return;
  }
  if (_socket?.readyState !== WebSocket.OPEN) {
    // Not connected — optimistically add user message but flag error
    addUserMessage(content, attachments);
    app.isGenerating = false;
    return;
  }

  const sendSignature = JSON.stringify({
    sessionId: app.activeChatId ?? '',
    content: content.trim(),
    attachments: attachments.map((attachment) => ({
      id: attachment.id,
      name: attachment.name,
      type: attachment.type,
      size: attachment.size,
    })),
  });
  const nowMs = Date.now();
  if (sendSignature === _lastSendSignature && nowMs - _lastSendAt < 1200) {
    return;
  }
  _lastSendSignature = sendSignature;
  _lastSendAt = nowMs;

  // If we are already generating/running an agent, send an injection message instead of starting a new turn.
  if (app.isGenerating && app.activeChatId) {
    addUserMessage(content, attachments);
    const attachmentIds = attachments
      .map((attachment) => attachment.id?.trim())
      .filter((value): value is string => Boolean(value));
    _socket.send(JSON.stringify({
       type: 'inject_user_message',
       session_id: app.activeChatId,
       content,
       attachment_ids: attachmentIds,
       client_context: clientContext(),
    }));
    return;
  }

  _inThinking = false; // reset thinking state for new turn
  _hadThinkingInTurn = false;
  _thinkTagBuffer = '';
  _needsAssistantRollover = false;
  _canvasParser.reset();
  _canvasGeneratedContent.clear();
  const canvas = ensureCanvasState();
  canvas.userClosed = false;
  addUserMessage(content, attachments);
  updateActiveChatSession();
  _generatingSessionId = app.activeChatId;
  const attachmentIds = attachments
    .map((attachment) => attachment.id?.trim())
    .filter((value): value is string => Boolean(value));
  _socket.send(JSON.stringify({
    type:       'message',
    content,
    session_id: app.activeChatId ?? '',
    attachment_ids: attachmentIds,
    surface:    'web',
    workload:   app.mode === 'coder' ? 'autonomous' : 'chat',
    ephemeral:  app.incognito,
    client_context: clientContext(),
    provider_id: conn.config.serverProviderId?.trim() || undefined,
    model:       conn.config.serverModel?.trim() || undefined,
    // Bind the turn to its project so the server injects the knowledge manifest
    // and scopes knowledge_search to it (project-agent chats). Omitted = global.
    project:     app.activeProjectSlug ?? undefined,
    // Which of the project's agents this NEW session talks to (picked via
    // the Sidebar's agent picker when the project has 2+ agents).
    agent_slug:  app.pendingAgentSlug ?? undefined,
    // Deep Research: flat per-turn flag (spec §B1); absent when off.
    deep_research: app.deepResearch || undefined,
  }));
  app.pendingAgentSlug = null;
  app.isGenerating = true;
  // Affordance on the pending message ("Investigando…") rides on the flag the
  // turn was sent with — toggling off mid-run doesn't flip it.
  ws.pendingDeepResearch = app.deepResearch;
}

// ── Internal helpers ──────────────────────────────────────────────────

function addUserMessage(content: string, attachments: Attachment[]) {
  app.messages.push({
    id:        crypto.randomUUID(),
    role:      'user',
    content,
    timestamp: now(),
    // attachments cast — caller is responsible for shape
    attachments: attachments.length ? attachments : undefined,
  } satisfies ChatMessage);
}

function addAssistantMessage(): ChatMessage {
  const message: ChatMessage = {
    id: crypto.randomUUID(),
    role: 'assistant',
    content: '',
    timestamp: now(),
  };
  if (_generatingSessionId === ws.builderSessionId) {
    ws.builderMessages.push(message);
  } else {
    app.messages.push(message);
  }
  return message;
}

function ensureAssistantStreamMessage(): ChatMessage {
  const targetMessages = _generatingSessionId === ws.builderSessionId ? ws.builderMessages : app.messages;
  let message = targetMessages.at(-1);
  if (!message || message.role !== 'assistant' || message.done || _needsAssistantRollover) {
    message = addAssistantMessage();
    _needsAssistantRollover = false;
  }
  return message;
}

function finalizeConversationSession(): void {
  updateActiveChatSession();
}

async function sendDirectChatMessage(content: string, attachments: Attachment[]): Promise<void> {
  const baseUrl = directBaseUrl();
  const model = conn.config.model?.trim();
  const apiKey = conn.config.apiKey?.trim();

  addUserMessage(content, attachments);
  updateActiveChatSession();

  const assistant = addAssistantMessage();
  app.isGenerating = true;

  if (!baseUrl || !model) {
    assistant.content = 'Configura endpoint y modelo para usar el modo directo.';
    assistant.done = true;
    app.isGenerating = false;
    finalizeConversationSession();
    return;
  }

  const history = app.messages
    .filter((message) => message.role === 'user' || message.role === 'assistant');
  const historyWindow = windowedHistory(history, assistant.id);
  const systemPrompt = buildPromptProfile({
    assistantName: 'Blazer',
    surface: 'web',
    workload: app.mode === 'coder' ? 'autonomous' : 'chat',
    executionMode: 'direct',
  });

  if (attachments.length > 0) {
    assistant.thinkingContent = 'Adjuntos visibles en UI, pero el modo directo web todavia no los envia al provider.';
    assistant.isThinking = true;
  }

  try {
    const headers: HeadersInit = {
      'content-type': 'application/json',
    };
    if (apiKey) {
      headers.authorization = `Bearer ${apiKey}`;
    }

    const response = await fetch(openAiCompatUrl(baseUrl, '/chat/completions'), {
      method: 'POST',
      headers,
      body: JSON.stringify({
        model,
        stream: true,
        messages: [{ role: 'system', content: systemPrompt }, ...historyWindow],
      }),
    });

    if (!response.ok) {
      const body = await response.text();
      throw new Error(body || `HTTP ${response.status}`);
    }

    const reader = response.body?.getReader();
    if (!reader) throw new Error('Streaming no disponible en esta respuesta');

    const decoder = new TextDecoder();
    let buffer = '';

    while (true) {
      const { value, done } = await reader.read();
      buffer += decoder.decode(value ?? new Uint8Array(), { stream: !done });

      let newlineIndex = buffer.indexOf('\n');
      while (newlineIndex !== -1) {
        const line = buffer.slice(0, newlineIndex).trim();
        buffer = buffer.slice(newlineIndex + 1);

        if (line.startsWith('data:')) {
          const payload = line.slice(5).trim();
          if (payload === '[DONE]') {
            buffer = '';
            break;
          }
          if (payload) {
            try {
              const parsed = JSON.parse(payload) as {
                choices?: Array<{
                  delta?: { content?: string };
                  message?: { content?: string };
                }>;
              };
              const chunk = parsed.choices?.[0]?.delta?.content ?? parsed.choices?.[0]?.message?.content ?? '';
              if (chunk) assistant.content += chunk;
            } catch {
              // Ignore keep-alive lines or provider-specific envelopes.
            }
          }
        }

        newlineIndex = buffer.indexOf('\n');
      }

      if (done) break;
    }

    assistant.done = true;
  } catch (error) {
    const message = (error as Error).message || 'No se pudo completar la llamada directa.';
    assistant.content = assistant.content
      ? `${assistant.content}\n\n[Direct mode error] ${message}`
      : `[Direct mode error] ${message}`;
    assistant.done = true;
  } finally {
    app.isGenerating = false;
    finalizeConversationSession();
    void maybeGenerateSessionMetadata(app.activeChatId);
  }
}

function handleMessage(msg: Record<string, unknown>): void {
  // run.* rides this same authenticated socket rather than one of its own.
  // Peeled off first and returned on: these frames carry no session_id, so the
  // foreground/background routing below would treat them as another chat's.
  const runEvent = parseRunEvent(msg);
  if (runEvent) {
    codeRunner.handleRunEvent(runEvent);
    return;
  }

  const msgSessionId = msg.session_id as string | undefined;
  const isBuilderSession = msgSessionId && msgSessionId === ws.builderSessionId;
  // A message is "foreground" if it belongs to the chat the user is currently
  // viewing OR the session we're actively generating in this tab. The second
  // condition is critical for incognito/ephemeral chats: those sessions are not
  // persisted to the sidebar, so app.activeChatId can momentarily diverge from
  // the session id the server stamps on chunks — without this, streamed content
  // would silently route to an invisible background buffer (thinking shows, the
  // answer never does). _generatingSessionId is the source of truth mid-stream.
  const isForegroundSession =
    isBuilderSession
    || !msgSessionId
    || msgSessionId === app.activeChatId
    || (msgSessionId === _generatingSessionId && !app.activeChatId);
  const isActiveSession = isForegroundSession;

  // A run outlives the tab that started it: reload the page mid-answer and the
  // server keeps working while this tab comes back believing nothing is
  // happening — no spinner, no stop button, and the composer offering to send
  // a second message into a turn already in progress.
  //
  // Live traffic for the open session is the proof. If the server is streaming
  // to us, we are generating, whoever asked for it.
  // Deliberately stricter than `isForegroundSession`: only traffic for the chat
  // the user has actually OPEN counts. The looser test also matches a message
  // with no session id, and a still-running session while `activeChatId` is
  // null — which is exactly the state a brand-new empty chat is in. Adopting
  // "generating" there made the composer believe a fresh chat was busy and hid
  // the temporary-session button, which only shows on an idle empty chat.
  if (
    msgSessionId
    && msgSessionId === app.activeChatId
    && !isBuilderSession
    && !app.isGenerating
    && ['chunk', 'thinking', 'tool_request'].includes(msg.type as string)
  ) {
    app.isGenerating = true;
    _generatingSessionId = msgSessionId;
  }

  switch (msg.type as string) {

    case 'chunk': {
      if (!isForegroundSession && msgSessionId) {
        const buf = (app.chatMessages[msgSessionId] ??= []);
        const last = buf.at(-1);
        if (last?.role === 'assistant' && !last.done) {
          last.content = (last.content ?? '') + (msg.content as string);
        } else {
          buf.push({
            id: crypto.randomUUID(),
            role: 'assistant',
            content: msg.content as string,
            timestamp: new Date().toISOString(),
            done: false,
          } as any);
        }
        app.generatingSessions.add(msgSessionId);
        break;
      }
      // Buffer chunk for batched flush via requestAnimationFrame
      _chunkBuf += (msg.content as string);
      scheduleStreamFlush();
      break;
    }

    case 'thinking': {
      if (!isActiveSession) break;
      // Buffer thinking content for batched flush
      _thinkBuf += (msg.content as string);
      scheduleStreamFlush();
      break;
    }

    case 'tool_request': {
      if (!isActiveSession) break;

      if (isBuilderSession) {
        let last = ws.builderMessages.at(-1);
        const shouldSplitAssistant =
          !last
          || last.role !== 'assistant'
          || Boolean((last.content ?? '').trim().length)
          || Boolean((last.thinkingContent ?? '').trim().length);
        
        if (shouldSplitAssistant && last) {
          last.done = true;
        }
        if (shouldSplitAssistant || !last) {
          last = addAssistantMessage();
        }
        (last.toolCalls ??= []).push({
          id:                msg.id as string,
          name:              msg.name as string,
          args:              JSON.stringify(msg.args),
          status:            'running',
          requires_approval: false,
        });
        
        if (msg.name === 'update_agent_draft') {
          const args = msg.args as any;
          const applied = args ? (ws.onUpdateAgentDraft?.(args) ?? false) : false;
          // An empty/unrecognized call must FAIL loudly: answering success to
          // `{}` taught the model nothing and it looped re-calling the tool
          // every ~2s (live finding 2026-07-08, aura logs: 4× keys=[]).
          sendSocketMessage({
            type: 'tool_result',
            id: msg.id,
            output: applied
              ? 'Agent draft updated.'
              : 'No recognized fields — nothing was updated. Pass at least one of: name, description, instructions, recommended_model, tools_blocked, conversation_starters, knowledge. Send the ACTUAL values in this same call.',
            is_error: !applied,
            approval_origin: 'builder',
            session_id: msgSessionId ?? ws.builderSessionId ?? '',
          });
        }
        last.done = true;
        _inThinking = false;
        _needsAssistantRollover = true;
        break;
      }

      // Canvas tool: open/update the canvas panel
      const isCanvasTool = msg.name === 'canvas' || msg.name === 'canvas_edit';
      if (isCanvasTool) {
        const canvas = ensureCanvasState();
        const args = (msg.args ?? {}) as Record<string, string | undefined>;
        if (msg.name === 'canvas_edit') {
          const type = normalizeCanvasType(args.type);
          const title = args.title?.trim() || canvas.canvases.find(c => c.id === canvas.activeCanvasId)?.title || 'Canvas';
          const target = findCanvasByIdentity(canvas, title, type)
            ?? canvas.canvases.find(c => c.id === canvas.activeCanvasId);
          if (target) {
            canvas.activeCanvasId = target.id;
            // Every other path that streams into the canvas checks this first;
            // this one did not, so closing the panel while the model was still
            // editing reopened it on the very next edit. From the outside that
            // reads as a close button that does not work.
            if (!canvas.userClosed) {
              canvas.active = true;
            }
            canvas.viewMode = 'code';
          }
        } else if (args.action === 'open' || args.action === 'update' || !args.action) {
          const target = upsertCanvas(
            canvas,
            {
              title: args.title,
              type: args.type,
              language: args.language,
              content: args.content ?? '',
            },
            { clearGenerated: true },
          );
          canvas.viewMode = target.content && target.type !== 'code' ? 'preview' : 'code';
        } else if (args.action === 'close') {
          // Don't clear content — keep last canvas for reopening
          canvas.active = false;
        }
        // Still record the tool call in messages for history
      }

      let last = app.messages.at(-1);
      const shouldSplitAssistant =
        !last
        || last.role !== 'assistant'
        || Boolean((last.content ?? '').trim().length)
        || Boolean((last.thinkingContent ?? '').trim().length);
      
      if (shouldSplitAssistant && last) {
        last.done = true;
      }
      if (shouldSplitAssistant || !last) {
        last = addAssistantMessage();
      }
      (last.toolCalls ??= []).push({
        id:                msg.id as string,
        name:              msg.name as string,
        args:              JSON.stringify(msg.args),
        status:            'running',
        requires_approval: isCanvasTool ? false : ((msg.requires_approval as boolean) ?? false),
        risk_warning:      (msg.riskWarning as string) ?? undefined,
      });
      if (isCanvasTool && msg.requires_approval) {
        approveTool(msg.id as string);
      }
      last.done = true;
      _inThinking = false;
      _needsAssistantRollover = true;
      break;
    }

    case 'tool_result': {
      if (!isActiveSession) break;
      const targetMessages = isBuilderSession ? ws.builderMessages : app.messages;
      const targetMessage = [...targetMessages]
        .reverse()
        .find((entry) => entry.role === 'assistant' && entry.toolCalls?.some(t => t.id === (msg.id as string)));
      const tc = targetMessage?.toolCalls?.find(t => t.id === (msg.id as string));
      if (tc) {
        tc.status = msg.error ? 'error' : 'done';
        if (msg.output) tc.output = msg.output as string;
      }
      // Land the artifact on the message carrying the artifact_publish call
      // right away, so cutting the turn still leaves the download reachable,
      // and remember it so `done` can move it to the turn's final message.
      if (tc?.name === 'artifact_publish' && !msg.error && targetMessage) {
        const artifact = parsePublishedArtifact(msg.output as string | undefined);
        if (artifact) {
          targetMessage.attachments = [...(targetMessage.attachments ?? []), artifact];
          _pendingArtifacts.push(artifact);
        }
      }
      break;
    }

    case 'done': {
      // Flush any remaining buffered content before marking stream complete
      flushStreamNow();
      if (msgSessionId) {
        app.generatingSessions.delete(msgSessionId);
        // Defensive: if a compaction started but never reported completion
        // (e.g. it failed), clear the affordance when the turn ends.
        app.compactingSessions.delete(msgSessionId);
      }
      if (!isActiveSession) break;
      if (isBuilderSession) {
        const last = ws.builderMessages.at(-1);
        if (last?.role === 'assistant') last.done = true;
        ws.builderGenerating = false;
      } else {
        const last = app.messages.at(-1);
        if (last?.role === 'assistant') last.done = true;
        // The turn closed cleanly, so its artifacts belong on the final answer
        // rather than on the tool call that produced them. Only move them when
        // that final message is a different one — on a cut turn there is no
        // later message and they stay where they landed.
        if (_pendingArtifacts.length && last?.role === 'assistant') {
          const ids = new Set(_pendingArtifacts.map((a) => a.id));
          for (const message of app.messages) {
            if (message !== last && message.attachments?.length) {
              message.attachments = message.attachments.filter((a) => !ids.has(a.id));
            }
          }
          const already = new Set((last.attachments ?? []).map((a) => a.id));
          last.attachments = [
            ...(last.attachments ?? []),
            ..._pendingArtifacts.filter((a) => !already.has(a.id)),
          ];
        }
        _pendingArtifacts = [];
        app.isGenerating = false;
        // Auto-render: switch a non-code canvas to its rendered preview as soon as
        // generation finishes, rather than waiting for the session-naming reload
        // (SessionUpdated -> requestLoadSession), which can lag several seconds
        // while the server generates the title. Read app.canvas directly (do not
        // call ensureCanvasState) so we never create an empty canvas here.
        {
          const canvas = app.canvas;
          if (canvas?.active && canvas.activeCanvasId) {
            const active = canvas.canvases.find((c) => c.id === canvas.activeCanvasId);
            if (active && active.content && normalizeCanvasType(active.type) !== 'code') {
              canvas.viewMode = 'preview';
            }
          }
        }
        updateActiveChatSession();
        void maybeGenerateSessionMetadata(app.activeChatId);
        refreshProjectsForSessionHierarchy();
      }
      break;
    }

    case 'session_list': {
      const sessions = Array.isArray(msg.sessions)
        ? (msg.sessions as WireSession[]).map(mapWireSession)
        : [];
      replaceChatSessions(sessions);
      if (
        _pendingInitialSessionLoad
        && app.activeChatId
        && sessions.some((session) => session.id === app.activeChatId)
      ) {
        requestLoadSession(app.activeChatId);
      }
      _pendingInitialSessionLoad = false;
      break;
    }

    case 'session_loaded': {
      const session = msg.session as WireSession | undefined;
      const messages = Array.isArray(msg.messages) ? msg.messages as WireChatMessage[] : [];
      if (!session) break;
      hydrateServerChatSession(mapWireSession(session), mapWireMessages(messages));
      break;
    }

    case 'session_created': {
      const session = msg.session as WireSession | undefined;
      if (!session) break;
      if (session.ephemeral) break;
      replaceChatSessions([
        mapWireSession(session),
        ...app.chatSessions.filter((entry) => entry.id !== session.id),
      ]);
      refreshProjectsForSessionHierarchy();
      break;
    }

    case 'session_updated': {
      const session = msg.session as WireSession | undefined;
      if (!session) break;
      if (session.ephemeral) break;
      const mapped = mapWireSession(session);
      setChatSessionMetadata(session.id, {
        title: mapped.title,
        preview: mapped.preview,
        ephemeral: mapped.ephemeral,
        projectSlug: mapped.projectSlug,
      });
      // Refresh the open session only when it is idle. Reloading mid-stream
      // would replace app.messages with the server snapshot and wipe the
      // in-progress streamed answer (it reappears only after switching away
      // and back). The title/metadata update above is enough while generating.
      if (session.id === app.activeChatId && !app.isGenerating) {
        requestLoadSession(session.id);
      }
      refreshProjectsForSessionHierarchy();
      break;
    }

    case 'skill_notice': {
      const sid = msgSessionId;
      if (!sid) break;
      const buf = (app.chatMessages[sid] ??= []);
      buf.push({
        id: crypto.randomUUID(),
        role: 'assistant',
        content: msg.text as string,
        timestamp: new Date().toISOString(),
        done: true,
        kind: 'skill_notice',
      } as any);
      break;
    }

    case 'research_card': {
      // Deep Research card event (spec §B5): plan gate / running / done.
      // Only the ACTIVE session's card drives the UI; others are dropped
      // (one run per session, and the card is transient).
      const sid = msgSessionId;
      if (!sid || sid !== app.activeChatId) break;
      const rawState = String(msg.state ?? 'running');
      const card: ResearchCardData = {
        session_id: sid,
        state: (rawState === 'plan' || rawState === 'done' ? rawState : 'running') as ResearchCardData['state'],
        canvasRef: String(msg.canvasRef ?? ''),
        planSummary: (msg.planSummary as string | null) ?? null,
        askId: (msg.askId as string | null) ?? null,
        reportTitle: (msg.reportTitle as string | null) ?? null,
        takeaway: (msg.takeaway as string | null) ?? null,
        phases: Array.isArray(msg.phases)
          ? (msg.phases as any[]).map((p) => ({
              icon: String(p.icon ?? '•'),
              label: String(p.label ?? ''),
              summary: String(p.summary ?? ''),
              elapsedS: Number(p.elapsedS ?? 0),
              status: (p.status === 'active' ? 'active' : 'done') as 'active' | 'done',
            }))
          : [],
        stats: {
          toolCalls: Number((msg.stats as Record<string, unknown> | undefined)?.toolCalls ?? 0),
          budget: Number((msg.stats as Record<string, unknown> | undefined)?.budget ?? 0),
          sources: Number((msg.stats as Record<string, unknown> | undefined)?.sources ?? 0),
        },
        steps: Array.isArray(msg.steps)
          ? (msg.steps as any[])
              .map((s) => ({ text: String(s.text ?? ''), done: Boolean(s.done) }))
              .filter((s) => s.text.length > 0)
          : [],
        sources: Array.isArray(msg.sources)
          ? (msg.sources as any[]).map((s) => ({
              n: Number(s.n ?? 0),
              url: String(s.url ?? ''),
              title: (s.title as string | null) ?? null,
            }))
          : [],
        reportMarkdown: (msg.reportMarkdown as string | null) ?? null,
        planMarkdown: (msg.planMarkdown as string | null) ?? null,
      };
      app.researchCard = card;
      if (card.state !== 'done') {
        // Keep the run's reserved canvas document streaming the timeline.
        syncResearchCanvas(card);
        break;
      }

      // The server persists the report's `kind`, but it only rides the wire on
      // `session_loaded` — live, the turn arrived as chunks and the message
      // this client assembled carries no kind at all. The done card is sent
      // AFTER `done` (main.rs orders it that way so report.md is on disk
      // first), so the turn's last assistant message is already complete and
      // IS the report. Mark it here, or the chat prints the whole thing until
      // the next reload.
      const lastMessage = app.messages.at(-1);
      if (lastMessage?.role === 'assistant') lastMessage.kind = 'research_report';

      // The report has a home now, so take the user to it. Unless they closed
      // the canvas during the run — reopening it in their face is rude.
      if (ensureCanvasState().userClosed) syncResearchCanvas(card);
      else openResearchCanvas(card);

      // The run is over — the pending "Investigando…" affordance is too.
      ws.pendingDeepResearch = false;
      break;
    }

    case 'permission_mode_changed': {
      // switch_mode tool flipped the session's permission mode — surface it as
      // an info bubble (same rendering as skill notices).
      const sid = msgSessionId;
      if (!sid) break;
      const mode = String(msg.mode ?? '').trim();
      if (!mode) break;
      const buf = (app.chatMessages[sid] ??= []);
      buf.push({
        id: crypto.randomUUID(),
        role: 'assistant',
        content: `${copyFor(app.locale).modeChangedTo} ${mode}`,
        timestamp: new Date().toISOString(),
        done: true,
        kind: 'skill_notice',
      } as any);
      break;
    }

    case 'compacting': {
      // Auto-compaction started — flag the session so the chat shows a
      // transient "compacting to keep chatting…" affordance.
      if (msgSessionId) app.compactingSessions.add(msgSessionId);
      break;
    }

    case 'compacted': {
      // Auto-compaction finished — clear the affordance and drop a distinct
      // (non-bubble) "session compacted" marker into the transcript.
      // If the server switched to a new child session, follow it.
      const newSid = typeof msg.new_session_id === 'string' ? msg.new_session_id : undefined;
      if (msgSessionId) {
        app.compactingSessions.delete(msgSessionId);
        const marker = {
          id: crypto.randomUUID(),
          role: 'assistant',
          content: copyFor(app.locale).sessionCompacted,
          timestamp: new Date().toISOString(),
          done: true,
          kind: 'compaction',
        };
        // The foreground session renders from app.messages (a working copy that
        // is only synced back to chatMessages on save), so push there when it's
        // active; background sessions read straight from chatMessages.
        if (isForegroundSession) {
          app.messages.push(marker as any);
        } else {
          (app.chatMessages[msgSessionId] ??= []).push(marker as any);
        }
        // Switch active chat to the new child session if provided.
        if (newSid && newSid !== msgSessionId) {
          app.activeChatId = newSid;
        }
      }
      break;
    }

    case 'session_deleted': {
      if (typeof msg.id === 'string') {
        removeChatSession(msg.id);
        refreshProjectsForSessionHierarchy();
      }
      break;
    }

    case 'session_moved_to_project': {
      if (typeof msg.id === 'string') {
        const session = app.chatSessions.find((s) => s.id === msg.id);
        if (session) {
          session.projectSlug = typeof msg.project_slug === 'string' ? msg.project_slug : undefined;
        }
        refreshProjectsForSessionHierarchy();
      }
      break;
    }

    case 'error': {
      flushStreamNow();
      if (msgSessionId) {
        app.generatingSessions.delete(msgSessionId);
        app.compactingSessions.delete(msgSessionId);
      }
      if (!isActiveSession) break;
      if (isBuilderSession) {
        ws.builderGenerating = false;
        const errText = (msg.message as string) || copyFor(app.locale).modelReturnedError;
        const last = ws.builderMessages.at(-1);
        if (last?.role === 'assistant' && !(last.content ?? '').trim() && !(last.thinkingContent ?? '').trim()) {
          last.errorText = errText;
          last.done = true;
        } else {
          ws.builderMessages.push({
            id: crypto.randomUUID(),
            role: 'assistant',
            content: '',
            timestamp: now(),
            done: true,
            errorText: errText,
          } as ChatMessage);
        }
      } else {
        app.isGenerating = false;
        // Surface the raw error to the user instead of silently stopping.
        // Upstream provider failures (e.g. a 451 cross-border block) arrive here.
        const errText = (msg.message as string) || copyFor(app.locale).modelReturnedError;
        const last = app.messages.at(-1);
        if (last?.role === 'assistant' && !(last.content ?? '').trim() && !(last.thinkingContent ?? '').trim()) {
          last.errorText = errText;
          last.done = true;
        } else {
          app.messages.push({
            id: crypto.randomUUID(),
            role: 'assistant',
            content: '',
            timestamp: now(),
            done: true,
            errorText: errText,
          } as ChatMessage);
        }
        updateActiveChatSession();
      }
      break;
    }

    // --- Mid-session injection ---
    case 'user_message_injected': {
       // Optionally show a confirmation in the message list
       const last = app.messages.at(-1);
       if (last && last.role === 'assistant') {
          // Just a small visual hint or nothing, since agent will response to it.
       }
       break;
    }

    // --- Coder Job ---
    case 'coder_job_started': {
      const form = app.pendingCoderForm;
      const job: import('$lib/types').CoderJob = {
        id: msg.job_id as string,
        session_id: msg.session_id as string,
        agent_branch: msg.branch as string,
        repo: form?.repo ?? '',
        base_branch: form?.base_branch ?? '',
        task: form?.prompt ?? '',
        provider_id: form?.provider_id,
        model: form?.model,
        status: 'cloning',
        created_at: new Date().toISOString(),
        agentMessages: [],
      };
      app.pendingCoderForm = null;
      app.coderJobs = [job, ...app.coderJobs];
      app.activeJobId = job.id;
      app.coderState = 'running';
      break;
    }
    case 'coder_job_progress': {
      const job = app.coderJobs.find(j => j.id === (msg.job_id as string));
      if (job) {
        const text = msg.message as string;
        // Each message is now a WHOLE unit from the server: a text block, a
        // <think>…</think> reasoning block, or a [tool:name] marker. Keep tool
        // markers (the AgentLog renders them as tool-call chips) so the user can
        // actually watch what the agent does.
        if (text) {
          job.agentMessages = [...job.agentMessages, text];
          // `[ask:…]` = the agent asked a question and is now blocked. Flip the
          // input into "answer" mode so the next submit goes back as the answer.
          if (text.startsWith('[ask:') && text.endsWith(']')) {
            job.pendingQuestion = text.slice(5, -1);
          }
        }
        if (job.status === 'cloning') job.status = 'running';
      }
      break;
    }
    case 'coder_job_done': {
      const job = app.coderJobs.find(j => j.id === (msg.job_id as string));
      if (job) {
        job.status = { type: 'done', pr_url: msg.pr_url as string | undefined };
        job.pr_url = msg.pr_url as string | undefined;
        job.pendingQuestion = null;
      }
      if (app.activeJobId === (msg.job_id as string)) app.coderState = 'idle';
      break;
    }
    case 'coder_job_error': {
      const job = app.coderJobs.find(j => j.id === (msg.job_id as string));
      if (job) {
        job.status = { type: 'error', message: msg.message as string };
        job.pendingQuestion = null;
      }
      if (app.activeJobId === (msg.job_id as string)) app.coderState = 'idle';
      break;
    }

    // --- GitHub ---
    case 'github_device_code': {
       app.githubDeviceCode = {
          user_code: msg.user_code as string,
          verification_uri: msg.verification_uri as string,
          expires_in: msg.expires_in as number,
       };
       break;
    }
    case 'github_authed': {
       app.githubDeviceCode = null;
       fetchGithubAccounts();
       break;
    }
    case 'github_auth_failed': {
      console.warn('[blazer:ws] github_auth_failed:', msg);
      app.githubDeviceCode = null;
      app.githubAuthError = msg.reason as string;
      break;
    }
    case 'github_account_list': {
       app.githubAccounts = msg.accounts as any[];
       break;
    }
    case 'repo_list': {
       app.githubRepos = msg.repos as string[];
       break;
    }
  }
}

// ── Streaming chunk buffer ────────────────────────────────────────────
// Batches rapid token deltas via requestAnimationFrame so the UI thread
// isn't saturated on every individual chunk. Both chunk and thinking
// content accumulate here and flush together in a single frame callback.

let _chunkBuf = '';
let _thinkBuf = '';
let _flushHandle: number | null = null;

/// Immediately flush any buffered streaming content without waiting for
/// the next animation frame. Called on done/error so no content is lost.
function flushStreamNow(): void {
  if (_flushHandle !== null) {
    cancelAnimationFrame(_flushHandle);
    _flushHandle = null;
  }
  if (_thinkBuf) {
    const content = _thinkBuf;
    _thinkBuf = '';
    const last = ensureAssistantStreamMessage();
    last.isThinking = true;
    last.thinkingContent = (last.thinkingContent ?? '') + content;
    _hadThinkingInTurn = true;
  }
  if (_chunkBuf) {
    const content = _chunkBuf;
    _chunkBuf = '';
    // Mark thinking as done the first time normal content arrives after thinking
    if (_hadThinkingInTurn) {
      const last = ensureAssistantStreamMessage();
      last.isThinkingDone = true;
    }
    routeChunk(content);
  }
}

function scheduleStreamFlush(): void {
  if (_flushHandle === null) {
    _flushHandle = requestAnimationFrame(() => {
      _flushHandle = null;
      // Flush thinking content
      if (_thinkBuf) {
        const content = _thinkBuf;
        _thinkBuf = '';
        const last = ensureAssistantStreamMessage();
        last.isThinking = true;
        last.thinkingContent = (last.thinkingContent ?? '') + content;
        _hadThinkingInTurn = true;
      }
      // Flush chunk content through the <think> tag parser
      if (_chunkBuf) {
        const content = _chunkBuf;
        _chunkBuf = '';
        // Mark thinking as done the first time normal content arrives after thinking
        if (_hadThinkingInTurn) {
          const last = ensureAssistantStreamMessage();
          last.isThinkingDone = true;
        }
        routeChunk(content);
      }
    });
  }
}

// ── <think> tag stream parser ──────────────────────────────────────────
// Routes raw chunk text to msg.content or msg.thinkingContent based on
// whether we're currently inside a <think>…</think> block. The actual splitting
// lives in the pure `splitThinkingChunk` helper (see $lib/thinkStream) so it can
// be unit-tested without the Svelte runtime.

function routeChunk(raw: string): void {
  // Drop chunks only if the user EXPLICITLY switched to a different (non-null)
  // chat during generation. A null activeChatId means we're still on the
  // generating session (e.g. incognito chats that aren't tracked in the sidebar),
  // so we must NOT drop — otherwise the streamed answer silently disappears.
  if (_generatingSessionId && _generatingSessionId !== ws.builderSessionId && app.activeChatId && _generatingSessionId !== app.activeChatId) return;

  if (_generatingSessionId !== ws.builderSessionId) {
    // Canvas parser: extract canvas blocks, return chat content
    const chatContent = _canvasParser.feed(raw);
    if (_canvasParser.inCanvas || _canvasParser.hasCanvasContent) {
      const canvas = ensureCanvasState();
      const cs = _canvasParser.state;
      if (!canvas.userClosed) {
        canvas.active = cs.active || canvas.active;
      }

      const title = cs.title || 'Canvas';
      const type = normalizeCanvasType(cs.type);
      let target = findCanvasByIdentity(canvas, title, type)
        ?? (cs.title ? undefined : canvas.canvases.find(c => c.id === canvas.activeCanvasId));
      if (!target && cs.active) {
        target = upsertCanvas(canvas, {
          title,
          type,
          language: cs.language,
          content: '',
        }, { clearGenerated: true });
        if (!canvas.userClosed) {
          canvas.viewMode = 'code';
        }
      } else if (target) {
        canvas.activeCanvasId = target.id;
      }

      if (target) {
        const previousGenerated = _canvasGeneratedContent.get(target.id) ?? '';
        const nextGenerated = cs.content;
        if (previousGenerated === '' || target.content === previousGenerated) {
          target.content = nextGenerated;
        } else if (nextGenerated.startsWith(previousGenerated)) {
          target.content += nextGenerated.slice(previousGenerated.length);
        } else {
          target.content = nextGenerated;
        }
        _canvasGeneratedContent.set(target.id, nextGenerated);
        if (cs.title) target.title = title;
        if (cs.type) target.type = type;
        if (cs.language) target.language = cs.language;
      }
    }

    for (const edit of _canvasParser.consumeCompletedEdits()) {
      applyCanvasEdit(edit);
    }

    for (const completed of _canvasParser.consumeCompletedCanvases()) {
      flagLeakedPatchSyntaxInCanvas(completed);
    }
  }

  // Ensure there's an open assistant message to write into
  let msg = ensureAssistantStreamMessage();

  // Split this chunk into visible/thinking parts using per-message signals so a
  // literal <think> in the answer isn't mistaken for a real reasoning delimiter,
  // and so leading thinking still works for a fresh message after a tool call.
  const split = splitThinkingChunk(raw, {
    inThinking: _inThinking,
    tagBuffer: _thinkTagBuffer,
    // "answer started" = this message already has non-whitespace visible content.
    answerStarted: (msg.content ?? '').trim().length > 0,
    // "thinking resolved" = a thinking block already closed in this message.
    thinkingResolved: Boolean(msg.isThinkingDone),
  });

  _inThinking = split.inThinking;
  _thinkTagBuffer = split.tagBuffer;

  if (split.thinking.length > 0) {
    msg.isThinking = true;
    _hadThinkingInTurn = true;
    msg.thinkingContent = (msg.thinkingContent ?? '') + split.thinking;
  }

  // A thinking block that closed in this chunk resolves the message: mark done so
  // any later <think> in the same message is treated as literal content.
  if (split.thinkingResolved && !msg.isThinkingDone) msg.isThinkingDone = true;

  if (split.visible.length > 0) {
    let chunk = split.visible;
    if (!msg.content) chunk = chunk.replace(/^\s*\n+/, '');
    // First visible content after a thinking block also resolves it.
    if (_hadThinkingInTurn && !msg.isThinkingDone) msg.isThinkingDone = true;
    msg.content += chunk;
  }
}

// ── Tool approval ──────────────────────────────────────────────────────

function findToolCall(id: string) {
  for (const msg of app.messages) {
    const tc = msg.toolCalls?.find(t => t.id === id);
    if (tc) return tc;
  }
  for (const msg of ws.builderMessages) {
    const tc = msg.toolCalls?.find(t => t.id === id);
    if (tc) return tc;
  }
  return undefined;
}

export function approveTool(id: string): void {
  _socket?.send(JSON.stringify({ type: 'approve_tool_execution', id }));
  // Optimistic: clear requires_approval so buttons disappear immediately
  const tc = findToolCall(id);
  if (tc) tc.requires_approval = false;
}

export function rejectTool(id: string): void {
  _socket?.send(JSON.stringify({ type: 'reject_tool_execution', id }));
  const tc = findToolCall(id);
  if (tc) { tc.status = 'error'; tc.requires_approval = false; }
}

export function sendBuilderChatMessage(content: string, agentDraft: any): void {
  if (!_socket || _socket.readyState !== WebSocket.OPEN || !ws.builderSessionId) {
    return;
  }

  _inThinking = false;
  _hadThinkingInTurn = false;
  _thinkTagBuffer = '';
  _needsAssistantRollover = false;

  ws.builderMessages.push({
    id: crypto.randomUUID(),
    role: 'user',
    content,
    timestamp: now(),
  });

  _generatingSessionId = ws.builderSessionId;
  ws.builderGenerating = true;

  _socket.send(JSON.stringify({
    type: 'message',
    content,
    session_id: ws.builderSessionId,
    surface: 'web',
    workload: 'chat',
    ephemeral: true,
    builder_mode: true,
    agent_draft: agentDraft,
  }));
}

function now(): string {
  return new Date().toLocaleTimeString('es-ES', { hour: '2-digit', minute: '2-digit' });
}
