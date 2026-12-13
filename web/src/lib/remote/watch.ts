// Following a session that runs on the person's computer.
//
// The browser receives exactly what it receives for a chat living on the
// server (crates/blazer-common/src/protocol.rs): a `session_loaded` snapshot,
// then chunks, tools, questions and `done`, plus `remote_state_changed` and
// `remote_order_rejected`. This module turns those frames into the same
// ChatMessages the ordinary pane draws, so following a remote session needs no
// second renderer — and it stays pure, so the wording and the ordering are
// pinned by tests instead of by looking at a screenshot.
//
// What this module does NOT do: open sockets or send orders. `$lib/stores/remote.svelte`
// owns the two connections; here there is only what a frame does to the view.

import type { ChatMessage, ToolCall } from '$lib/types';
import { questionFromWire, type AgentQuestion } from '$lib/askUser';
import { mapWireMessages, type WireChatMessage } from '$lib/chat/wireMessages';
import type { TranslationKey } from '$lib/i18n';
import { asRemoteState, type RemoteSessionRow, type RemoteState } from './sessions';

/** The session's modes, in the order the TUI's picker shows them. The strings
 *  are what `set_permission_mode` takes (crates/blazer-client/src/tui/session_mode.rs). */
export const REMOTE_MODES = ['ask', 'edit', 'auto', 'yolo', 'plan', 'chat'] as const;
export type RemoteMode = (typeof REMOTE_MODES)[number];

export interface RemoteView {
  id: string;
  title: string;
  /** The computer's name, as the first frame says it. */
  machine: string;
  workspace: string;
  /** The model the owner is on (`muse-ember-1.1:free`), small in the header.
   *  Empty until the first frame: only that computer knows it. */
  model: string;
  connected: boolean;
  state: RemoteState;
  mode: RemoteMode;
  messages: ChatMessage[];
  /** The question the session is waiting on, if any. */
  question: AgentQuestion | null;
  /** True until the first snapshot arrives. */
  loading: boolean;
}

/** The words this module puts on screen, already in the person's language. */
export interface RemoteLabels {
  orderRejected: string;
  modeChangedTo: string;
  ownerGone: string;
  /** The two sentences a stored cut turn is worded with (lote 219). */
  turnCutProvider: string;
  turnCutOutputLimit: string;
}

export interface RemoteContext {
  labels: RemoteLabels;
  /** A stored or fresh timestamp, as the bubble's short label. */
  clock: (timestamp: string) => string;
  /** A fresh message id. */
  newId: () => string;
}

export function emptyRemoteView(id: string): RemoteView {
  return {
    id,
    title: '',
    machine: '',
    workspace: '',
    model: '',
    connected: true,
    state: 'idle',
    mode: 'chat',
    messages: [],
    question: null,
    loading: true,
  };
}

/** A pane that is about to be opened, saying what the list already knows: the
 *  title, the computer, what it was doing. The snapshot replaces it when it
 *  arrives; without one (owner gone) the pane is still not nameless. */
export function viewFromRow(row: RemoteSessionRow): RemoteView {
  return {
    ...emptyRemoteView(row.id),
    title: row.title,
    machine: row.machine,
    workspace: row.workspace,
    state: row.state,
    connected: row.connected,
  };
}

/** How long a page may stay hidden before the socket it holds stops being
 *  trusted. A phone freezes a backgrounded tab: the socket is not closed, it
 *  is just not read, and the network may have moved on (wifi to mobile data)
 *  without either end noticing. Coming back from that, the conversation has to
 *  be asked for again — the server keeps no copy of it while the owner is
 *  there, so only a fresh snapshot tells the truth. */
export const FROZEN_WATCH_MS = 30_000;

/** The `readyState` of a socket that is up. `WebSocket.OPEN` without a socket
 *  at all — nothing followed here — is spelled the same on purpose. */
const SOCKET_OPEN = 1;

/** Whether the watch socket has to be opened again when the page comes back:
 *  one that is not open is dead, and one that stayed open through a long
 *  freeze may be half-open on a network that changed while the phone slept. */
export function shouldReopenWatch(readyState: number, hiddenForMs: number): boolean {
  if (readyState !== SOCKET_OPEN) return true;
  return hiddenForMs >= FROZEN_WATCH_MS;
}

/** The mode the TUI's picker would show for a name from the wire. The agent
 *  speaks permission names (`accept_edits`); the picker speaks short ones. */
