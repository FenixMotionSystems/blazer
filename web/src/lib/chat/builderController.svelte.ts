import {
  ws,
  sendBuilderChatMessage,
  sendConfigChatMessage,
  stopGeneration,
} from '$lib/stores/ws.svelte';
import type { ChatController } from './types';
import type { ChatMessage, Attachment } from '$lib/types';

export function createBuilderDesignerController(getProject: () => string): ChatController {
  return {
    get messages() { return ws.builderMessages as ChatMessage[]; },
    get status() { return ws.builderGenerating ? 'running' : 'idle'; },
    mode: 'interactive',
    get canSend() { return !ws.builderGenerating; },
    pendingQuestion: null,
    send(text: string, _a: Attachment[] = []) {
      // The project, not the draft: the draft is the server's since DA2.
      sendBuilderChatMessage(text, getProject());
    },
    stop() { stopGeneration(); },
  };
}

/// The configuration designer's chat («Añádeme este modelo»). Same pane as the
/// agent builder's, with its own messages: the server keeps the draft and this
/// only moves words.
export function createConfigDesignerController(): ChatController {
  return {
    get messages() { return ws.configMessages as ChatMessage[]; },
    get status() { return ws.configGenerating ? 'running' : 'idle'; },
    mode: 'interactive',
    get canSend() { return !ws.configGenerating; },
    pendingQuestion: null,
    send(text: string, _a: Attachment[] = []) {
      sendConfigChatMessage(text);
    },
    stop() { stopGeneration(); },
  };
}

export function createBuilderPreviewController(opts: {
  getMessages: () => ChatMessage[];
  getStatus: () => 'idle' | 'running';
  send: (text: string) => void;
}): ChatController {
  return {
    get messages() { return opts.getMessages(); },
    get status() { return opts.getStatus() === 'running' ? 'running' : 'idle'; },
    mode: 'interactive',
    get canSend() { return opts.getStatus() === 'idle'; },
    pendingQuestion: null,
    send(text: string, _a: Attachment[] = []) {
      opts.send(text);
    },
    stop() {},
  };
}
