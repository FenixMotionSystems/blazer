import type { ChatController } from './types';
import type { CoderJob, Attachment } from '$lib/types';
import { cancelCoderJob, steerCoderJob, answerCoderQuestion } from '$lib/stores/ws.svelte';
import { app } from '$lib/stores/app.svelte';
import { copyFor } from '$lib/i18n';
import { coderComposerKey } from '$lib/coderComposer';

// The progress-string → ChatMessage mapping lives in the plain (non-rune)
// `coderMessages.ts` so it can be unit-tested without pulling in `ws.svelte`
// (and its `$state`) just to reach a pure function.
import { coderMessagesToChat } from './coderMessages';

export function createCoderJobController(job: CoderJob): ChatController {
  return {
    get messages() { return coderMessagesToChat(job.agentMessages, job.task, job.status, app.locale); },
    get status() {
      const s = job.status;
      if (s === 'cloning' || s === 'running') return 'running';
      if (typeof s === 'object' && s.type === 'error') return 'error';
      return 'done';
    },
    mode: 'observe',
    get canSend() { return job.status === 'running' || job.status === 'cloning'; },
    get pendingQuestion() { return job.pendingQuestion ?? null; },
    // The box says what this job takes: a clarification while it works, the
    // answer while it waits, and the truth once the pipeline that reads the
    // injection channel has returned (batch 167).
    get placeholder() {
      return copyFor(app.locale)[coderComposerKey(job.status, job.pendingQuestion)];
    },
    send(text: string, _a: Attachment[] = []) {
      // By job, not by session: two jobs can share a session, and the order has
      // to land on the one on screen (2026-11-30, §4.1 step 6).
      if (job.pendingQuestion) answerCoderQuestion(job.id, text);
      else steerCoderJob(job.id, text);
    },
    stop() { cancelCoderJob(job.id); },
  };
}
