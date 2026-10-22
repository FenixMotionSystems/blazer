import { app } from '$lib/stores/app.svelte';
import { sendChatMessage, stopGeneration } from '$lib/stores/ws.svelte';
import type { ChatController } from './types';
import type { Attachment } from '$lib/types';

export function createSessionController(): ChatController {
  return {
    get messages() { return app.messages; },
    get status() { return app.isGenerating ? 'running' : 'idle'; },
    mode: 'interactive',
    get canSend() { return !app.isGenerating; },
    pendingQuestion: null,
    send(text: string, attachments: Attachment[] = [], opts: { steer?: boolean } = {}) {
      sendChatMessage(text, attachments, opts);
    },
    stop() { stopGeneration(); },
  };
}
