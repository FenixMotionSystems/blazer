import { ws, sendBuilderChatMessage, stopGeneration } from '$lib/stores/ws.svelte';
import type { ChatController } from './types';
import type { ChatMessage, Attachment } from '$lib/types';

export function createBuilderDesignerController(getDraft: () => any): ChatController {
  return {
    get messages() { return ws.builderMessages as ChatMessage[]; },
    get status() { return ws.builderGenerating ? 'running' : 'idle'; },
    mode: 'interactive',
    get canSend() { return !ws.builderGenerating; },
    pendingQuestion: null,
    send(text: string, _a: Attachment[] = []) {
      sendBuilderChatMessage(text, getDraft());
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