export function remoteModeFromWire(value: unknown): RemoteMode | null {
  switch (value) {
    case 'ask':
      return 'ask';
    case 'edit':
    case 'accept_edits':
      return 'edit';
    case 'auto':
    case 'bypass_permissions':
      return 'auto';
    case 'yolo':
      return 'yolo';
    case 'plan':
      return 'plan';
    case 'chat':
    case 'default':
      return 'chat';
    default:
      return null;
  }
}

export function modeLabelKey(mode: RemoteMode): TranslationKey {
  switch (mode) {
    case 'ask':
      return 'remoteModeAsk';
    case 'edit':
      return 'remoteModeEdit';
    case 'auto':
      return 'remoteModeAuto';
    case 'yolo':
      return 'remoteModeYolo';
    case 'plan':
      return 'remoteModePlan';
    default:
      return 'remoteModeChat';
  }
}

function text(value: unknown): string {
  return typeof value === 'string' ? value : '';
}

/** Where a chunk or a tool belongs: the bubble still being written, or a new one. */
function openAssistant(view: RemoteView, ctx: RemoteContext): { messages: ChatMessage[]; index: number } {
  const messages = view.messages;
  const index = messages.length - 1;
  const current = messages[index];
  if (current && current.role === 'assistant' && !current.done) {
    return { messages, index };
  }
  const fresh: ChatMessage = {
    id: ctx.newId(),
    role: 'assistant',
    content: '',
    timestamp: ctx.clock(new Date().toISOString()),
    done: false,
  };
  return { messages: [...messages, fresh], index: index + 1 };
}

function notice(view: RemoteView, ctx: RemoteContext, content: string): RemoteView {
  const message: ChatMessage = {
    id: ctx.newId(),
    role: 'system',
    content,
    timestamp: ctx.clock(new Date().toISOString()),
    done: true,
    kind: 'skill_notice',
  };
  return { ...view, messages: [...view.messages, message] };
}

/** Mark the tool with this id (wherever it is) as this turn's answer to it. */
function updateTool(view: RemoteView, id: string, patch: Partial<ToolCall>): RemoteView | null {
  for (let index = view.messages.length - 1; index >= 0; index -= 1) {
    const message = view.messages[index];
    const tools = message.toolCalls;
    if (!tools?.some((tool) => tool.id === id)) continue;
    const messages = [...view.messages];
    messages[index] = {
      ...message,
      toolCalls: tools.map((tool) => (tool.id === id ? { ...tool, ...patch } : tool)),
    };
    return { ...view, messages };
  }
  return null;
}

/** The person's own message, before the session has said anything about it:
 *  the owner does not echo what was typed elsewhere. */
export function withUserMessage(view: RemoteView, content: string, ctx: RemoteContext): RemoteView {
  const body = content.trim();
  if (!body) return view;
  const message: ChatMessage = {
    id: ctx.newId(),
    role: 'user',
    content: body,
    timestamp: ctx.clock(new Date().toISOString()),
    done: true,
  };
  return { ...view, messages: [...view.messages, message] };
}

/** The question was answered here (or elsewhere): take the card away. */
export function clearQuestion(view: RemoteView, id?: string): RemoteView {
  if (!view.question) return view;
  if (id && view.question.id && view.question.id !== id) return view;
  return { ...view, question: null };
}

/** The person decided on a permission here: the buttons go away at once, and a
 *  rejection says so until the session's own tool result replaces the note. */
export function withToolDecision(
  view: RemoteView,
  id: string,
  decision: 'approve' | 'reject',
  rejectedText: string,
): RemoteView {
  const patch = decision === 'approve'
    ? { requires_approval: false }
    : { requires_approval: false, status: 'error' as const, output: rejectedText };
  return updateTool(view, id, patch) ?? view;
}

/** The mode is on its way to the session; show it at once rather than snapping
 *  back while the owner confirms. */
export function withMode(view: RemoteView, mode: RemoteMode): RemoteView {
  return { ...view, mode };
}

