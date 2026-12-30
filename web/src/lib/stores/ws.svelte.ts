import { parseRunEvent } from '$lib/runnerProtocol';
import { pushToast, toasts } from './toasts.svelte';
import { mcpStatusToast } from './toastMessages';
import { coderJobFromApi } from '$lib/coderJobs';
import { codeRunner } from '$lib/codeRunner.svelte';
import type { Attachment, ChatMessage, CanvasState, ToolCall } from '$lib/types';
import { CanvasParser, patchesFromEdits, type ParsedCanvasEditState, type ParsedCanvasState } from '$lib/canvas-parser';
import {
  app,
  failCoderLaunch,
  fetchCoderJobs,
  fetchGithubAccounts,
  hydrateServerChatSession,
  ensureCanvasState,
  fetchProjects,
  forgetChatTheServerDoesNotList,
  replaceChatSessions,
  removeChatSession,
  setChatSessionMetadata,
  updateActiveChatSession,
  syncResearchCanvas,
  openResearchCanvas,
  setSettleOpenStream,
  settleCoderLaunch,
  openCoderJob,
} from './app.svelte';
import { appendBackgroundDelta, appendBackgroundToolCall, applyStreamCatchup, closeBackgroundReply, discardReplyInFlight, forgetCatchup, rememberCatchup, settleBackgroundToolCall, takeCatchup, type PendingCatchups } from '$lib/streamResume';
import { questionFromWire } from '$lib/askUser';
import { coderLaunchErrorGoesToForm } from '$lib/coderLaunch';
import { pendingQuestionFromProgressLine } from '$lib/chat/coderMessages';
import { serverText } from '$lib/serverText';
import { toolRowStatus } from '$lib/toolRowStatus';
import { enqueue as enqueueMessage, goesToTheServerWhileWorking, takeById, takeAll, mergeForResend, heldByEdit, type InjectionDelivery, type QueuedMessage } from '$lib/messageQueue';
import { guardedChatStream, settleStreamingMessage } from '$lib/streamGuard';
import { conn, directBaseUrl, directStreamLimits, isServerMode as isServerConnectionMode, openAiCompatUrl, serverFetch, serverWebSocketUrl, effectiveServerUrl } from './connection.svelte';
import { buildPromptProfile } from '$lib/promptProfiles';
import { splitThinkingChunk } from '$lib/thinkStream';
import { artifactDisplayName } from '$lib/artifactLinks';
import { maskKeyShapes } from '$lib/configDesigner';
import { coderAnswer, coderResume, coderSteer, coderStop } from '$lib/coderControl';
import { hasSomethingToSend } from '$lib/chat/composerSend';
import { retryPlan, withoutAttachment, type RetryMode } from '$lib/chat/retrySend';
import { turnDidSomething } from '$lib/chat/turnProgress';
import { placeTurnArtifactsAtEnd } from '$lib/chat/reloadedTurns';
import { ReloadGate } from '$lib/chat/reloadGate';
import { StopGuard } from '$lib/chat/stopGuard';

/// Late frames of a turn the person already stopped.
const _stopGuard = new StopGuard();

/// Whether a `session_updated` for the open conversation needs a reload.
const _reloadGate = new ReloadGate();
import { projectSlugFromWorkspace } from '$lib/projectBinding';
import { copyFor } from '$lib/i18n';
import { isPlaceholderSessionTitle } from '$lib/sessionTitle';
import { rememberSessionModelFor, selectedPair } from '$lib/stores/sessionModel.svelte';
import { observeCoderFrame, observeServerFrame } from './notifications.svelte';
import { parseResearchCard } from '$lib/researchCard';
import {
  compactionMarkerFromReport,
  compactionNoticeText,
  type CompactionReport,
} from '$lib/chat/compactionMarker';
import {
  mapWireAttachmentKind,
  mapWireMessages,
  type WireChatMessage,
} from '$lib/chat/wireMessages';
import type { CutMarks } from '$lib/chat/cutMarks';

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
  /// The configuration designer's chat (lote 40): «Añadir con ayuda» in the
  /// settings. Its own session and its own transcript, because an agent draft
  /// and a half-written `providers.json` entry are two different conversations
  /// and mixing them was how the agent panel's messages would have landed in
  /// the wrong place.
  configSessionId: null as string | null,
  configMessages: [] as ChatMessage[],
  configGenerating: false,
  /// The draft the server holds for that session, as `GET …/draft` answers it.
  /// The panel paints the diff from it and refreshes it after every turn.
  configDraft: null as any | null,
  /// The server changed the designer's draft and sent `agent_draft`. The panel
  /// paints its form from it; nothing here patches a draft of its own any more
  /// (DA2): the server owns it, validates it and answers the model.
  onAgentDraft: null as ((draft: any, warnings: string[], source: string) => void) | null,
  /// What the last change complained about, for the panel to show. Empty is the
  /// normal state.
  agentDraftWarnings: [] as string[],
  /// True while the in-flight turn was sent with the Deep Research toggle on.
  /// Drives the "Investigando…" affordance on the pending message (spec §B1).
  pendingDeepResearch: false,
});

let _socket: WebSocket | null = null;
const _labelingSessions = new Set<string>();
let _pendingInitialSessionLoad = false;
/// The conversation this tab was last asked to open. A reload lands on
/// `/chat/<id>` and asks for it before there is a socket to ask on, so the ask
/// is kept: `session_list` opens it once the list is in (lote 157).
let _wantedSessionId: string | null = null;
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
// The canvas a `canvas` call is being previewed into while its arguments
// stream (2026-11-02). Its title may arrive after the content, so the preview
// owns one canvas and the finished call lands on that same one.
let _canvasPreviewTargetId: string | null = null;
// When the agent emits a tool request, the next streamed thinking/content should
// start a fresh assistant message so reasoning after tools doesn't collapse into
// the previous pre-tool block.
let _needsAssistantRollover = false;
/// The bubble the last host notice settled, so a generation that REPLACES the
/// discarded reply empties that one instead of opening a second answer
/// (`new_generation` with `discards_previous`, 06-12).
let _noticeSettledReplyId: string | null = null;
/// The message that started a turn which has not shown anything yet, per
/// session. A frame a person can see clears it; `done` or `error` finding it
/// still there means the message was never answered (lote 147). The value is
/// the user message's id, so the failure lands on their own bubble — the one
/// with the retry — instead of on an empty answer.
const _awaitingFirstAnswer = new Map<string, string>();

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
    canvas_instruction: 'If the user asks to edit or improve an existing canvas by title, use canvas_edit with the changes in `edits` ({search, replace} or {insert_after|insert_before, text}). Use canvas with a different title only for a separate artifact.',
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
    const label = record.label as string | undefined;
    const mimeType = record.mimeType as string | undefined;
    const kind = record.kind as string | undefined;
    const sizeBytes = record.sizeBytes as number | undefined;
    return {
      id,
      name: artifactDisplayName(name, label),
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

/// The two sentences a stored cut turn is worded with here: the transcript
/// keeps them in English because the model reads them back (lote 219).
function cutMarks(): CutMarks {
  const copy = copyFor(app.locale);
  return { provider: copy.turnCutProvider, outputLimit: copy.turnCutOutputLimit };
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
    // The server's own count. "Recientes" uses it to leave out the chats nobody
    // has written in yet (PENDIENTES 21-11), and an unknown count stays listed.
    messageCount: session.message_count,
  };
}

function refreshProjectsForSessionHierarchy(): void {
  if (!isServerConnectionMode(conn.config) || conn.status !== 'connected') return;
  fetchProjects();
}

/** Send a control frame.
 *
 *  `queue: true` marks the frame as something the USER asked for (an answer, an
 *  approval, a steer): those go to the outbox when the socket is down and are
 *  flushed on reconnect. Everything else stays best-effort — replaying a stale
 *  `load_session` or `list_sessions` after a reconnect is noise at best
 *  (`onopen` re-requests both) and wrong at worst. What no frame may do any
 *  more is fail in silence: a closed socket found here is news, so it kicks the
 *  reconnect instead of waiting for the next scheduled attempt. */
export function sendSocketMessage(
  payload: Record<string, unknown>,
  opts: { queue?: boolean; messageId?: string | null } = {},
): void {
  if (opts.queue) {
    const entry: OutboxEntry = {
      payload,
      messageId: opts.messageId ?? null,
      scope: 'control',
      sessionId: null,
      queuedAt: Date.now(),
    };
    if (deliver(entry)) sendHeartbeat();
    else enqueue(entry);
    return;
  }
  if (rawSend(payload)) return;
  console.warn('[blazer:ws] blocked send because WebSocket is not open:', payload.type);
  ensureConnection();
}

export function sendRuntimeContext(content: string): void {
  if (!app.activeChatId || !content.trim()) return;
  // Not queued on purpose: this is ambient state (what the canvas looks like
  // right now), and a snapshot replayed after a reconnect describes a canvas
  // that has moved on.
  sendSocketMessage({
    type: 'runtime_context',
    session_id: app.activeChatId,
    content,
  });
}

// ── Coder job controls (stop / resume / clarify / answer) ──────────────────

/** Hard-stop a running coder job, by job id. Leaves the worktree on the
 *  server as-is. */
export function cancelCoderJob(jobId: string): void {
  sendSocketMessage(coderStop(jobId));
}

/** Continue a stopped coder job: its own branch, its own workspace, its own
 *  conversation (lote 193). Not queued, like the stop: it is a control about a
 *  job that is stopped NOW, and replaying it after a reconnect would be a
 *  resume of a job that may already be running. */
export function resumeCoderJob(jobId: string): void {
  sendSocketMessage(coderResume(jobId));
}

/** Send a clarification/pointer to a running job without stopping it. */
export function steerCoderJob(jobId: string, text: string): void {
  const order = coderSteer(jobId, text);
  if (!order) return;
  // The user typed this — queue it rather than lose it to a dead socket.
  sendSocketMessage(order, { queue: true });
}

/** Answer a question the agent asked (AskUserQuestion). */
/** Save (`accept`) or drop the skill proposed in this session. */
export function answerSkillProposal(sessionId: string, accept: boolean): void {
  const proposal = app.skillProposals[sessionId];
  if (!proposal) return;
  delete app.skillProposals[sessionId];
  sendSocketMessage(
    { type: 'answer_skill_proposal', session_id: sessionId, id: proposal.id, accept, surface: 'web' },
    { queue: true },
  );
}

/** Answer the question the agent asked with ask_user, and take it off screen. */
export function answerAgentQuestion(
  sessionId: string,
  answer: string,
  selected: number[] = [],
): void {
  const question = app.pendingQuestions[sessionId];
  if (!question || !answer.trim()) return;
  delete app.pendingQuestions[sessionId];
  // The rows the person ticked travel with the words: a question of the form
  // (decision 10.3) is recorded with which options were picked.
  sendSocketMessage(
    {
      type: 'answer_user_question',
      session_id: sessionId,
      id: question.id,
      answer: answer.trim(),
      ...(selected.length ? { selected } : {}),
    },
    { queue: true },
  );
}

export function answerCoderQuestion(jobId: string, answer: string): void {
  const order = coderAnswer(jobId, answer);
  if (!order) return;
  sendSocketMessage(order, { queue: true });
  // Answered is not waiting. The server forgets the question too (and so does
  // every other tab); left here, the box would keep saying "answer" and the
  // next thing typed would go out as another answer to nothing.
  const job = app.coderJobs.find(j => j.id === jobId);
  if (job) job.pendingQuestion = null;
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
  // `answeredGates` above already burned this ask, so a dropped frame would
  // leave the run waiting for an answer the user can no longer give: queue it.
  sendSocketMessage({
    type: 'answer_user_question',
    session_id: app.activeChatId ?? '',
    id: card.askId,
    answer: trimmed,
  }, { queue: true });
}

