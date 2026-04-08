import type { ChatMessage } from '$lib/types';
import { app } from './app.svelte';
import { conn } from './connection.svelte';

export type WsStatus = 'idle' | 'connecting' | 'connected' | 'error' | 'closed';

export const ws = $state({
  status: 'idle' as WsStatus,
});

let _socket: WebSocket | null = null;
// Tracks whether the current stream is inside a <think>…</think> block.
// Reset on every new user message so it never leaks between turns.
let _inThinking = false;

export function connectWs(): void {
  if (_socket?.readyState === WebSocket.OPEN) return;

  const url = conn.config.serverUrl
    .replace(/^http/, 'ws')
    .replace(/\/$/, '') + '/ws/chat';

  ws.status = 'connecting';
  _socket = new WebSocket(url);

  _socket.onopen  = () => { ws.status = 'connected'; };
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

export function sendChatMessage(content: string, attachments: unknown[] = []): void {
  if (_socket?.readyState !== WebSocket.OPEN) {
    // Not connected — optimistically add user message but flag error
    addUserMessage(content, attachments);
    app.isGenerating = false;
    return;
  }
  _inThinking = false; // reset thinking state for new turn
  addUserMessage(content, attachments);
  _socket.send(JSON.stringify({
    type:       'message',
    content,
    session_id: app.activeChatId ?? '',
    attachments,
  }));
  app.isGenerating = true;
}

// ── Internal helpers ──────────────────────────────────────────────────

function addUserMessage(content: string, attachments: unknown[]) {
  app.messages.push({
    id:        crypto.randomUUID(),
    role:      'user',
    content,
    timestamp: now(),
    // attachments cast — caller is responsible for shape
    attachments: attachments.length ? (attachments as ChatMessage['attachments']) : undefined,
  } satisfies ChatMessage);
}

function handleMessage(msg: Record<string, unknown>): void {
  switch (msg.type as string) {

    case 'chunk': {
      routeChunk(msg.content as string);
      break;
    }

    case 'thinking': {
      const last = app.messages.at(-1);
      if (last?.role === 'assistant') {
        last.isThinking = true;
        last.thinkingContent = (last.thinkingContent ?? '') + (msg.content as string);
      }
      break;
    }

    case 'tool_request': {
      const last = app.messages.at(-1);
      if (last?.role === 'assistant') {
        (last.toolCalls ??= []).push({
          id:                msg.id as string,
          name:              msg.name as string,
          args:              JSON.stringify(msg.args),
          status:            'running',
          requires_approval: (msg.requires_approval as boolean) ?? false,
        });
      }
      break;
    }

    case 'tool_result': {
      const last = app.messages.at(-1);
      const tc = last?.toolCalls?.find(t => t.id === (msg.id as string));
      if (tc) {
        tc.status = msg.error ? 'error' : 'done';
        if (msg.output) tc.output = msg.output as string;
      }
      break;
    }

    case 'done': {
      const last = app.messages.at(-1);
      if (last?.role === 'assistant') last.done = true;
      app.isGenerating = false;
      // Update session title from first exchange if new session
      if (app.chatSessions.length === 0 || !app.activeChatId) {
        const id = crypto.randomUUID();
        const firstUser = app.messages.find(m => m.role === 'user');
        app.chatSessions.unshift({
          id,
          title:  firstUser?.content.slice(0, 60) ?? 'New conversation',
          lastAt: 'now',
        });
        app.activeChatId = id;
      }
      break;
    }

    case 'error': {
      app.isGenerating = false;
      break;
    }
  }
}

// ── <think> tag stream parser ──────────────────────────────────────────
// Routes raw chunk text to msg.content or msg.thinkingContent based on
// whether we're currently inside a <think>…</think> block.

function routeChunk(raw: string): void {
  // Ensure there's an open assistant message to write into
  let msg = app.messages.at(-1);
  if (!msg || msg.role !== 'assistant' || msg.done) {
    const newMsg: ChatMessage = {
      id: crypto.randomUUID(), role: 'assistant',
      content: '', timestamp: now(),
    };
    app.messages.push(newMsg);
    msg = app.messages.at(-1)!;
  }

  let rest = raw;
  while (rest.length > 0) {
    if (!_inThinking) {
      const idx = rest.indexOf('<think>');
      if (idx === -1) {
        // No tag → pure content
        msg.content += rest;
        break;
      }
      // Content before the tag
      if (idx > 0) msg.content += rest.slice(0, idx);
      _inThinking = true;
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
