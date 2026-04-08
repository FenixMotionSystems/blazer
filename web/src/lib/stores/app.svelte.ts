import type { Mode, ChatSession, CoderJob, ChatMessage } from '$lib/types';

export type ModalPayload =
  | { type: 'img';  name: string }
  | { type: 'pdf';  name: string }
  | { type: 'aud';  name: string }
  | { type: 'code'; name: string; content?: string }
  | null;

// Single reactive object — property mutation works fine from any component
export const app = $state({
  mode:     'chat' as Mode,
  prevMode: null   as Mode | null,
  theme:    'dark' as 'dark' | 'light',

  // Chat
  activeChatId:  null as string | null,
  chatSessions:  [] as ChatSession[],
  messages:      [] as ChatMessage[],
  isGenerating:  false,

  // Coder
  coderState:  'idle' as 'idle' | 'running',
  activeJobId: null   as string | null,
  coderJobs:   [] as CoderJob[],

  // GitHub
  githubUser:  null as string | null,
  githubRepos: [] as string[],

  modal: null as ModalPayload,
});