export function requestSessionList(): void {
  sendSocketMessage({ type: 'list_sessions', surface: 'web' });
}

export function requestLoadSession(id: string): void {
  if (!id.trim()) return;
  _wantedSessionId = id;
  if (rawSend({ type: 'load_session', id, surface: 'web' })) return;
  // No socket yet: this is a fresh tab reading its own address, or one that was
  // disconnected. The ask is not lost — `session_list` opens it when the socket
  // comes up — and asking again out loud would only fill the console.
  ensureConnection();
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
    || isPlaceholderSessionTitle(session.title)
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

// ── Socket liveness: heartbeat, reconnect, outbox ─────────────────────────
//
// What this used to be: one WebSocket opened on mount, an `onclose` that just
// nulled the reference, no heartbeat at all, and a `sendChatMessage` that
// answered "socket not open" by painting the user's message into the transcript
// and returning — the comment there even claimed it flagged an error, and it
// flagged nothing. So a proxy/NAT idle timeout killed the connection while the
// user was reading a reply, nobody noticed, and the next message he sent looked
// delivered, produced no answer ever, and was gone after a reload. Three rules
// come out of that, and everything below exists to keep them:
//   1. a dead socket is found by the heartbeat, not by the user at send time;
//   2. an unexpected close reconnects on its own, with backoff;
//   3. content the user authored is NEVER dropped without telling him.

/** The browser cannot send WebSocket ping FRAMES from JS, so liveness rides on
 *  the protocol's own pair — `ClientMessage::Ping` → `ServerMessage::Pong`,
 *  which blazer-server already answers (protocol.rs + handle_client_message).
 *  25s keeps traffic under the usual 30/60s idle reap of proxies and NAT
 *  tables, which is the timeout that was killing us. */
const HEARTBEAT_MS = 25_000;
/** A ping with no answer inside this window means the socket is half-open: OPEN
 *  as far as readyState knows, dead on the wire. The classic case is a phone
 *  that slept and woke up behind a new NAT mapping. */
const PONG_TIMEOUT_MS = 10_000;
const RECONNECT_MIN_MS = 500;
const RECONNECT_MAX_MS = 15_000;
/** How long a queued frame may wait for a socket before we stop hoping and mark
 *  its bubble failed. Long enough for any normal reconnect, short enough that
 *  the user is not left watching the dots forever. */
const OUTBOX_TTL_MS = 30_000;

type OutboxScope = 'chat' | 'builder' | 'config' | 'control';

type OutboxEntry = {
  /** The frame to put on the wire, already built. */
  payload: Record<string, unknown>;
  /** Id of the optimistic bubble this frame belongs to, so the bubble can be
   *  marked failed if the frame never goes out. null for control frames. */
  messageId: string | null;
  scope: OutboxScope;
  /** Session the bubble lives in. null is legal: a brand-new chat has no id
   *  until the server gives it one. */
  sessionId: string | null;
  /** True when this frame is the one that turned the generating flag on, so
   *  only it turns it back off if delivery fails. An injection into a turn that
   *  is genuinely running must not clear it. */
  ownsGenerating?: boolean;
  queuedAt: number;
};

/** Frames that could not be sent yet, in order. */
let _outbox: OutboxEntry[] = [];
/** Frames already written to the socket but not yet proven to have ARRIVED.
 *  `send()` on a half-open socket succeeds locally and the bytes evaporate into
 *  a NAT table that forgot us — "it went out" is not "it got there". The proof
 *  is a pong for a ping sent AFTER the frame: TCP is ordered, so if the ping
 *  made it, the frame ahead of it did too. Until that proof arrives the entry
 *  stays here, and it goes back on the outbox if the socket turns out dead.
 *  This is at-least-once: if the pong is lost but the frame did arrive, the
 *  message is delivered twice. A visible duplicate beats an invisible loss, and
 *  since a ping follows every user frame the window is one round trip. */
let _unacked: Array<OutboxEntry & { sentAt: number }> = [];
/** When the oldest still-unanswered ping went out. A pong confirms everything
 *  written before this instant, and nothing written after it. */
let _pingSentAt = 0;
let _outboxTimer: ReturnType<typeof setTimeout> | null = null;
/** True only while the user asked to be disconnected. It is the one thing that
 *  stops the reconnect ladder — `disconnectWs` owns it. */
let _userDisconnected = false;
let _reconnectAttempts = 0;
let _reconnectTimer: ReturnType<typeof setTimeout> | null = null;
let _heartbeatTimer: ReturnType<typeof setInterval> | null = null;
let _pongTimer: ReturnType<typeof setTimeout> | null = null;
let _lifecycleBound = false;

function socketIsOpen(): boolean {
  return _socket?.readyState === WebSocket.OPEN;
}

/** The one place that writes to the socket. Returns false instead of throwing:
 *  `send()` raises on a CONNECTING socket, and an exception escaping into a
 *  click handler is exactly what "nothing happened" looks like from outside. */
function rawSend(payload: Record<string, unknown>): boolean {
  if (!socketIsOpen()) return false;
  try {
    _socket!.send(JSON.stringify(payload));
    return true;
  } catch (error) {
    console.warn('[blazer:ws] send failed', error);
    return false;
  }
}

function undeliveredNotice(reason: 'dropped' | 'cancelled'): string {
  if (app.locale === 'en') {
    return reason === 'cancelled'
      ? 'Cancelled before it reached the server — never sent.'
      : 'Could not be delivered: the connection to the server dropped. Send it again.';
  }
  return reason === 'cancelled'
    ? 'Cancelado antes de llegar al servidor: no se envió.'
    : 'No se pudo entregar: se perdió la conexión con el servidor. Vuelve a enviarlo.';
}

/** Stamp the visible failure on the bubble. `errorText` is what MessageList
 *  already renders as a red error block, on user rows too — so the transcript
 *  can say "this never left" without any component change. */
function markMessageFailed(messageId: string | null, reason: 'dropped' | 'cancelled'): void {
  if (!messageId) return;
  // The frame never left, so there is no turn to await: a later `done` must not
  // overwrite this sentence with "the turn never started".
  for (const [session, id] of _awaitingFirstAnswer) {
    if (id === messageId) _awaitingFirstAnswer.delete(session);
  }
  const notice = undeliveredNotice(reason);
  // app.messages and app.chatMessages[id] hold separate clones of the same
  // message; both have to learn about it or a chat switch would hide the mark.
  const buckets: ChatMessage[][] = [
    app.messages,
    ws.builderMessages,
    ws.configMessages,
    ...Object.values(app.chatMessages),
  ];
  for (const bucket of buckets) {
    const found = bucket.find((entry) => entry.id === messageId);
    if (found) {
      found.errorText = notice;
      found.done = true;
    }
  }
}

/** Write a user frame and hold on to it until the server proves it arrived. */
function deliver(entry: OutboxEntry): boolean {
  if (!rawSend(entry.payload)) return false;
  _unacked.push({ ...entry, sentAt: Date.now() });
  return true;
}

/** A pong just landed: everything written before that ping went out is on the
 *  server. Anything written after it still has to wait for the next probe. */
function confirmDelivered(): void {
  if (_unacked.length === 0) return;
  _unacked = _unacked.filter((entry) => entry.sentAt > _pingSentAt);
}

/** The socket died with frames still unproven — put them back at the FRONT of
 *  the outbox, since they were written before anything queued behind them. */
function requeueUnacked(): void {
  if (_unacked.length === 0) return;
  const recovered = _unacked.map(({ sentAt: _sentAt, ...entry }) => entry);
  _unacked = [];
  _outbox = [...recovered, ..._outbox];
  armOutboxTimer();
}

function clearOutboxTimer(): void {
  if (_outboxTimer !== null) {
    clearTimeout(_outboxTimer);
    _outboxTimer = null;
  }
}

function armOutboxTimer(): void {
  if (_outboxTimer !== null || _outbox.length === 0) return;
  const wait = Math.max(0, OUTBOX_TTL_MS - (Date.now() - _outbox[0].queuedAt));
  _outboxTimer = setTimeout(() => {
    _outboxTimer = null;
    // The outbox fails as a block: its entries are causally linked (a turn plus
    // whatever was injected into it), and half a conversation arriving is worse
    // than none.
    failOutbox('dropped');
  }, wait);
}

function failOutbox(reason: 'dropped' | 'cancelled', scope?: OutboxScope): void {
  if (_outbox.length === 0) return;
  const dropped = scope ? _outbox.filter((entry) => entry.scope === scope) : _outbox;
  _outbox = scope ? _outbox.filter((entry) => entry.scope !== scope) : [];
  if (_outbox.length === 0) clearOutboxTimer();

  for (const entry of dropped) {
    markMessageFailed(entry.messageId, reason);
    if (!entry.ownsGenerating) {
      if (entry.scope === 'control') {
        console.warn('[blazer:ws] giving up on queued frame:', entry.payload.type);
      }
      continue;
    }
    if (entry.scope === 'builder') {
      ws.builderGenerating = false;
    } else if (entry.scope === 'config') {
      ws.configGenerating = false;
    } else if (app.activeChatId === entry.sessionId || _generatingSessionId === entry.sessionId) {
      // Only clear the spinner if it is still this turn's. The user may have
      // switched to another chat that really is generating.
      app.isGenerating = false;
      ws.pendingDeepResearch = false;
    }
    if (_generatingSessionId === entry.sessionId) _generatingSessionId = null;
  }
}

function flushOutbox(): void {
  if (!socketIsOpen() || _outbox.length === 0) return;
  const pending = _outbox;
  _outbox = [];
  for (let index = 0; index < pending.length; index += 1) {
    if (!deliver(pending[index])) {
      // Died mid-flush: keep what is left, in order, for the next open.
      _outbox = pending.slice(index);
      return;
    }
  }
  clearOutboxTimer();
  sendHeartbeat();
}

function enqueue(entry: OutboxEntry): void {
  _outbox.push(entry);
  armOutboxTimer();
  ensureConnection();
  flushOutbox();
}

/** Send a frame the user authored.
 *
 *  Queue-and-flush, not mark-and-retry: the failure this fixes is transient and
 *  self-healing (a reaped idle socket is back within a second or two), so the
 *  app repairs it instead of handing the user a button for something it can do
 *  itself. But a queue that never drains is the same lie in slow motion, so an
 *  entry that is still stuck after OUTBOX_TTL_MS gets its bubble visibly marked
 *  failed and the generating state cleared. What never happens again is the old
 *  behaviour: painted into the transcript, dropped on the floor, no trace. */
function sendUserFrame(entry: Omit<OutboxEntry, 'queuedAt'>): void {
  if (deliver({ ...entry, queuedAt: Date.now() })) {
    // Ask for the proof of arrival right away: this is what shrinks the
    // "written into a black hole" window from a heartbeat period to one round
    // trip, and it is the whole reason a half-open socket cannot eat a message.
    sendHeartbeat();
    return;
  }
  if (!isServerConnectionMode(conn.config)) {
    // No socket exists in this mode and none is coming — say so at once
    // instead of queueing for a connection that will never open.
    markMessageFailed(entry.messageId, 'dropped');
    if (entry.ownsGenerating) {
      if (entry.scope === 'builder') ws.builderGenerating = false;
      else if (entry.scope === 'config') ws.configGenerating = false;
      else app.isGenerating = false;
    }
    return;
  }
  enqueue({ ...entry, queuedAt: Date.now() });
}

function clearPongDeadline(): void {
  if (_pongTimer !== null) {
    clearTimeout(_pongTimer);
    _pongTimer = null;
  }
}

function stopHeartbeat(): void {
  if (_heartbeatTimer !== null) {
    clearInterval(_heartbeatTimer);
    _heartbeatTimer = null;
  }
  clearPongDeadline();
}

function startHeartbeat(): void {
  stopHeartbeat();
  _heartbeatTimer = setInterval(sendHeartbeat, HEARTBEAT_MS);
}

function sendHeartbeat(): void {
  // A probe already in flight is not renewed: its pong answers the OLDER ping,
  // so moving _pingSentAt forward would confirm frames that ping never covered.
  if (!socketIsOpen() || _pongTimer !== null) return;
  if (!rawSend({ type: 'ping' })) return;
  _pingSentAt = Date.now();
  _pongTimer = setTimeout(() => {
    _pongTimer = null;
    // No answer in time. `close()` on a half-open socket can sit there for the
    // whole TCP timeout before onclose fires, so abandon the reference now and
    // start the ladder on our own clock — the stale handlers see that `_socket`
    // has moved on and stay quiet.
    console.warn('[blazer:ws] heartbeat timed out — recycling the socket');
    const dead = _socket;
    _socket = null;
    stopHeartbeat();
    try { dead?.close(); } catch { /* already gone */ }
    ws.status = 'closed';
    requeueUnacked();
    scheduleReconnect();
  }, PONG_TIMEOUT_MS);
}

function clearReconnectTimer(): void {
  if (_reconnectTimer !== null) {
    clearTimeout(_reconnectTimer);
    _reconnectTimer = null;
  }
}

function scheduleReconnect(): void {
  if (_userDisconnected || !isServerConnectionMode(conn.config)) return;
  if (_reconnectTimer !== null || socketIsOpen()) return;
  const step = Math.min(RECONNECT_MAX_MS, RECONNECT_MIN_MS * 2 ** _reconnectAttempts);
  _reconnectAttempts += 1;
  // Jitter, so several tabs waking from the same suspend don't knock on the
  // server in lockstep.
  const delay = Math.round(step * (0.7 + Math.random() * 0.6));
  _reconnectTimer = setTimeout(() => {
    _reconnectTimer = null;
    connectWs();
  }, delay);
}

/** Have a socket now, skipping whatever backoff is pending. */
function ensureConnection(): void {
  if (_userDisconnected || !isServerConnectionMode(conn.config)) return;
  if (socketIsOpen() || _socket?.readyState === WebSocket.CONNECTING) return;
  clearReconnectTimer();
  connectWs();
}

/** The tab or the network came back. A socket that still reads OPEN after a
 *  suspend is not to be trusted, so probe it instead of assuming. */
function revalidateConnection(): void {
  if (_userDisconnected || !isServerConnectionMode(conn.config)) return;
  _reconnectAttempts = 0;
  if (socketIsOpen()) {
    sendHeartbeat();
    return;
  }
  ensureConnection();
}

/** Bound once, lazily, so this module stays importable under SSR. */
function bindNetworkLifecycle(): void {
  if (_lifecycleBound || typeof window === 'undefined' || typeof document === 'undefined') return;
  _lifecycleBound = true;
  // The phone-that-slept case: timers were frozen, the socket was reaped by a
  // NAT table that forgot us, and without this nothing would notice until the
  // user tried to send.
  document.addEventListener('visibilitychange', () => {
    if (document.visibilityState === 'visible') revalidateConnection();
  });
  window.addEventListener('online', revalidateConnection);
}

export function connectWs(): void {
  if (!isServerConnectionMode(conn.config)) {
    disconnectWs();
    return;
  }
  // An explicit connect overrides an earlier deliberate disconnect and cancels
  // any pending backoff — this IS the attempt.
  _userDisconnected = false;
  clearReconnectTimer();
  bindNetworkLifecycle();
  if (_socket?.readyState === WebSocket.OPEN || _socket?.readyState === WebSocket.CONNECTING) return;

  const url = serverWebSocketUrl(effectiveServerUrl());

  ws.status = 'connecting';
  // Captured, so every handler can check it is still the socket the store owns
  // before touching shared state — a recycled zombie must not clobber its
  // replacement.
  const socket = new WebSocket(url);
  _socket = socket;

  socket.onopen  = () => {
    if (_socket !== socket) return;
    ws.status = 'connected';
    _reconnectAttempts = 0;
    startHeartbeat();
    // Reloading the open session is how a reply that finished while we were
    // disconnected gets back on screen. Skipped while something is queued:
    // hydrateServerChatSession REPLACES app.messages with the server's copy,
    // which would wipe the optimistic bubble we are about to deliver.
    _pendingInitialSessionLoad = _outbox.length === 0;
    requestSessionList();
    fetchCoderJobs();
    flushOutbox();
  };
  socket.onclose = () => {
    if (_socket !== socket) return;
    _socket = null;
    stopHeartbeat();
    if (_userDisconnected) {
      ws.status = 'idle';
      return;
    }
    // This used to be the end of the road: nulling the socket and nothing else,
    // so an idle-timeout close stayed closed until the user reloaded the page.
    ws.status = 'closed';
    requeueUnacked();
    scheduleReconnect();
  };
  socket.onerror = (ev) => {
    if (_socket !== socket) return;
    console.error('[blazer:ws] error', ev);
    ws.status = 'error';
    // onclose always follows onerror, and the reconnect is armed there so the
    // two paths cannot both climb the ladder.
  };
  socket.onmessage = (ev: MessageEvent) => {
    if (_socket !== socket) return;
    // Any frame proves the pipe is alive, not just the pong.
    clearPongDeadline();
    try { handleMessage(JSON.parse(ev.data as string) as Record<string, unknown>); }
    catch { /* ignore malformed messages */ }
  };
}

export function disconnectWs(): void {
  // Deliberate: the one path that must not come back on its own.
  _userDisconnected = true;
  clearReconnectTimer();
  stopHeartbeat();
  _reconnectAttempts = 0;
  const socket = _socket;
  _socket = null;
  socket?.close();
  ws.status = 'idle';
  // Frames still unproven are dropped rather than requeued or marked: the user
  // closed this connection himself, and they were written to a socket that was
  // alive — claiming they failed would be as much of a lie as the old silence.
  _unacked = [];
  // What is still in the outbox never left, though, and it belonged to a
  // connection that is not coming back: mark it, don't sit on it.
  failOutbox('dropped');
}

/**
 * `/compact`: ask the server to summarise this chat's own transcript with the
 * session's model. It is not a turn — no bubble is painted and nothing of it is
 * sent as a message from the person — so the only proof it happened is the
 * server's own frames: `compacting` while it works and `compacted` with the
 * marker and the before/after figures. The affordance is raised here as well so
 * a slow round trip does not look like nothing happened.
 */
export function requestCompact(): void {
  const id = app.activeChatId?.trim() ?? '';
  if (!id) return;
  app.compactingSessions.add(id);
  sendUserFrame({
    messageId: crypto.randomUUID(),
    scope: 'chat',
    sessionId: id,
    ownsGenerating: false,
    payload: {
      type: 'message',
      // The server ignores the text: `compact` is what the order is.
      content: '/compact',
      session_id: id,
      surface: 'web',
      workload: 'chat',
      ephemeral: app.incognito,
      compact: true,
    },
  });
}

export function stopGeneration(): void {
  // A turn still sitting in the outbox never reached the server, so "stop" here
  // means dropping it. Without this the button would clear isGenerating while
  // the frame stayed queued, and the turn would fire anyway on the next
  // reconnect — a message the user had already cancelled.
  failOutbox(
    'cancelled',
    ws.builderGenerating ? 'builder' : ws.configGenerating ? 'config' : 'chat',
  );
  if (app.isGenerating || ws.builderGenerating || ws.configGenerating) {
    // Text already received but not painted yet goes into the reply being
    // stopped. Painted after `done = true` below, it opened a bubble of its own
    // with the last few letters («reloj de», 30-11).
    flushStreamNow();
    // What was queued for this turn stays pinned: stopping must not fire it.
    if (!ws.builderGenerating && !ws.configGenerating && app.activeChatId) {
      _stoppedSessions.add(app.activeChatId);
      // What the model still writes before the cancel reaches it must not
      // reopen the turn this button just closed.
      _stopGuard.stopped(app.activeChatId);
    }
    if (conn.config.mode === 'server') {
      const activeId = ws.builderGenerating
        ? ws.builderSessionId
        : ws.configGenerating
          ? ws.configSessionId
          : app.activeChatId;
      rawSend({ type: 'stop_generation', session_id: activeId ?? '' });
    }
    if (ws.builderGenerating) {
      const last = ws.builderMessages.at(-1);
      if (last && last.role === 'assistant') last.done = true;
      ws.builderGenerating = false;
    } else if (ws.configGenerating) {
      const last = ws.configMessages.at(-1);
      if (last && last.role === 'assistant') last.done = true;
      ws.configGenerating = false;
    } else {
      const last = app.messages.at(-1);
      if (last && last.role === 'assistant') last.done = true;
      app.isGenerating = false;
    }
    _generatingSessionId = null;
  }
}

export function sendChatMessage(
  content: string,
  attachments: Attachment[] = [],
  opts: { delivery?: InjectionDelivery } = {},
): void {
  // A turn with no words and no attachment is nothing to ask: the composer
  // refuses it (button disabled) and this is the second door, for any other
  // caller — the person's empty send of 18:59:59 cost five minutes of model
  // time. An attachment alone is a message and goes.
  if (!hasSomethingToSend(content, attachments.length)) return;
  if (conn.config.mode === 'direct') {
    void sendDirectChatMessage(content, attachments);
    return;
  }
  // There used to be a bail-out here for a socket that was not OPEN: it painted
  // the message into the transcript, set isGenerating = false and returned,
  // claiming in its own comment to "flag error" while flagging nothing. That is
  // the bug — the message looked sent and was never delivered. There is no
  // early return any more: the frame either goes out now or waits in the outbox
  // (see sendUserFrame), and the reconnect machinery brings the socket back.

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
  // Double-send guard. It sits before the queueing on purpose: a double click
  // must enqueue once, and the outbox flush never comes back through here, so a
  // queued message cannot be eaten by its own signature on the way out.
  if (sendSignature === _lastSendSignature && nowMs - _lastSendAt < 1200) {
    return;
  }
  _lastSendSignature = sendSignature;
  _lastSendAt = nowMs;

  // Sent while the agent works: the message waits in this chat's queue, pinned
  // above the composer, and — for the two that are injections — in the server's
  // injection box, where it can still be edited or withdrawn. It enters the
  // transcript only when the model reads it (`user_message_delivered`). Painting
  // it at once split the reply being streamed in two (2026-10-22).
  //
  // The kind is the TUI's three (lote 192). Enter's queue stays here, like the
  // TUI's own command queue, and goes out as the next turn when the reply ends;
  // «ya» and the redirect are what the running agent has to see now.
  if (app.isGenerating && app.activeChatId) {
    const delivery = opts.delivery ?? 'queue';
    const item: QueuedMessage = {
      id: crypto.randomUUID(),
      content,
      attachments,
      delivery,
      timestamp: now(),
    };
    enqueueMessage(app.queuedMessages, app.activeChatId, item);
    if (goesToTheServerWhileWorking(delivery)) {
      sendQueuedToServer(app.activeChatId, item);
    }
    return;
  }

  const messageId = addUserMessage(content, attachments);
  updateActiveChatSession();
  dispatchTurn(messageId, content, attachments);
}

/** Send the frame that starts a turn, for a bubble that is already painted.
 *
 *  `sendChatMessage` paints the person's message and calls this; a retry calls
 *  it with the bubble that is already there, so the same words go out once
 *  instead of being typed again. Everything a new turn resets happens here.
 */
function dispatchTurn(messageId: string, content: string, attachments: Attachment[]): void {
  if (app.activeChatId) {
    _stoppedSessions.delete(app.activeChatId);
    _stopGuard.newTurn(app.activeChatId);
  }
  _inThinking = false; // reset thinking state for new turn
  _hadThinkingInTurn = false;
  _thinkTagBuffer = '';
  _needsAssistantRollover = false;
  _noticeSettledReplyId = null;
  _canvasParser.reset();
  _canvasGeneratedContent.clear();
  _canvasPreviewTargetId = null;
  const canvas = ensureCanvasState();
  canvas.userClosed = false;
  rememberSessionModelFor(app.activeChatId);
  // What this turn travels with, read once: the frame and the session's memory
  // must not disagree about the pair.
  const turnPair = selectedPair(app.activeChatId);
  _generatingSessionId = app.activeChatId;
  const attachmentIds = attachments
    .map((attachment) => attachment.id?.trim())
    .filter((value): value is string => Boolean(value));
  // Read the per-turn pickers into locals and flip the turn's state BEFORE the
  // send: the frame may be queued rather than delivered, and if delivery is
  // later given up on, failOutbox has to find the flags already set so it can
  // put them back. State first, wire second, one direction only.
  const agentSlug = app.pendingAgentSlug ?? undefined;
  const deepResearch = app.deepResearch;
  app.pendingAgentSlug = null;
  app.isGenerating = true;
  // Affordance on the pending message ("Investigando…") rides on the flag the
  // turn was sent with — toggling off mid-run doesn't flip it.
  ws.pendingDeepResearch = deepResearch;
  // What this turn has to prove before `error`/`done`: a frame a person can
  // see. Without one, the message never reached the model (see `case 'done'`).
  if (app.activeChatId) _awaitingFirstAnswer.set(app.activeChatId, messageId);
  sendUserFrame({
    messageId,
    scope: 'chat',
    sessionId: app.activeChatId,
    ownsGenerating: true,
    payload: {
      type:       'message',
      content,
      session_id: app.activeChatId ?? '',
      attachment_ids: attachmentIds,
      surface:    'web',
      workload:   app.mode === 'coder' ? 'autonomous' : 'chat',
      ephemeral:  app.incognito,
      client_context: clientContext(),
      // The pair of THIS chat, named in every message (design 2026-11-14,
      // step 7). Omitted only when the tab knows none: then the server's
      // default pair answers.
      provider_id: turnPair?.providerId,
      model:       turnPair?.model,
      // Bind the turn to its project so the server injects the knowledge
      // manifest and scopes knowledge_search to it (project-agent chats).
      // Omitted = global.
      project:     app.activeProjectSlug ?? undefined,
      // Which of the project's agents this NEW session talks to (picked via
      // the Sidebar's agent picker when the project has 2+ agents).
      agent_slug:  agentSlug,
      // Deep Research: flat per-turn flag (spec §B1); absent when off.
      deep_research: deepResearch || undefined,
      // The permission mode `/mode` set. The server reads it per turn and
      // folds an unknown name into `chat`, so the default is what it was.
      mode:       app.chatMode,
    },
  });
}

/**
 * Send again the message whose bubble carries the failure.
 *
 * The words and the attachments are the person's own, already typed and already
 * painted, so nothing is added to the transcript: the same bubble goes out
 * again, with the same id, and the error goes away. A turn still running is not
 * something to race — the retry is ignored and the person keeps their stop
 * button.
 *
 * `mode` is the 09-12 way out: an attachment the provider refuses (an m4a from
 * a phone) made every retry fail the same way, so the card also offers «sin
 * adjuntos». Dropping them is done on the bubble itself — the chips go, so what
 * is on screen is what went out — and a message that was only an attachment has
 * nothing left to send, which `retryPlan` answers with `null`.
 */
export function retryUserMessage(messageId: string, mode: RetryMode = 'same'): void {
  const message = app.messages.find((entry) => entry.id === messageId);
  if (!message || message.role !== 'user') return;
  const plan = retryPlan(message, mode);
  if (!plan) return;
  if (app.isGenerating) return;
  message.attachments = plan.attachments.length ? plan.attachments : undefined;
  message.errorText = undefined;
  message.done = false;
  if (app.activeChatId) _awaitingFirstAnswer.delete(app.activeChatId);
  dispatchTurn(message.id, plan.content, plan.attachments);
}

/**
 * Take one attachment off a failed message before retrying it.
 *
 * The other way out of the same corner: a message with a good photo and an
 * audio the provider will not read keeps the photo. The chip disappears from
 * the bubble because that is what will be sent.
 */
export function dropMessageAttachment(messageId: string, index: number): void {
  const message = app.messages.find((entry) => entry.id === messageId);
  if (!message || message.role !== 'user' || !message.attachments?.length) return;
  const left = withoutAttachment(message.attachments, index);
  message.attachments = left.length ? left : undefined;
}

/** Put a failed turn's sentence on the person's own message, with the retry. */
function markTurnUnanswered(sessionId: string, messageId: string, text: string): void {
  _awaitingFirstAnswer.delete(sessionId);
  const buckets: ChatMessage[][] = [app.messages, ...Object.values(app.chatMessages)];
  for (const bucket of buckets) {
    const index = bucket.findIndex((entry) => entry.id === messageId);
    if (index < 0) continue;
    // The turn may have opened an empty answer bubble before it died. It says
    // nothing and would sit under the message as a second failure.
    const after = bucket[index + 1];
    if (
      after
      && after.role === 'assistant'
      && !(after.content ?? '').trim()
      && !(after.thinkingContent ?? '').trim()
      && !(after.toolCalls?.length)
    ) {
      bucket.splice(index + 1, 1);
    }
    bucket[index].errorText = text;
    bucket[index].done = true;
  }
}

// ── Messages queued mid-turn ─────────────────────────────────────────

const _stoppedSessions = new Set<string>();

function sendQueuedToServer(sessionId: string, item: QueuedMessage): void {
  const attachmentIds = item.attachments
    .map((attachment) => attachment.id?.trim())
    .filter((value): value is string => Boolean(value));
  // No `ownsGenerating`: the turn this joins is already running, and a failed
  // send must not clear a spinner it did not switch on. If the turn ended
  // first, the server answers "No active agent found for this session" and the
  // message goes out as a new turn (see `releaseQueueAfterTurn`).
  sendUserFrame({
    payload: {
      type: 'inject_user_message',
      session_id: sessionId,
      content: item.content,
      attachment_ids: attachmentIds,
      client_context: clientContext(),
      // The kind, spelled both ways: `delivery` is the three kinds (lote 192)
      // and `steer` is what a TUI relaying this session, or a server from
      // before them, still reads.
      delivery: item.delivery,
      steer: item.delivery === 'steer',
      client_id: item.id,
    },
    messageId: item.id,
    scope: 'chat',
    sessionId,
  });
}

function queuedItem(sessionId: string, id: string): QueuedMessage | undefined {
  return app.queuedMessages[sessionId]?.find((m) => m.id === id);
}

/** Start or stop editing a waiting message. While editing, the server holds it. */
export function setQueuedEditing(sessionId: string, id: string, editing: boolean): void {
  const item = queuedItem(sessionId, id);
  if (!item) return;
  item.editing = editing;
  if (isSessionRunning(sessionId)) {
    sendSocketMessage({ type: 'lock_queued_message', session_id: sessionId, id, locked: editing });
  }
}

/** Save an edit. If the turn is already over, the message goes out as a new one. */
export function saveQueuedEdit(sessionId: string, id: string, content: string): void {
  const item = queuedItem(sessionId, id);
  if (!item) return;
  item.content = content;
  item.editing = false;
  if (isSessionRunning(sessionId)) {
    sendSocketMessage({ type: 'edit_queued_message', session_id: sessionId, id, content });
    sendSocketMessage({ type: 'lock_queued_message', session_id: sessionId, id, locked: false });
  } else {
    releaseQueueAfterTurn(sessionId);
  }
}

export function removeQueuedMessage(sessionId: string, id: string): void {
  takeById(app.queuedMessages, sessionId, id);
  if (isSessionRunning(sessionId)) {
    sendSocketMessage({ type: 'remove_queued_message', session_id: sessionId, id });
  }
}

/** «Ya» on a message queued for the end of the turn: it goes in now, and the
 *  agent reads it at the next safe point without cutting anything (lote 192). */
export function hurryQueuedMessage(sessionId: string, id: string): void {
  const item = queuedItem(sessionId, id);
  if (!item || item.delivery !== 'queue') return;
  item.delivery = 'now';
  item.editing = false;
  if (isSessionRunning(sessionId)) sendQueuedToServer(sessionId, item);
  else releaseQueueAfterTurn(sessionId);
}

/** "Redirect": cut the call in progress and send this as a change of direction. */
export function steerQueuedMessage(sessionId: string, id: string): void {
  const item = queuedItem(sessionId, id);
  if (!item) return;
  // Whether the server already holds it: a message queued for the end of the
  // turn never left this tab, so it has to go now; one that did only needs the
  // order that turns it into a redirect.
  const alreadySent = item.delivery !== 'queue';
  item.delivery = 'steer';
  item.editing = false;
  if (!isSessionRunning(sessionId)) {
    releaseQueueAfterTurn(sessionId);
  } else if (alreadySent) {
    sendSocketMessage({ type: 'steer_queued_message', session_id: sessionId, id });
  } else {
    sendQueuedToServer(sessionId, item);
  }
}

function isSessionRunning(sessionId: string): boolean {
  return app.generatingSessions.has(sessionId) || (sessionId === app.activeChatId && app.isGenerating);
}

/**
 * The turn ended with messages still waiting: they never reached the model.
 * After a natural end they go out together as the next turn; after the person
 * pressed Stop they stay pinned, so stopping never fires them by surprise. A
 * message being edited always waits for its edit.
 */
function releaseQueueAfterTurn(sessionId: string): void {
  if (_stoppedSessions.has(sessionId) || sessionId !== app.activeChatId || app.isGenerating) return;
  const waiting = app.queuedMessages[sessionId] ?? [];
  if (!waiting.length || heldByEdit(waiting)) return;
  const ready = takeAll(app.queuedMessages, sessionId);
  const merged = mergeForResend(ready);
  if (!merged.content && !merged.attachments.length) return;
  sendChatMessage(merged.content, merged.attachments);
}

/** "Send" on a message pinned after Stop or a reload: it starts the next turn. */
export function sendQueuedNow(sessionId: string): void {
  _stoppedSessions.delete(sessionId);
  releaseQueueAfterTurn(sessionId);
}

/**
 * «Send now» on ONE pinned message: it goes out as a new turn of its own
 * through the normal send path. Nothing is running, so the message never
 * reached the server and there is no queue there to update — this is a plain
 * send, not an injection. The rest stay pinned: sending one by hand must not
 * fire the others when this turn ends, so a stopped session gets its mark
 * back while company remains.
 */
export function sendQueuedMessageNow(sessionId: string, id: string): void {
  const item = queuedItem(sessionId, id);
  if (!item || item.editing) return;
  if (!hasSomethingToSend(item.content, item.attachments.length)) return;
  takeById(app.queuedMessages, sessionId, id);
  const wasStopped = _stoppedSessions.has(sessionId);
  sendChatMessage(item.content, item.attachments);
  if (wasStopped && (app.queuedMessages[sessionId]?.length ?? 0) > 0) {
    _stoppedSessions.add(sessionId);
  }
}

// ── Internal helpers ──────────────────────────────────────────────────

/** Returns the id of the bubble it just painted, so the caller can mark that
 *  exact message failed if its frame never makes it out. */
function addUserMessage(content: string, attachments: Attachment[]): string {
  const id = crypto.randomUUID();
  app.messages.push({
    id,
    role:      'user',
    content,
    timestamp: now(),
    // attachments cast — caller is responsible for shape
    attachments: attachments.length ? attachments : undefined,
  } satisfies ChatMessage);
  return id;
}

function addAssistantMessage(): ChatMessage {
  const message: ChatMessage = {
    id: crypto.randomUUID(),
    role: 'assistant',
    content: '',
    timestamp: now(),
  };
  streamMessages().push(message);
  return message;
}

/// The transcript the stream in flight belongs to: the configuration
/// designer's, the agent designer's, or the open chat's.
function streamMessages(): ChatMessage[] {
  if (isGeneratingConfig()) return ws.configMessages;
  if (isGeneratingBuilder()) return ws.builderMessages;
  return app.messages;
}

/// Whether the stream in flight is the configuration designer's. Same guard as
/// `isGeneratingBuilder`: both ids can be null, and `null === null` once sent
/// every chat stream into the builder's transcript.
function isGeneratingConfig(): boolean {
  return _generatingSessionId !== null && _generatingSessionId === ws.configSessionId;
}

/// The transcript of a designer session named by a frame, or `null` when the
/// frame belongs to a chat.
function designerMessages(sessionId: string | null | undefined): ChatMessage[] | null {
  if (!sessionId) return null;
  if (sessionId === ws.configSessionId) return ws.configMessages;
  if (sessionId === ws.builderSessionId) return ws.builderMessages;
  return null;
}

/// Whether the stream in flight is the builder's. Both ids can be null: a plain
/// `_generatingSessionId === ws.builderSessionId` then matched every chat stream
/// (null === null) and sent its text into the builder's transcript.
function isGeneratingBuilder(): boolean {
  return _generatingSessionId !== null && _generatingSessionId === ws.builderSessionId;
}

function ensureAssistantStreamMessage(): ChatMessage {
  const targetMessages = streamMessages();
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
  rememberSessionModelFor(app.activeChatId);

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
    workload: app.mode === 'coder' ? 'coding' : 'chat',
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

    // No total timeout — a slow local model may legitimately stream for a long
    // time — but a first-byte and a silence deadline, so a provider that stalls
    // ends the turn with a message instead of hanging it. Reasoning deltas count
    // as activity, and a stream that ends with no answer says why.
    await guardedChatStream({
      limits: directStreamLimits(),
      fetch: (signal) => fetch(openAiCompatUrl(baseUrl, '/chat/completions'), {
        method: 'POST',
        headers,
        signal,
        body: JSON.stringify({
          model,
          stream: true,
          messages: [{ role: 'system', content: systemPrompt }, ...historyWindow],
        }),
      }),
      onReasoning: (chunk) => {
        assistant.thinkingContent = (assistant.thinkingContent ?? '') + chunk;
        assistant.isThinking = true;
      },
      onText: (chunk) => {
        if (assistant.isThinking) {
          assistant.isThinking = false;
          assistant.isThinkingDone = true;
        }
        assistant.content += chunk;
      },
    });

    assistant.done = true;
  } catch (error) {
    const message = (error as Error).message || 'No se pudo completar la llamada directa.';
    assistant.content = assistant.content
      ? `${assistant.content}\n\n[Direct mode error] ${message}`
      : `[Direct mode error] ${message}`;
    // No stuck "thinking" state when the turn ends on an error.
    settleStreamingMessage(assistant);
  } finally {
    app.isGenerating = false;
    finalizeConversationSession();
    void maybeGenerateSessionMetadata(app.activeChatId);
  }
}

