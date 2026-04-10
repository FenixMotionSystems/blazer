export type Mode = 'chat' | 'coder' | 'settings';

export type ConnectionMode = 'server' | 'direct';

export interface ServerCapabilities {
  chat:        boolean;
  coder:       boolean;   // blazer-remote
  fim:         boolean;   // autocomplete
  vision:      boolean;   // image/audio analysis
  webSearch:   boolean;   // server-side web search
  oracleCall:  boolean;   // cloud escalation
  agentModel:  string;
  providerId?: string;
  providerLabel?: string;
  fimModel?:   string;
  visionModel?: string;
}

export interface ConnectionConfig {
  mode:          ConnectionMode;
  serverUrl:     string;
  providerKind?: string;
  directBaseUrl?: string;
  apiKey?:       string;
  model?:        string;
}

export type ProviderSource = 'local' | 'lan' | 'cloud';

export interface BackendProvider {
  id:               string;
  label:            string;
  provider:         string;
  source:           ProviderSource;
  baseUrl:          string;
  activeModel?:     string;
  models:           string[];
  visionSupported:  boolean;
  apiKeyConfigured: boolean;
  apiKeyEnv?:       string;
}

export interface BackendState {
  activeProviderId:    string;
  activeProviderLabel: string;
  activeModel?:        string;
  allowOutboundApi:    boolean;
  providers:           BackendProvider[];
}

export type CoderJobStatus = 'running' | 'done' | 'failed';
export type StepStatus     = 'done' | 'running' | 'pending';

export type AttachType = 'img' | 'pdf' | 'aud' | 'doc' | 'xls' | 'ppt' | 'code' | 'md';

export interface Attachment {
  type: AttachType;
  name: string;
  size?: string;
}

export interface ToolCall {
  id?:                string;   // WS correlation id
  name:               string;
  args:               string;
  status:             'running' | 'done' | 'error';
  output?:            string;
  requires_approval?: boolean;  // if true, show approve/deny buttons
}

export interface ChatMessage {
  id:               string;
  role:             'user' | 'assistant';
  content:          string;
  timestamp:        string;
  attachments?:     Attachment[];
  toolCalls?:       ToolCall[];
  isThinking?:      boolean;
  thinkingContent?: string;
  done?:            boolean;  // streaming complete
}

export interface ChatSession {
  id:       string;
  title:    string;
  lastAt:   string;
  preview?: string;
}

export interface PipelineStep {
  id:        number;
  name:      string;
  status:    StepStatus;
  duration?: string;
  detail?:   string;
  log?:      string[];
  diffs?:    { file: string; add: number; del: number }[];
}

export interface AgentMessage {
  id:         string;
  stepId?:    number;
  content:    string;
  timestamp:  string;
  isWarning?: boolean;
}

export interface CoderJob {
  id:            string;
  repo:          string;
  branch:        string;
  coderBranch:   string;
  task:          string;
  status:        CoderJobStatus;
  createdAt:     string;
  steps:         PipelineStep[];
  agentMessages: AgentMessage[];
  prUrl?:        string;
}
