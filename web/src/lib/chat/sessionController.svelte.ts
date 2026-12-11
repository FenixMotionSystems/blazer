import { app } from '$lib/stores/app.svelte';
import { answerAgentQuestion, sendChatMessage, stopGeneration } from '$lib/stores/ws.svelte';
import type { ChatController } from './types';
import type { Attachment } from '$lib/types';
import type { InjectionDelivery } from '$lib/messageQueue';

export function createSessionController(): ChatController {
  const question = () => (app.activeChatId ? app.pendingQuestions[app.activeChatId] : undefined);
  return {
    get messages() { return app.messages; },
    get status() { return app.isGenerating ? 'running' : 'idle'; },
    mode: 'interactive',
    get canSend() { return !app.isGenerating || Boolean(question()); },
    get pendingQuestion() { return question()?.text ?? null; },
    send(text: string, attachments: Attachment[] = [], opts: { delivery?: InjectionDelivery } = {}) {
      // While the agent waits on ask_user, what is typed is the answer.
      if (question() && app.activeChatId) {
        answerAgentQuestion(app.activeChatId, text);
        return;
      }
      // Going on without answering lets the skill proposal lapse.
      if (app.activeChatId) delete app.skillProposals[app.activeChatId];
      sendChatMessage(text, attachments, opts);
    },
    stop() { stopGeneration(); },
  };
}
