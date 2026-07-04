import type { ChatController } from './types';
import type { CoderJob, Attachment, ChatMessage } from '$lib/types';
import { cancelCoderJob, steerCoderJob, answerCoderQuestion } from '$lib/stores/ws.svelte';

/** Map a coder job's progress strings into renderable ChatMessages.
 *  Each raw entry is one whole unit emitted by the server:
 *    "<think>…</think>" reasoning, "[tool:NAME]" tool marker,
 *    "[ask:Q]" question, "[stopped] …", "[pr] <url>", or plain assistant text.
 *  `task` (the job's original instruction, shown elsewhere only in the sidebar
 *  panel) is prepended as the first user turn so the conversation reads like a
 *  normal chat — what was asked, then what the agent did — instead of opening
 *  straight into the agent's own messages with no visible prompt. */
export function coderMessagesToChat(raw: string[], task?: string): ChatMessage[] {
  const taskMessage: ChatMessage[] = task?.trim()
    ? [{ id: 'coder-task', role: 'user', content: task.trim() }]
    : [];
  return taskMessage.concat(raw.map((text, i): ChatMessage => {
    const id = `coder-${i}`;
    // "[tool:NAME]" or "[tool:NAME] {json args}" — the server appends the raw
    // call args (see coder_agent_messages_from_session in main.rs) so this can
    // render the same "description — detail" summary as the main chat via
    // formatToolArgsSummary(tc.args) in MessageList.svelte.
    const tool = text.match(/^\[tool:([^\]]+)\](?:\s([\s\S]*))?$/);
    if (tool) return { id, role: 'assistant', content: '', kind: 'tool',
      toolCalls: [{ id, name: tool[1], args: tool[2] ?? '', status: 'done' } as any] };
    const ask = text.match(/^\[ask:([\s\S]*)\]$/);
    if (ask) return { id, role: 'assistant', content: ask[1].trim(), kind: 'ask' };
    const stopped = text.match(/^\[stopped\]\s*([\s\S]*)$/);
    if (stopped) return { id, role: 'system', content: stopped[1].trim(), kind: 'stopped' };
    const pr = text.match(/^\[pr\]\s*(\S+)$/);
    if (pr) return { id, role: 'system', content: pr[1].trim(), kind: 'pr' };
    const think = text.match(/^<think>([\s\S]*)<\/think>$/);
    if (think) return { id, role: 'assistant', content: '', isThinking: true,
      thinkingContent: think[1].trim() };
    return { id, role: 'assistant', content: text, kind: 'normal' };
  }));
}

export function createCoderJobController(job: CoderJob): ChatController {
  return {
    get messages() { return coderMessagesToChat(job.agentMessages, job.task); },
    get status() {
      const s = job.status;
      if (s === 'cloning' || s === 'running') return 'running';
      if (typeof s === 'object' && s.type === 'error') return 'error';
      return 'done';
    },
    mode: 'observe',
    get canSend() { return job.status === 'running' || job.status === 'cloning'; },
    get pendingQuestion() { return job.pendingQuestion ?? null; },
    send(text: string, _a: Attachment[] = []) {
      if (job.pendingQuestion) answerCoderQuestion(job.session_id, text);
      else steerCoderJob(job.session_id, text);
    },
    stop() { cancelCoderJob(job.session_id); },
  };
}
