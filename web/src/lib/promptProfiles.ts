import {
  BASE_PROMPT,
  CHAT_WORKLOAD_PROMPT,
  CODING_WORKLOAD_PROMPT,
  DIRECT_EXECUTION_PROMPT,
} from '$lib/generated/prompts';

export type PromptWorkload = 'chat' | 'coding';

interface PromptProfile {
  assistantName?: string;
  workload: PromptWorkload;
  additionalInstructions?: string;
}

// Direct mode: the browser talks to the provider itself, with no server and no
// tools. The pieces are the same .md files the server and the TUI use (see
// scripts/sync-prompts.mjs); what this mode adds is the one fact that changes
// everything — there is nothing to call.
const NO_TOOLS_NOTE = `## No tools in this mode

You have no tools here: you cannot run code, read or write files, search the web or publish anything. Answer from the conversation and what you know, and say so when a task needs something you cannot do here; the person can switch to the Blazer server for that.`;

export function buildPromptProfile(profile: PromptProfile): string {
  const assistantName = profile.assistantName?.trim() || 'Blazer';
  const sections = [
    BASE_PROMPT.replaceAll('{{assistant_name}}', assistantName),
    profile.workload === 'coding' ? CODING_WORKLOAD_PROMPT : CHAT_WORKLOAD_PROMPT,
    DIRECT_EXECUTION_PROMPT,
    NO_TOOLS_NOTE,
  ];

  if (profile.additionalInstructions?.trim()) {
    sections.push(`Additional host instructions:\n${profile.additionalInstructions.trim()}`);
  }

  return sections.join('\n\n');
}