/** One frame from the watch socket. Returns a new view; never mutates. */
export function reduceRemoteFrame(
  view: RemoteView,
  frame: Record<string, unknown>,
  ctx: RemoteContext,
): RemoteView {
  switch (frame.type) {
    case 'session_loaded': {
      const session = (frame.session ?? {}) as Record<string, unknown>;
      const messages = Array.isArray(frame.messages)
        ? mapWireMessages(frame.messages as WireChatMessage[], ctx.clock, {
            provider: ctx.labels.turnCutProvider,
            outputLimit: ctx.labels.turnCutOutputLimit,
          })
        : [];
      return {
        ...view,
        title: text(session.name) || view.title,
        machine: text(session.machine) || view.machine,
        workspace: text(session.workspace) || view.workspace,
        // Only the computer that owns the session knows its model, and it says
        // so in this frame: a header with no model is a header with nothing to
        // show, never a blank line with a label.
        model: text(session.model) || view.model,
        connected: session.connected !== false,
        state: asRemoteState(session.state),
        mode: remoteModeFromWire(session.mode) ?? view.mode,
        messages,
        question: null,
        loading: false,
      };
    }

    case 'chunk': {
      const content = text(frame.content);
      if (!content) return view;
      const { messages, index } = openAssistant(view, ctx);
      const current = messages[index];
      messages[index] = {
        ...current,
        content: current.content + content,
        isThinkingDone: current.thinkingContent ? true : current.isThinkingDone,
      };
      return { ...view, messages };
    }

    case 'thinking': {
      const content = text(frame.content);
      if (!content) return view;
      const { messages, index } = openAssistant(view, ctx);
      const current = messages[index];
      messages[index] = {
        ...current,
        thinkingContent: (current.thinkingContent ?? '') + content,
        isThinking: true,
      };
      return { ...view, messages };
    }

    case 'tool_request': {
      const id = text(frame.id);
      if (!id) return view;
      const { messages, index } = openAssistant(view, ctx);
      const current = messages[index];
      const tool: ToolCall = {
        id,
        name: text(frame.name) || 'tool',
        args: JSON.stringify(frame.args ?? {}),
        status: 'running',
        requires_approval: frame.requires_approval === true,
        risk_warning: typeof frame.risk_warning === 'string' ? frame.risk_warning : undefined,
      };
      // The bubble closes with the call: what the session says after the tool
      // is a new step, not more of the sentence that announced it.
      messages[index] = { ...current, toolCalls: [...(current.toolCalls ?? []), tool], done: true };
      return { ...view, messages };
    }

    case 'tool_result': {
      const id = text(frame.id);
      if (!id) return view;
      const output = text(frame.output);
      const success = frame.success !== false;
      return (
        updateTool(view, id, {
          status: success ? 'done' : 'error',
          output: output || (typeof frame.error === 'string' ? frame.error : ''),
          requires_approval: false,
        }) ?? view
      );
    }

    case 'ask_user_question': {
      const asked = questionFromWire(frame);
      if (!asked) return view;
      // The question closes the bubble it was asked from: what comes after the
      // answer is the next step, and it must not glue itself to the asking.
      const messages = [...view.messages];
      const index = messages.length - 1;
      const current = messages[index];
      if (current?.role === 'assistant' && !current.done) {
        messages[index] = { ...current, done: true, isThinking: false, isThinkingDone: true };
      }
      return { ...view, messages, question: asked.question, state: 'waiting_answer' };
    }

    case 'done': {
      const index = view.messages.length - 1;
      const current = view.messages[index];
      if (!current || current.role !== 'assistant') return view;
      const messages = [...view.messages];
      messages[index] = { ...current, done: true, isThinking: false, isThinkingDone: true };
      return { ...view, messages };
    }

    case 'remote_state_changed': {
      const state = asRemoteState(frame.state);
      const next = { ...view, state };
      // Out of "waiting for an answer" means the answer exists — here or on
      // another screen. Either way the card is stale.
      return state === 'waiting_answer' ? next : clearQuestion(next);
    }

    case 'remote_order_rejected': {
      const id = text(frame.id);
      const reason = ctx.labels.orderRejected;
      const marked = id
        ? updateTool(view, id, { status: 'error', output: reason, requires_approval: false }) ?? view
        : view;
      return notice(clearQuestion(marked, id), ctx, reason);
    }

    case 'permission_mode_changed': {
      const mode = remoteModeFromWire(frame.mode);
      if (!mode) return view;
      return notice({ ...view, mode }, ctx, `${ctx.labels.modeChangedTo} ${mode}`);
    }

    case 'error': {
      const message = text(frame.message);
      if (message.includes('owner is not connected')) {
        return notice({ ...view, connected: false, state: 'idle' }, ctx, ctx.labels.ownerGone);
      }
      return message ? notice(view, ctx, message) : view;
    }

    case 'skill_notice': {
      const body = text(frame.text);
      return body ? notice(view, ctx, body) : view;
    }

    default:
      // user_message_delivered, compacting, compacted…: nothing the pane draws.
      return view;
  }
}
