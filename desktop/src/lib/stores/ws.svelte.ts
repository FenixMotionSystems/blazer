import type { Attachment, ChatMessage } from '$lib/types';
import {
  app,
  fetchGithubAccounts,
  hydrateServerChatSession,
  replaceChatSessions,
  removeChatSession,
  setChatSessionMetadata,
  updateActiveChatSession,
} from './app.svelte';
import { conn, directBaseUrl, isServerMode as isServerConnectionMode, openAiCompatUrl } from './connection.svelte';
import { buildPromptProfile } from '$lib/promptProfiles';
import { notifier } from './notification.svelte';

export type WsStatus = 'idle' | 'connecting' | 'connected' | 'error' | 'closed';

export const ws = $state({
  status: 'idle' as WsStatus,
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
// When the agent emits a tool request, the next streamed thinking/content should
// start a fresh assistant message so reasoning after tools doesn't collapse into
// the previous pre-tool block.
let _needsAssistantRollover = false;

function defaultSessionTitle(): string {
  return app.locale === 'en' ? 'New conversation' : 'Nueva conversación';
}

function normalizeWhitespace(text: string): string {
  return text.replace(/\s+/g, ' ').trim();
}

function truncate(text: string, maxChars: number): string {
  const normalized = normalizeWhitespace(text);
  if (normalized.length <= maxChars) return normalized;
  return `${normalized.slice(0, maxChars).trim()}…`;
}

function rollingContextSummary(omitted: ChatMessage[]): { role: 'assistant'; content: string } | null {
  if (omitted.length === 0) return null;

  const header = app.locale === 'en'
    ? `[Rolling context summary: ${omitted.length} earlier messages compressed in-place]`
    : `[Resumen dinámico de contexto: ${omitted.length} mensajes anteriores comprimidos en la misma sesión]`;
  const lines = [header];

  for (const message of omitted.slice(-6)) {
    const snippet = truncate(message.content, 160);
    if (!snippet) continue;
    const role = message.role === 'assistant'
      ? (app.locale === 'en' ? 'assistant' : 'asistente')
      : (app.locale === 'en' ? 'user' : 'usuario');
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
    result.push({
      role: message.role,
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
  timestamp: string;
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
  return {
    id: session.id,
    title: session.name,
    preview: session.preview ?? '',
    lastAt: session.updated_at || now(),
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
  if (_socket?.readyState !== WebSocket.OPEN) return;
  _socket.send(JSON.stringify(payload));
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

  const response = await fetch(`${conn.config.serverUrl.replace(/\/$/, '')}/api/backend/complete`, {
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
  const shouldResummarize = !session?.preview || session.preview === truncate(firstAssistant.content, 120);
  if (!shouldRetitle && !shouldResummarize) return;

  _labelingSessions.add(sessionId);
  try {
    const system = app.locale === 'en'
      ? 'You generate chat metadata. Return EXACTLY this XML and nothing else: <META><TITLE>short chat title, 2 to 6 words, no quotes</TITLE><SUMMARY>one-line summary, max 90 characters</SUMMARY></META>'
      : 'Generas metadatos de conversación. Devuelve EXACTAMENTE este XML y nada más: <META><TITLE>título corto del chat, 2 a 6 palabras, sin comillas</TITLE><SUMMARY>resumen de una sola línea, máximo 90 caracteres</SUMMARY></META>';
    const prompt = app.locale === 'en'
      ? `User asked:\n${truncate(firstUser.content, 500)}\n\nAssistant replied:\n${truncate(firstAssistant.content, 700)}`
      : `El usuario preguntó:\n${truncate(firstUser.content, 500)}\n\nEl asistente respondió:\n${truncate(firstAssistant.content, 700)}`;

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
      preview: summary || truncate(firstAssistant.content, 120),
    });
    updateServerSessionMetadata(
      sessionId,
      title || rawFallbackTitle || defaultSessionTitle(),
      summary || truncate(firstAssistant.content, 120),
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

  const url = conn.config.serverUrl
    .replace(/^http/, 'ws')
    .replace(/\/$/, '') + '/ws/chat';

  ws.status = 'connecting';
  _socket = new WebSocket(url);

  _socket.onopen  = () => {
    ws.status = 'connected';
    _pendingInitialSessionLoad = true;
    requestSessionList();
  };
  _socket.onclose = () => { ws.status = 'closed'; _socket = null; };
  _socket.onerror = () => { ws.status = 'error'; };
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
  if (app.isGenerating) {
    if (conn.config.mode === 'server' && _socket?.readyState === WebSocket.OPEN) {
      _socket.send(JSON.stringify({ type: 'stop_generation', session_id: app.activeChatId ?? '' }));
    }
    const last = app.messages.at(-1);
    if (last && last.role === 'assistant') last.done = true;
    app.isGenerating = false;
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
    }));
    return;
  }

  _inThinking = false; // reset thinking state for new turn
  _hadThinkingInTurn = false;
  _needsAssistantRollover = false;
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
  }));
  app.isGenerating = true;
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
  app.messages.push(message);
  return message;
}

function ensureAssistantStreamMessage(): ChatMessage {
  let message = app.messages.at(-1);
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
  const msgSessionId = msg.session_id as string | undefined;
  const isActiveSession = !msgSessionId || msgSessionId === app.activeChatId;

  switch (msg.type as string) {

    case 'chunk': {
      if (msgSessionId && msgSessionId !== app.activeChatId) {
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
      let last = app.messages.at(-1);
      const shouldSplitAssistant =
        !last
        || last.role !== 'assistant'
        || Boolean(last.content.trim().length)
        || Boolean((last.thinkingContent ?? '').trim().length);
      
      if (shouldSplitAssistant && last) {
        last.done = true;
      }
      if (shouldSplitAssistant) {
        last = addAssistantMessage();
      }
      (last.toolCalls ??= []).push({
        id:                msg.id as string,
        name:              msg.name as string,
        args:              JSON.stringify(msg.args),
        status:            'running',
        requires_approval: (msg.requires_approval as boolean) ?? false,
      });
      last.done = true;
      _inThinking = false;
      _needsAssistantRollover = true;

      if ((msg.requires_approval as boolean) ?? false) {
        void notifier.notifyActionRequired(
          app.locale === 'en'
            ? `Tool "${msg.name}" requires your approval before running.`
            : `La herramienta "${msg.name}" requiere tu aprobación antes de ejecutarse.`
        );
      }
      break;
    }

    case 'tool_result': {
      if (!isActiveSession) break;
      const targetMessage = [...app.messages]
        .reverse()
        .find((entry) => entry.role === 'assistant' && entry.toolCalls?.some(t => t.id === (msg.id as string)));
      const tc = targetMessage?.toolCalls?.find(t => t.id === (msg.id as string));
      if (tc) {
        tc.status = msg.error ? 'error' : 'done';
        if (msg.output) tc.output = msg.output as string;
      }
      break;
    }

    case 'done': {
      // Flush any remaining buffered content before marking stream complete
      flushStreamNow();
      if (msgSessionId) app.generatingSessions.delete(msgSessionId);
      if (!isActiveSession) break;
      const last = app.messages.at(-1);
      if (last?.role === 'assistant') last.done = true;
      app.isGenerating = false;
      updateActiveChatSession();
      void maybeGenerateSessionMetadata(app.activeChatId);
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
      replaceChatSessions([
        mapWireSession(session),
        ...app.chatSessions.filter((entry) => entry.id !== session.id),
      ]);
      break;
    }

    case 'session_updated': {
      const session = msg.session as WireSession | undefined;
      if (!session) break;
      setChatSessionMetadata(session.id, {
        title: session.name,
        preview: session.preview ?? '',
      });
      if (session.id === app.activeChatId) {
        requestLoadSession(session.id);
      }
      break;
    }

    case 'session_deleted': {
      if (typeof msg.id === 'string') {
        removeChatSession(msg.id);
      }
      break;
    }

    case 'error': {
      flushStreamNow();
      if (msgSessionId) app.generatingSessions.delete(msgSessionId);
      if (!isActiveSession) break;
      app.isGenerating = false;
      updateActiveChatSession();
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
        if (text && !text.startsWith('[tool:')) {
          job.agentMessages = [...job.agentMessages, text];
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
      }
      if (app.activeJobId === (msg.job_id as string)) app.coderState = 'idle';
      break;
    }
    case 'coder_job_error': {
      const job = app.coderJobs.find(j => j.id === (msg.job_id as string));
      if (job) job.status = { type: 'error', message: msg.message as string };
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
// whether we're currently inside a <think>…</think> block.

function routeChunk(raw: string): void {
  // If user changed active chat during generation, drop incoming chunks
  if (_generatingSessionId && _generatingSessionId !== app.activeChatId) return;

  // Ensure there's an open assistant message to write into
  let msg = ensureAssistantStreamMessage();

  let rest = raw;
  while (rest.length > 0) {
    if (!_inThinking) {
      const idx = rest.indexOf('<think>');
      if (idx === -1) {
        // No tag → pure content
        if (!msg.content) {
          rest = rest.replace(/^\s*\n+/, '');
        }
        // Mark thinking as done the first time real content follows a think block
        if (_hadThinkingInTurn && !msg.isThinkingDone) {
          msg.isThinkingDone = true;
        }
        msg.content += rest;
        break;
      }
      // Content before the tag
      if (idx > 0) {
        let prefix = rest.slice(0, idx);
        if (!msg.content) {
          prefix = prefix.replace(/^\s*\n+/, '');
        }
        if (_hadThinkingInTurn && !msg.isThinkingDone) {
          msg.isThinkingDone = true;
        }
        msg.content += prefix;
      }
      _inThinking = true;
      _hadThinkingInTurn = true;
      msg.isThinking = true;
      rest = rest.slice(idx + 7); // skip '<think>'
    } else {
      const idx = rest.indexOf('</think>');
      if (idx === -1) {
        // Still inside think block
        msg.thinkingContent = (msg.thinkingContent ?? '') + rest;
        break;
      }
      msg.thinkingContent = (msg.thinkingContent ?? '') + rest.slice(0, idx);
      _inThinking = false;
      rest = rest.slice(idx + 8); // skip '</think>'
    }
  }
}

// ── Tool approval ──────────────────────────────────────────────────────

export function approveTool(id: string): void {
  _socket?.send(JSON.stringify({ type: 'approve_tool_execution', id }));
  // Optimistic: clear requires_approval so buttons disappear immediately
  for (const msg of app.messages) {
    const tc = msg.toolCalls?.find(t => t.id === id);
    if (tc) { tc.requires_approval = false; break; }
  }
}

export function rejectTool(id: string): void {
  _socket?.send(JSON.stringify({ type: 'reject_tool_execution', id }));
  for (const msg of app.messages) {
    const tc = msg.toolCalls?.find(t => t.id === id);
    if (tc) { tc.status = 'error'; tc.requires_approval = false; break; }
  }
}

function now(): string {
  return new Date().toLocaleTimeString('es-ES', { hour: '2-digit', minute: '2-digit' });
}