/// The reply-so-far of every turn this tab heard about but could not paint yet:
/// a catch-up that lands while its conversation is still being opened waits
/// here, and `session_loaded` applies it. See `$lib/streamResume`.
const _pendingCatchups: PendingCatchups = {};

/// Streamed frames whose routing was already logged: one DevTools line per
/// (frame type, session, open conversation, where it went), not one per chunk.
const _routingSeen = new Set<string>();
const ROUTED_TYPES = new Set(['chunk', 'thinking', 'new_generation', 'tool_request', 'tool_result', 'stream_catchup', 'done']);

/// 30-11: with two conversations generating at once, one showed its reasoning
/// twice and the other nothing, although llama.cpp was writing both. Where each
/// conversation's frames land is what tells why.
function traceRouting(type: string, sessionId: string | undefined, foreground: boolean): void {
  if (!ROUTED_TYPES.has(type)) return;
  const key = `${type}|${sessionId}|${app.activeChatId}|${_generatingSessionId}|${foreground}`;
  if (_routingSeen.has(key)) return;
  _routingSeen.add(key);
  console.debug('[blazer] frame', {
    type,
    session: sessionId ?? '(none)',
    open: app.activeChatId,
    generatingHere: _generatingSessionId,
    shownInOpen: foreground,
  });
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

  // Two things a frame is worth besides drawing it: a browser notice when it
  // needs the person or ends a turn, and nothing at all for a session open in
  // front of them (the decision is in $lib/notifications).
  observeServerFrame(msg);
  observeCoderFrame(msg);

  const msgSessionId = msg.session_id as string | undefined;
  // A turn the person stopped: what the model wrote between the stop and the
  // cancel reaching it is dropped, before it can reopen the turn below.
  if (_stopGuard.drops(msgSessionId, String(msg.type ?? ''))) return;
  if (msg.type === 'done' && msgSessionId) _stopGuard.turnClosed(msgSessionId);
  const isBuilderSession = msgSessionId && msgSessionId === ws.builderSessionId;
  const isConfigSession = msgSessionId && msgSessionId === ws.configSessionId;
  // Either designer: a designer session's frames go to its own transcript and
  // never to the chat list, whichever designer it is.
  const isDesignerSession = Boolean(isBuilderSession || isConfigSession);
  // A message is "foreground" if it belongs to the chat the user is currently
  // viewing OR the session we're actively generating in this tab. The second
  // condition is critical for incognito/ephemeral chats: those sessions are not
  // persisted to the sidebar, so app.activeChatId can momentarily diverge from
  // the session id the server stamps on chunks — without this, streamed content
  // would silently route to an invisible background buffer (thinking shows, the
  // answer never does). _generatingSessionId is the source of truth mid-stream.
  const isForegroundSession =
    isDesignerSession
    || !msgSessionId
    || msgSessionId === app.activeChatId
    || (msgSessionId === _generatingSessionId && !app.activeChatId);
  const isActiveSession = isForegroundSession;
  traceRouting(String(msg.type ?? ''), msgSessionId, isForegroundSession);

  // A frame a person can see proves the turn reached the model: whatever comes
  // after (`done`, a later `error`) has an answer to close. `error` is read by
  // its own case, which decides between "the answer failed" and "nothing
  // started at all".
  if (msgSessionId && msg.type !== 'error' && turnDidSomething(String(msg.type ?? ''))) {
    _awaitingFirstAnswer.delete(msgSessionId);
  }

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
    && !isDesignerSession
    && !app.isGenerating
    && ['chunk', 'thinking', 'tool_request', 'stream_catchup'].includes(msg.type as string)
  ) {
    app.isGenerating = true;
    _generatingSessionId = msgSessionId;
  }

  switch (msg.type as string) {

    // Heartbeat answer (ServerMessage::Pong). More than liveness: it is the
    // receipt for every user frame written before the matching ping went out.
    case 'pong':
      confirmDelivered();
      break;

    // A generation of the model starts inside the turn: the reply being written
    // is finished, so what streams next opens its own bubble and its own
    // reasoning box. Without it the two generations welded together with no
    // space at the join («…lote 4.Bien el resultado…», 29-11), because chunks
    // carry no generation and a tool request was the only boundary we knew.
    case 'new_generation': {
      flushStreamNow();
      // The loop threw the reply on screen away and asked again: this
      // generation REPLACES it, so the one bubble is emptied and keeps being
      // written. Left open beside the retry it read as two answers thinking at
      // once (chat web, 06-12 19:00).
      //
      // The frame decides, not the notice before it: a retry with nothing to
      // settle on the way here still threw a reply away, and the trailing answer
      // is the one it replaces (`discardReplyInFlight` with no id). Requiring the
      // notice left the discarded words on screen and opened a second bubble.
      const discardsPrevious = Boolean(msg.discards_previous);
      if (!isActiveSession) {
        if (msgSessionId && !isDesignerSession) {
          const buffer = app.chatMessages[msgSessionId];
          if (buffer && discardsPrevious) {
            discardReplyInFlight(buffer, _noticeSettledReplyId);
          } else if (buffer) {
            closeBackgroundReply(buffer);
          }
        }
        _noticeSettledReplyId = null;
        break;
      }
      const streamed = streamMessages();
      const discarded = discardsPrevious
        ? discardReplyInFlight(streamed, _noticeSettledReplyId)
        : undefined;
      _noticeSettledReplyId = null;
      if (discarded) {
        // Its words are gone: there is nothing to roll over FROM, and the bubble
        // that was emptied is the one the next chunk grows.
        _needsAssistantRollover = false;
        break;
      }
      // A generation boundary closes the bubble it leaves behind, as the
      // background buffer already did: left open, its "Thinking" box kept
      // pulsing next to the next generation's.
      settleStreamingMessage(streamed.at(-1));
      _needsAssistantRollover = true;
      break;
    }

    case 'chunk': {
      if (!isForegroundSession && msgSessionId) {
        appendBackgroundStream(msgSessionId, 'chunk', msg.content as string);
        break;
      }
      // Buffer chunk for batched flush via requestAnimationFrame
      bufferStream('chunk', msg.content as string, msgSessionId ?? app.activeChatId);
      break;
    }

    // The designer's draft changed on the server. This frame is the only way
    // the form hears about it now: the draft is not in any message the panel
    // sends, and the tool that changes it runs where the catalogues live.
    case 'agent_draft': {
      if (!isBuilderSession) break;
      const warnings = Array.isArray(msg.warnings) ? (msg.warnings as string[]) : [];
      const source = (msg.source as string) ?? 'designer';
      ws.agentDraftWarnings = warnings;
      ws.onAgentDraft?.(msg.draft, warnings, source);
      break;
    }

    case 'thinking': {
      // Background thinking used to be dropped here, so returning to a chat that
      // was thinking while you were in another one showed no thinking box.
      if (!isForegroundSession && msgSessionId) {
        appendBackgroundStream(msgSessionId, 'thinking', msg.content as string);
        break;
      }
      bufferStream('thinking', msg.content as string, msgSessionId ?? app.activeChatId);
      break;
    }

    // The server caught this connection up on the reply it is still writing:
    // the page reloaded mid-answer, and the transcript it just received has no
    // reply in it (it is saved when the turn ends). What arrives here is the
    // message so far, not a piece of it, so it replaces what the bubble holds —
    // and the chunks that follow keep growing it (F5 no longer starts blank).
    case 'stream_catchup': {
      const catchup = {
        text: (msg.text as string) ?? '',
        thinking: (msg.thinking as string) ?? '',
      };
      // Held until the transcript it belongs to is on screen (or re-applied
      // after it): the server sends the snapshot and then this frame, and a tab
      // that joined mid-turn must not lose it to the hydration in between.
      rememberCatchup(_pendingCatchups, msgSessionId, catchup);
      const fresh = (): ChatMessage => ({
        id: crypto.randomUUID(),
        role: 'assistant',
        content: '',
        timestamp: now(),
        done: false,
      });
      if (!isForegroundSession && msgSessionId) {
        applyStreamCatchup((app.chatMessages[msgSessionId] ??= []), catchup, fresh);
        app.generatingSessions.add(msgSessionId);
        break;
      }
      // Anything still batched belongs before the words the server replayed;
      // flushed first, it lands in the message the catch-up fills.
      flushStreamNow();
      const targetMessages = designerMessages(msgSessionId) ?? app.messages;
      applyStreamCatchup(targetMessages, catchup, fresh);
      if (catchup.thinking) _hadThinkingInTurn = true;
      break;
    }

    // A `canvas` call still being written: draw what has arrived so far.
    case 'canvas_preview': {
      if (!isForegroundSession) break;
      const canvas = ensureCanvasState();
      const content = (msg.content as string) ?? '';
      const title = (msg.title as string | undefined)?.trim();
      const type = msg.canvas_type as string | undefined;
      let target = _canvasPreviewTargetId
        ? canvas.canvases.find((c) => c.id === _canvasPreviewTargetId)
        : undefined;
      if (!target) {
        target = upsertCanvas(canvas, { title, type, content }, { clearGenerated: true });
        _canvasPreviewTargetId = target.id;
      } else {
        target.content = content;
        if (title) target.title = title;
        if (type) target.type = normalizeCanvasType(type);
        canvas.activeCanvasId = target.id;
        if (!canvas.userClosed) canvas.active = true;
      }
      if (!canvas.userClosed) canvas.viewMode = 'code';
      break;
    }

    case 'tool_request': {
      if (!isActiveSession) {
        // Kept for when the person comes back while it still runs.
        if (msgSessionId && !isDesignerSession) {
          appendBackgroundToolCall(
            (app.chatMessages[msgSessionId] ??= []),
            {
              id: msg.id as string,
              name: msg.name as string,
              args: JSON.stringify(msg.args),
              status: 'running',
              startedAt: Date.now(),
              requires_approval: (msg.requires_approval as boolean) ?? false,
            },
            () => ({ id: crypto.randomUUID(), role: 'assistant', content: '', timestamp: now(), done: false }),
          );
          app.generatingSessions.add(msgSessionId);
        }
        break;
      }
      // The sentence that came before this call may still be in the frame batch
      // (bufferStream waits for requestAnimationFrame). Write it first: otherwise
      // the call lands on the previous bubble, the sentence follows its own row,
      // and calls that arrive within one frame glue every sentence into one bubble.
      flushStreamNow();

      const designerTarget = designerMessages(msgSessionId);
      if (designerTarget) {
        let last = designerTarget.at(-1);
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
          startedAt:         Date.now(),
          requires_approval: false,
        });
        
        // `update_agent_draft` is not answered here any more: the server runs
        // it, saves the draft, validates it and sends `agent_draft` back, so a
        // client-side ack would be a second, older truth (DA2).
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
          // The changes ride in the call (2026-11-02). Each one goes through
          // the same applier the old :::canvasedit blocks used, so a search
          // that misses still reaches the model as a note.
          const patches = patchesFromEdits((msg.args as Record<string, unknown> | undefined)?.edits);
          for (const patch of patches) {
            applyCanvasEdit({ type: normalizeCanvasType(args.type), title: args.title?.trim() || target?.title || title, language: args.language, content: patch });
          }
        } else if (args.action === 'open' || args.action === 'update' || !args.action) {
          // The preview drew into one canvas, possibly before the title
          // arrived: give it the call's identity so the upsert finds it.
          if (_canvasPreviewTargetId) {
            const previewed = canvas.canvases.find((c) => c.id === _canvasPreviewTargetId);
            if (previewed) {
              previewed.title = args.title?.trim() || previewed.title;
              previewed.type = normalizeCanvasType(args.type);
            }
            _canvasPreviewTargetId = null;
          }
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
        startedAt:         Date.now(),
        requires_approval: isCanvasTool ? false : ((msg.requires_approval as boolean) ?? false),
        risk_warning:      (msg.riskWarning as string) ?? undefined,
        // `set_config` only (lote 135d): the diff the card paints before the
        // person says yes. It rides the frame from the core, so nothing has to
        // be asked for a second time.
        preview:           (msg.preview as ToolCall['preview']) ?? undefined,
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
      if (!isActiveSession) {
        if (msgSessionId && app.chatMessages[msgSessionId]) {
          settleBackgroundToolCall(
            app.chatMessages[msgSessionId],
            msg.id as string,
            toolRowStatus(msg),
            msg.output as string | undefined,
          );
        }
        break;
      }
      const targetMessages = designerMessages(msgSessionId) ?? app.messages;
      const targetMessage = [...targetMessages]
        .reverse()
        .find((entry) => entry.role === 'assistant' && entry.toolCalls?.some(t => t.id === (msg.id as string)));
      const tc = targetMessage?.toolCalls?.find(t => t.id === (msg.id as string));
      const rowStatus = toolRowStatus(msg);
      if (tc) {
        tc.status = rowStatus;
        tc.progress = undefined;
        if (msg.output) tc.output = msg.output as string;
        else if (msg.error) tc.output = String(msg.error);
      }
      // Land the artifact on the message carrying the artifact_publish call
      // right away, so cutting the turn still leaves the download reachable,
      // and remember it so `done` can move it to the turn's final message.
      if (tc?.name === 'artifact_publish' && rowStatus === 'done' && targetMessage) {
        const artifact = parsePublishedArtifact(msg.output as string | undefined);
        if (artifact) {
          targetMessage.attachments = [...(targetMessage.attachments ?? []), artifact];
          _pendingArtifacts.push(artifact);
        }
      }
      break;
    }

    case 'tool_progress': {
      if (!isActiveSession) break;
      const targetMessages = designerMessages(msgSessionId) ?? app.messages;
      const tc = [...targetMessages]
        .reverse()
        .flatMap((entry) => entry.toolCalls ?? [])
        .find((t) => t.id === (msg.id as string));
      if (tc && typeof msg.message === 'string') tc.progress = msg.message;
      break;
    }

    case 'mcp_status': {
      toasts.mcpChanges += 1;
      const toast = mcpStatusToast(
        {
          server: String(msg.server ?? ''),
          state: String(msg.state ?? ''),
          detail: String(msg.detail ?? ''),
        },
        copyFor(app.locale),
      );
      if (toast) pushToast(toast);
      break;
    }

    case 'skill_proposal': {
      const sid = msg.session_id as string | undefined;
      if (sid && typeof msg.id === 'string' && typeof msg.name === 'string') {
        app.skillProposals[sid] = {
          id: msg.id,
          name: msg.name,
          description: (msg.description as string) ?? '',
        };
      }
      break;
    }

    case 'ask_user_question': {
      const asked = questionFromWire(msg);
      if (asked) app.pendingQuestions[asked.sessionId] = asked.question;
      break;
    }

    case 'done': {
      // Flush any remaining buffered content before marking stream complete
      flushStreamNow();
      if (msgSessionId) {
        // A turn that ended no longer waits on its question — nor on a
        // catch-up: the transcript carries the reply in full now.
        forgetCatchup(_pendingCatchups, msgSessionId);
        delete app.pendingQuestions[msgSessionId];
        app.generatingSessions.delete(msgSessionId);
        // Defensive: if a compaction started but never reported completion
        // (e.g. it failed), clear the affordance when the turn ends.
        app.compactingSessions.delete(msgSessionId);
      }
      // The turn closed and nothing a person can see ever arrived: the message
      // was never answered. A deterministic check, not a timer — no clock can
      // tell a local model that is slow from one that never got the turn. The
      // sentence and the retry land on the person's own bubble.
      {
        const unanswered = msgSessionId ? _awaitingFirstAnswer.get(msgSessionId) : undefined;
        if (unanswered && msgSessionId) {
          markTurnUnanswered(msgSessionId, unanswered, copyFor(app.locale).turnNeverStarted);
        }
      }
      if (!isActiveSession) break;
      if (isBuilderSession) {
        const last = ws.builderMessages.at(-1);
        if (last?.role === 'assistant') last.done = true;
        ws.builderGenerating = false;
      } else if (isConfigSession) {
        const last = ws.configMessages.at(-1);
        if (last?.role === 'assistant') last.done = true;
        ws.configGenerating = false;
      } else {
        const last = app.messages.at(-1);
        if (last?.role === 'assistant') last.done = true;
        // This tab saw the whole turn: the update that follows it (turn end,
        // title) has nothing to add to what is on screen.
        if (msgSessionId) _reloadGate.turnStreamedHere(msgSessionId);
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
        // Anything still queued never reached the model: next turn.
        if (msgSessionId) releaseQueueAfterTurn(msgSessionId);
      }
      break;
    }

    case 'session_list': {
      const sessions = Array.isArray(msg.sessions)
        ? (msg.sessions as WireSession[]).map(mapWireSession)
        : [];
      replaceChatSessions(sessions);
      if (_pendingInitialSessionLoad) {
        // The address this tab was opened on wins over the one it remembers: a
        // shared link has to land on the conversation it names (lote 157). A
        // temporary chat is NOT reopened from memory: it dies with the reload
        // (design 09-12, see temporaryChatResume.ts). One that is still in the
        // pane is already there, so there is nothing to ask the server for.
        // An address naming neither a listed nor a held conversation is not one
        // to open either: it was deleted elsewhere or it is the temporary one
        // the reload left behind, and its id must not stay in the bar.
        if (app.activeChatId) {
          forgetChatTheServerDoesNotList(
            app.activeChatId,
            sessions.map((session) => session.id),
          );
        }
        const asked = [_wantedSessionId, app.activeChatId]
          .find((id): id is string => Boolean(id) && sessions.some((session) => session.id === id));
        if (asked) {
          requestLoadSession(asked);
        }
      }
      _pendingInitialSessionLoad = false;
      break;
    }

    case 'session_loaded': {
      const session = msg.session as WireSession | undefined;
      const messages = Array.isArray(msg.messages) ? msg.messages as WireChatMessage[] : [];
      if (!session) break;
      _reloadGate.loaded(session.id, session.message_count);
      hydrateServerChatSession(
        mapWireSession(session),
        placeTurnArtifactsAtEnd(mapWireMessages(messages, formatClock, cutMarks())),
      );
      // A turn that was being written when this tab opened: the snapshot has no
      // reply in it (the transcript is saved when the turn ends), so the words
      // the server already handed us fill the bubble now that there is a
      // transcript to fill — in whichever order the two frames arrived.
      const early = takeCatchup(_pendingCatchups, session.id);
      if (early) {
        const target = session.id === app.activeChatId ? app.messages : (app.chatMessages[session.id] ??= []);
        applyStreamCatchup(target, early, () => ({
          id: crypto.randomUUID(),
          role: 'assistant' as const,
          content: '',
          timestamp: now(),
          done: false,
        }));
        if (early.thinking) _hadThinkingInTurn = true;
        app.generatingSessions.add(session.id);
        if (session.id === app.activeChatId) app.isGenerating = true;
      }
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
      // A reload repaints every message (the flicker when the title arrives),
      // so it only runs for messages this tab has not seen.
      if (session.id === app.activeChatId && !app.isGenerating) {
        const reload = _reloadGate.shouldReload(session.id, session.message_count);
        console.debug('[blazer] session_updated', {
          id: session.id,
          name: session.name,
          serverMessages: session.message_count,
          onScreen: app.messages.length,
          reload,
        });
        if (reload) requestLoadSession(session.id);
      }
      refreshProjectsForSessionHierarchy();
      break;
    }

    case 'skill_notice': {
      const sid = msgSessionId;
      if (!sid) break;
      // A host notice ("el proveedor pidió esperar 2 s; reintento 1 de 5…"),
      // not something the assistant said: it renders as a system note and is
      // never persisted, so it is gone once the turn reloads (decided 02-11:
      // it only explains why this moment is slow).
      const notice = {
        id: crypto.randomUUID(),
        role: 'system',
        content: msg.text as string,
        timestamp: now(),
        done: true,
        kind: 'skill_notice',
      } as any;
      // The answer in flight above it is over: what follows the notice starts
      // a new message. Left open, its "Thinking" spinner kept turning until
      // the end of the turn (2026-11-02).
      // Whatever is still batched belongs to the reply this notice is about:
      // flushed after it, the leftover tokens opened a bubble of their own with
      // the tail of a reply the server had already thrown away (06-12 19:00).
      flushStreamNow();
      const target = sid === app.activeChatId ? app.messages : (app.chatMessages[sid] ?? []);
      const inFlight = target.at(-1);
      if (inFlight?.role === 'assistant' && !inFlight.done) {
        settleStreamingMessage(inFlight);
        _noticeSettledReplyId = inFlight.id;
      }
      // The open chat shows it now; it used to go only to the background
      // buffer, so a notice for the chat on screen never appeared.
      if (sid === app.activeChatId) {
        app.messages.push(notice);
      } else {
        app.chatMessages[sid] = [...(app.chatMessages[sid] ?? []), notice];
      }
      break;
    }

    case 'compaction_notice': {
      // Lote 260: a compaction notice arrives as FACTS (which notice and its
      // numbers), not as a sentence — the web words it in the reader's
      // language, the way the compaction marker already does. Rendered as a
      // system note, exactly like a skill_notice.
      const sid = msgSessionId;
      if (!sid) break;
      const content = compactionNoticeText(copyFor(app.locale), msg);
      if (content === null) break;
      const notice = {
        id: crypto.randomUUID(),
        role: 'system',
        content,
        timestamp: now(),
        done: true,
        kind: 'skill_notice',
      } as any;
      flushStreamNow();
      const target = sid === app.activeChatId ? app.messages : (app.chatMessages[sid] ?? []);
      const inFlight = target.at(-1);
      if (inFlight?.role === 'assistant' && !inFlight.done) {
        settleStreamingMessage(inFlight);
        _noticeSettledReplyId = inFlight.id;
      }
      if (sid === app.activeChatId) {
        app.messages.push(notice);
      } else {
        app.chatMessages[sid] = [...(app.chatMessages[sid] ?? []), notice];
      }
      break;
    }

    case 'stopped_while_awaiting_approval': {
      const sid = msgSessionId;
      if (!sid) break;
      // 21.2: the person stopped the turn while a permission card was up.
      // Nothing failed, so this is the plain line — the same the TUI paints —
      // and not an error card with a retry. Close whatever was streaming, the
      // way the other stop notices do.
      flushStreamNow();
      const target = sid === app.activeChatId ? app.messages : (app.chatMessages[sid] ?? []);
      const inFlight = target.at(-1);
      if (inFlight?.role === 'assistant' && !inFlight.done) {
        settleStreamingMessage(inFlight);
        _noticeSettledReplyId = inFlight.id;
      }
      const tool = String(msg.tool_name ?? '');
      const notice = {
        id: crypto.randomUUID(),
        role: 'system',
        content: copyFor(app.locale).stoppedWhileAwaitingApproval.replace('{tool}', tool),
        timestamp: now(),
        done: true,
        kind: 'skill_notice',
      } as any;
      if (sid === app.activeChatId) {
        app.messages.push(notice);
      } else {
        app.chatMessages[sid] = [...(app.chatMessages[sid] ?? []), notice];
      }
      break;
    }

    case 'research_card': {
      // Deep Research card event (spec §B5): plan gate / running / done.
      // Only the ACTIVE session's card drives the UI; others are dropped
      // (one run per session, and the card is transient). The wire shape is
      // read in one place — the same reader serves the saved cards the
      // research route returns after a reload.
      const sid = msgSessionId;
      if (!sid || sid !== app.activeChatId) break;
      const card = parseResearchCard(msg);
      if (!card) break;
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
        role: 'system',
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
      // A compaction rung finished (summary/prune/emergency) — clear the
      // affordance and drop a distinct (non-bubble), expandable "session
      // compacted" marker into the transcript naming the rung and the
      // before/after tokens (design point D, 2026-09-28 redesign).
      // Compaction never creates a child session — it stays in the one it
      // ran in — so there is no session to follow here any more.
      if (msgSessionId) {
        app.compactingSessions.delete(msgSessionId);
        const report = (msg.report ?? null) as CompactionReport | null;
        const fields = compactionMarkerFromReport(
          copyFor(app.locale),
          report,
          typeof msg.summary === 'string' ? msg.summary : '',
          {
            messagesCompacted: Number(msg.messages_compacted ?? 0),
            tokensBefore: Number(msg.tokens_before ?? 0),
            tokensAfter: Number(msg.tokens_after ?? 0),
          },
        );
        const marker = {
          id: crypto.randomUUID(),
          role: 'assistant',
          content: fields.content,
          compactionDetail: fields.compactionDetail,
          timestamp: new Date().toISOString(),
          done: true,
          kind: fields.kind,
        };
        // The foreground session renders from app.messages (a working copy that
        // is only synced back to chatMessages on save), so push there when it's
        // active; background sessions read straight from chatMessages.
        if (isForegroundSession) {
          app.messages.push(marker as any);
        } else {
          (app.chatMessages[msgSessionId] ??= []).push(marker as any);
        }
      }
      break;
    }

    case 'session_deleted': {
      if (typeof msg.id === 'string') {
        // The session that was being written is gone. Left set, its id went on
        // deciding what counts as the open conversation's traffic
        // (`isForegroundSession` reads it while no chat is open) and what the
        // coder/builder streams compare against — for a chat that no longer
        // exists. `removeChatSession` clears the rest of its turn.
        if (_generatingSessionId === msg.id) _generatingSessionId = null;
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
      // A launch the Coder form asked for. The request never reached a
      // conversation, so the chat cannot show or retry it: the refusal goes back
      // to the form, next to the button that asked (live 2026-11-30: "connect a
      // GitHub account first" landed nowhere and the reason was lost).
      if (
        coderLaunchErrorGoesToForm({
          launching: app.coderLaunching,
          sessionId: app.pendingCoderForm?.session_id ?? null,
          errorSessionId: msgSessionId ?? '',
        })
      ) {
        failCoderLaunch(
          serverText(
            msg.code as string | undefined,
            (msg.message as string) || copyFor(app.locale).modelReturnedError,
            app.locale,
          ),
        );
        break;
      }
      // A queued message reached the server after the turn had ended. Not an
      // error the person needs to see: the message goes out as the next turn.
      if (
        msgSessionId
        && msg.message === 'No active agent found for this session'
        && app.queuedMessages[msgSessionId]?.length
      ) {
        releaseQueueAfterTurn(msgSessionId);
        break;
      }
      flushStreamNow();
      if (msgSessionId) {
        delete app.pendingQuestions[msgSessionId];
        app.generatingSessions.delete(msgSessionId);
        app.compactingSessions.delete(msgSessionId);
      }
      if (!isActiveSession) break;
      if (isConfigSession) {
        ws.configGenerating = false;
        const errText = serverText(
          msg.code as string | undefined,
          (msg.message as string) || copyFor(app.locale).modelReturnedError,
          app.locale,
        );
        const last = ws.configMessages.at(-1);
        if (last?.role === 'assistant' && !(last.content ?? '').trim() && !(last.thinkingContent ?? '').trim()) {
          last.errorText = errText;
          last.done = true;
        } else {
          settleStreamingMessage(last);
          ws.configMessages.push({
            id: crypto.randomUUID(),
            role: 'assistant',
            content: '',
            timestamp: now(),
            done: true,
            errorText: errText,
          } as ChatMessage);
        }
      } else if (isBuilderSession) {
        ws.builderGenerating = false;
        const errText = serverText(
          msg.code as string | undefined,
          (msg.message as string) || copyFor(app.locale).modelReturnedError,
          app.locale,
        );
        const last = ws.builderMessages.at(-1);
        if (last?.role === 'assistant' && !(last.content ?? '').trim() && !(last.thinkingContent ?? '').trim()) {
          last.errorText = errText;
          last.done = true;
        } else {
          settleStreamingMessage(last);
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
        // Surface the error to the user instead of silently stopping. Upstream
        // provider failures (e.g. a 451 cross-border block) arrive here, and so
        // does a session another window holds: the server sends a `code` when
        // the chat has words of its own for it (lote 35, point 2.9).
        const errText = serverText(
          msg.code as string | undefined,
          (msg.message as string) || copyFor(app.locale).modelReturnedError,
          app.locale,
        );
        // Nothing a person can see ever arrived before this failure: it belongs
        // on the message that asked, which is also the one with the retry. An
        // answer that failed halfway keeps the bubble it was writing (lote 147).
        const unanswered = msgSessionId ? _awaitingFirstAnswer.get(msgSessionId) : undefined;
        if (unanswered && msgSessionId) {
          markTurnUnanswered(msgSessionId, unanswered, errText);
          updateActiveChatSession();
          break;
        }
        const last = app.messages.at(-1);
        if (last?.role === 'assistant' && !(last.content ?? '').trim() && !(last.thinkingContent ?? '').trim()) {
          last.errorText = errText;
          last.done = true;
        } else {
          // A turn that only reasoned leaves a bubble with thinking text and no
          // answer: close it so it does not stay "thinking" forever.
          settleStreamingMessage(last);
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
    // A message sent mid-turn has just reached the model: it leaves the queue
    // and enters the transcript HERE, after what the model wrote so far, and
    // the reply in progress is closed so what follows starts its own bubble
    // instead of being glued to it (2026-10-22: "…cerramos el punto 2.Sí, la
    // veo"). Without an id it was a plain injection, already painted.
    case 'user_message_delivered': {
      if (!msgSessionId) break;
      const deliveredId = msg.id as string | undefined;
      const item = deliveredId ? takeById(app.queuedMessages, msgSessionId, deliveredId) : undefined;
      const userMessage: ChatMessage | undefined = item && {
        id: item.id,
        role: 'user',
        content: item.content,
        timestamp: now(),
        attachments: item.attachments.length ? item.attachments : undefined,
      };
      if (msgSessionId === app.activeChatId) {
        flushStreamNow();
        settleStreamingMessage(app.messages.at(-1));
        if (userMessage) app.messages.push(userMessage);
        _needsAssistantRollover = true;
        _inThinking = false;
      } else {
        const buf = (app.chatMessages[msgSessionId] ??= []);
        settleStreamingMessage(buf.at(-1));
        if (userMessage) buf.push(userMessage);
      }
      break;
    }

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
      settleCoderLaunch();
      app.coderJobs = [job, ...app.coderJobs];
      openCoderJob(job.id);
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
          // input into "answer" mode so the next submit goes back as the answer,
          // and keep what the job is waiting on to the question alone: the same
          // text the poll answers, so a tab that reloads and a tab that watched
          // it agree (2026-12-01).
          const asked = pendingQuestionFromProgressLine(text);
          if (asked !== null) job.pendingQuestion = asked;
        }
        if (job.status === 'cloning') job.status = 'running';
      }
      break;
    }
    case 'coder_job_done': {
      const job = app.coderJobs.find(j => j.id === (msg.job_id as string));
      if (job) {
        // Stopped and out of budget come through here too: the server says
        // which. One from before it did only meant done.
        job.status = msg.status
          ? coderJobFromApi({ status: msg.status }).status
          : { type: 'done', pr_url: msg.pr_url as string | undefined };
        job.pr_url = msg.pr_url as string | undefined;
        job.pendingQuestion = null;
      }
      if (app.activeJobId === (msg.job_id as string)) app.coderState = 'idle';
      break;
    }
    case 'coder_job_error': {
      const job = app.coderJobs.find(j => j.id === (msg.job_id as string));
      if (job) {
        job.status = {
          type: 'error',
          message: msg.message as string,
          code: typeof msg.code === 'string' ? msg.code : undefined,
        };
        job.pendingQuestion = null;
      }
      if (app.activeJobId === (msg.job_id as string)) app.coderState = 'idle';
      break;
    }
    // Lote 193: the stopped job is running again — same branch, same workspace,
    // same conversation. Only that job changes: the transcript it already shows
    // is the one it continues from.
    case 'coder_job_resumed': {
      const job = app.coderJobs.find(j => j.id === (msg.job_id as string));
      if (job) {
        job.status = 'running';
        job.resumeError = null;
        job.pendingQuestion = null;
      }
      if (app.activeJobId === (msg.job_id as string)) app.coderState = 'running';
      break;
    }
    // ...and why it did not. The reason belongs on the job, not in the chat: the
    // workspace-gone one is what turns the Reanudar button into "start a new one".
    case 'coder_job_resume_refused': {
      const job = app.coderJobs.find(j => j.id === (msg.job_id as string));
      if (job) {
        job.resumeError = {
          code: typeof msg.code === 'string' ? msg.code : undefined,
          message: (msg.message as string) || '',
        };
      }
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
// The session the buffered text belongs to: the chat that was open when it
// arrived. The flush runs a frame later, and the user may have switched chats in
// between, so the text is checked against the open chat before it is written.
// Left as a bare global, a flush after a switch wrote one chat's thinking into the
// other (an empty assistant bubble with a thinking box that stayed there).
let _bufSid: string | null = null;
let _flushHandle: number | null = null;

/// Immediately flush any buffered streaming content without waiting for
/// the next animation frame. Called on done/error so no content is lost.
function flushStreamNow(): void {
  if (_flushHandle !== null) {
    cancelAnimationFrame(_flushHandle);
    _flushHandle = null;
  }
  drainStreamBuffers();
}

/// Adds streamed text for the open chat to the pending batch. A batch holds one
/// session: text for another session settles the pending batch first.
function bufferStream(kind: 'chunk' | 'thinking', content: string, sid: string | null): void {
  if (_bufSid !== sid && (_chunkBuf || _thinkBuf)) drainStreamBuffers();
  _bufSid = sid;
  if (kind === 'chunk') _chunkBuf += content;
  else _thinkBuf += content;
  scheduleStreamFlush();
}

function drainStreamBuffers(): void {
  const sid = _bufSid;
  const thinking = _thinkBuf;
  const chunk = _chunkBuf;
  _thinkBuf = '';
  _chunkBuf = '';
  _bufSid = null;
  if (!thinking && !chunk) return;

  // The chat that owns this text is no longer the one on screen: a switch raced
  // the frame. Its text goes to that chat's background buffer, not the open one.
  if (sid && sid !== ws.builderSessionId && app.activeChatId && sid !== app.activeChatId) {
    if (thinking) appendBackgroundStream(sid, 'thinking', thinking);
    if (chunk) appendBackgroundStream(sid, 'chunk', chunk);
    return;
  }

  if (thinking) {
    const last = ensureAssistantStreamMessage();
    last.isThinking = true;
    last.thinkingContent = (last.thinkingContent ?? '') + thinking;
    _hadThinkingInTurn = true;
    // Reasoning is something a person can see: the turn did start.
    const shownIn = _generatingSessionId ?? app.activeChatId;
    if (shownIn) _awaitingFirstAnswer.delete(shownIn);
  }
  if (chunk) {
    // Mark thinking as done the first time normal content arrives after thinking
    if (_hadThinkingInTurn) {
      const last = ensureAssistantStreamMessage();
      last.isThinkingDone = true;
    }
    // Chunk content goes through the <think> tag parser
    routeChunk(chunk);
  }
}

function scheduleStreamFlush(): void {
  if (_flushHandle === null) {
    _flushHandle = requestAnimationFrame(() => {
      _flushHandle = null;
      drainStreamBuffers();
    });
  }
}

/// Streamed text for a chat that is not open. It accumulates in that chat's
/// buffer and is merged back when the chat is reopened (see hydrateServerChatSession).
function appendBackgroundStream(sid: string, kind: 'chunk' | 'thinking', content: string): void {
  const buf = (app.chatMessages[sid] ??= []);
  appendBackgroundDelta(buf, kind, content, () => ({
    id: crypto.randomUUID(),
    role: 'assistant',
    content: '',
    timestamp: now(),
    done: false,
  }));
  app.generatingSessions.add(sid);
}

/// The open chat is about to change. Settle what is buffered for it first, then
/// stop _generatingSessionId from deciding where the stream goes: left set, it made
/// routeChunk drop a chat's chunks when you came back to it while another chat was
/// generating (reproduced). It could also send the chat you left into a new chat
/// (startNewChat clears activeChatId; read from the code, not reproduced).
/// The builder keeps its routing: its stream does not follow the chat list.
function settleOpenStream(): void {
  flushStreamNow();
  // The designers keep their own routing: their streams do not follow the chat
  // list (lote 40 added the second one).
  if (!isGeneratingBuilder() && !isGeneratingConfig()) _generatingSessionId = null;
}
setSettleOpenStream(settleOpenStream);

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
  const inDesignerStream = isGeneratingBuilder() || isGeneratingConfig();
  if (_generatingSessionId && !inDesignerStream && app.activeChatId && _generatingSessionId !== app.activeChatId) return;

  if (!inDesignerStream) {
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
    // The turn has something to show, even if this chunk was still buffered
    // when an `error` arrives: it is not a turn that never started.
    const shownIn = _generatingSessionId ?? app.activeChatId;
    if (shownIn) _awaitingFirstAnswer.delete(shownIn);
  }
}

// ── Tool approval ──────────────────────────────────────────────────────

function findToolCall(id: string) {
  for (const msg of app.messages) {
    const tc = msg.toolCalls?.find(t => t.id === id);
    if (tc) return tc;
  }
  for (const messages of [ws.builderMessages, ws.configMessages]) {
    for (const msg of messages) {
      const tc = msg.toolCalls?.find(t => t.id === id);
      if (tc) return tc;
    }
  }
  return undefined;
}

// Both used to be a bare `_socket?.send(...)`: that throws outright on a
// CONNECTING socket and no-ops on a dead one, while the optimistic UI below
// still cleared the buttons — leaving the run blocked with nothing left to
// click. Queued instead: the runtime waits server-side and survives our socket,
// so an answer that lands after the reconnect still unblocks it, and a stale id
// is simply ignored by the server.
// A paid generation rides its edit along: the card sends `payload`, the server
// hands it to the agent as `ApproveToolWithPayload`, and the tool runs what the
// person left on screen rather than what the model asked for. Everything else
// approves with no payload, as before.
export function approveTool(id: string, payload?: Record<string, unknown>): void {
  sendSocketMessage(
    payload ? { type: 'approve_tool_execution', id, payload } : { type: 'approve_tool_execution', id },
    { queue: true },
  );
  // Optimistic: clear requires_approval so buttons disappear immediately
  const tc = findToolCall(id);
  if (tc) tc.requires_approval = false;
}

export function rejectTool(id: string): void {
  sendSocketMessage({ type: 'reject_tool_execution', id }, { queue: true });
  const tc = findToolCall(id);
  if (tc) { tc.status = 'error'; tc.requires_approval = false; }
}

/// Open the configuration designer's chat for `mode` («Añadir con ayuda»).
///
/// The session id comes from the server: it is the name the draft and the
/// secret field are filed under, and inventing it here would leave a reload
/// looking at a draft nobody wrote.
export async function openConfigDesignerSession(): Promise<string | null> {
  ws.configMessages = [];
  ws.configGenerating = false;
  ws.configDraft = null;
  try {
    const res = await serverFetch('/api/config-designer-sessions', { method: 'POST' });
    if (!res.ok) return null;
    const body = await res.json();
    const sessionId = (body?.session_id as string | undefined)?.trim();
    if (!sessionId) return null;
    ws.configSessionId = sessionId;
    ws.configDraft = body?.draft ?? null;
    return sessionId;
  } catch {
    return null;
  }
}

/// One message to the configuration designer. Same plumbing as the agent
/// designer's turn, with `config_designer: true` so the server composes its
/// prompt, its five tools and its key filter.
export function sendConfigChatMessage(content: string): void {
  const sessionId = ws.configSessionId;
  if (!sessionId) return;

  _inThinking = false;
  _hadThinkingInTurn = false;
  _thinkTagBuffer = '';
  _needsAssistantRollover = false;

  const messageId = crypto.randomUUID();
  // The person's own message is painted with any key-shaped text taken out,
  // by the same shapes the server uses before the model reads it: what reaches
  // the screen and what reaches the model agree. The bubble shows `••••` where
  // the key was and a button that teaches it (lote 222), so the raw text stays
  // with the message — in this browser only; the server keeps the session log
  // with the key out either way. The server gets the words as typed and does
  // its own filtering; a list that drifts is caught by `configDesigner.test.ts`.
  const masked = maskKeyShapes(content);
  ws.configMessages.push({
    id: messageId,
    role: 'user',
    content: masked.text,
    unmasked: masked.holes > 0 ? content : undefined,
    timestamp: now(),
  });

  _generatingSessionId = sessionId;
  ws.configGenerating = true;

  sendUserFrame({
    messageId,
    scope: 'config',
    sessionId,
    ownsGenerating: true,
    payload: {
      type: 'message',
      content,
      session_id: sessionId,
      surface: 'web',
      workload: 'chat',
      ephemeral: true,
      config_designer: true,
    },
  });
}

export function sendBuilderChatMessage(content: string, projectSlug: string): void {
  // The socket state is no longer a reason to bail: it used to return here and
  // the designer's message vanished without a word. Only a missing session is
  // fatal now — there is nothing to address the turn to.
  const sessionId = ws.builderSessionId;
  if (!sessionId) return;

  _inThinking = false;
  _hadThinkingInTurn = false;
  _thinkTagBuffer = '';
  _needsAssistantRollover = false;

  const messageId = crypto.randomUUID();
  ws.builderMessages.push({
    id: messageId,
    role: 'user',
    content,
    timestamp: now(),
  });

  _generatingSessionId = sessionId;
  ws.builderGenerating = true;

  sendUserFrame({
    messageId,
    scope: 'builder',
    sessionId,
    ownsGenerating: true,
    payload: {
      type: 'message',
      content,
      session_id: sessionId,
      surface: 'web',
      workload: 'chat',
      ephemeral: true,
      builder_mode: true,
      // The project is how the designer reads the documents and the agents it
      // has to talk about (`list_knowledge`, `list_project_agents`). The draft
      // is not sent: the server holds it (DA2).
      project: projectSlug,
    },
  });
}

function now(): string {
  return new Date().toLocaleTimeString('es-ES', { hour: '2-digit', minute: '2-digit' });
}
