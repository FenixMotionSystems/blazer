import type { ServerPiece } from '$lib/pieces';

export type Mode = 'chat' | 'coder' | 'agent' | 'docs' | 'settings';

export type ConnectionMode = 'server' | 'direct';

export interface ServerCapabilities {
  chat:        boolean;
  coder:       boolean;   // the runner is configured (BLAZER_RUNNER_URL)
  fim:         boolean;   // autocomplete
  vision:      boolean;   // image/audio analysis
  webSearch:   boolean;   // server-side web search
  oracleCall:  boolean;   // cloud escalation
  docxExport?: boolean;   // server has pandoc, so Word export works
  /** What the server turns speech into text with: its own Parakeet, or Mistral's
   *  API. Absent when it has neither, and then there is nothing to dictate to. */
  dictationEar?: 'parakeet' | 'api' | null;
  agentModel:  string;
  providerId?: string;
  providerLabel?: string;
  fimModel?:   string;
  visionModel?: string;
  oracleModel?: string;
  ocrModel?:    string;
  titleModel?:  string;
  ocrProviderId?: string;
  ocrProviderLabel?: string;
  titleProviderId?: string;
  titleProviderLabel?: string;
  workloads?:  Record<string, WorkloadCapability>;
  /** The server's pieces with the state the probe left them in (design of
   *  07-12, step 1). Absent on a server older than that: no list is not the
   *  same as "everything is down" (see `$lib/pieces`). */
  pieces?:     ServerPiece[];
}

export interface WorkloadCapability {
  providerId:      string;
  activeModel?:    string;
  models:          string[];
  visionSupported: boolean;
  contextSize:     number;
  candidateModels?: Array<{ id: string; vision?: boolean; context?: number }>;
}

export interface ConnectionConfig {
  mode:          ConnectionMode;
  serverUrl:     string;
  apiToken?:     string;
  providerKind?: string;
  directBaseUrl?: string;
  apiKey?:       string;
  model?:        string;
  /** Direct mode: seconds to wait for the first byte of a stream. Unset = the
   *  default for the provider's source (see `$lib/streamGuard`). */
  firstByteTimeoutSecs?: number;
  /** Direct mode: longest silence, in seconds, between two chunks. */
  silenceTimeoutSecs?: number;
}

export type ProviderSource = 'local' | 'lan' | 'cloud';

/** A card of a model: the same model under another name (`modelVariants`). */
export interface ModelVariant {
  model:   string;
  label?:  string;
  prompt?: string;
  body?:   { lora?: { id: number; scale?: number }[]; [key: string]: unknown };
}

export interface BackendProvider {
  id:               string;
  label:            string;
  provider:         string;
  source:           ProviderSource;
  baseUrl:          string;
  activeModel?:     string;
  models:           string[];
  /** The ids of `models` that can hold a conversation. */
  chatModels?:      string[];
  /** The ids of `models` that are cards, with what each one adds. */
  modelVariants?:   Record<string, ModelVariant>;
  /** What the endpoint itself says it is serving right now (`/v1/models`), for a
   *  local llama.cpp: the one catalogue that outlives the model it describes.
   *  Absent when nobody answered, which is not the same as serving nothing. */
  servedModels?:    string[];
  visionSupported:  boolean;
  /** True when ANY of the provider's models supports vision (not just the active one). */
  visionCapable?:   boolean;
  apiKeyConfigured: boolean;
  apiKeyEnv?:       string;
  configured?:      boolean;
  chatSelectable?:  boolean;
  /** Switched off by the person (lote 163): the key and the settings stay in
   *  `providers.json`, but nothing routes to it. The field is ABSENT when the
   *  provider is enabled, so an enabled provider's JSON is what it always was:
   *  read it as `enabled !== false` (`$lib/providerEnabled`), never as a bare
   *  truthiness test. */
  enabled?:         boolean;
  /** Per-model context window overrides (model id → tokens), as configured on the
   *  server's routing. Optional: absent when the server does not expose it. */
  modelContextSizes?: Record<string, number>;
  /** Per-model max output tokens (model id → tokens): the user's override when set,
   *  otherwise the models.dev `limit.output` catalog value, gap-filled server-side.
   *  Optional: absent when the server does not expose it. */
  modelOutputTokens?: Record<string, number>;
  /** Per-model abstract reasoning-effort level (model id → low|medium|high|none),
   *  translated per provider server-side. A single provider (e.g. OpenRouter) can
   *  host many models with wildly different reasoning-effort support, so this is
   *  keyed per model rather than one flat value for the whole provider. */
  modelReasoningEfforts?: Record<string, string>;
  /** The reasoning-effort ladder each model actually takes (model id → the
   *  rungs, weakest first, as the server resolved them: the person's own
   *  override, else the catalogue, else the built-in table). It is the same
   *  field the TUI reads (`modelEffortValues` on its own backend view), so one
   *  model shows one ladder on both surfaces. Absent only when the model takes
   *  no effort at all. */
  modelEffortValues?: Record<string, string[]>;
  /** Per-model origin of the metadata when it was gap-filled from another provider's
   *  catalog entry (model id → "xiaomi/mimo-v2.6-pro"). Absent for own/no data. */
  modelMetadataSource?: Record<string, string>;
  /** Per-model capabilities (model id → vision|audio|video|tools|reasoning), as the
   *  server resolves them from the model's catalogue entry, its published
   *  `/v1/model/info` or a hand-written override. Absent when nobody describes
   *  the model. */
  modelCapabilities?: Record<string, string[]>;
  /** Per-model price in USD per million tokens, the same one the spending ledger
   *  charges with. Absent when nobody publishes one (local endpoints, a provider
   *  models.dev does not know). */
  modelPricing?: Record<string, { input?: number; output?: number }>;
  /** Every advertised model's resolved kind (`chat`, `image`, `video`, `speech`,
   *  `embedding`, `transcription`) — catalogue entry, override or built-in
   *  default. Note that `chat` is also what a model nobody describes resolves
   *  to, so the model picker only trusts a non-chat value here. */
  modelTypes?: Record<string, string>;
  /** The ids of `models` nobody describes: no hand-written kind, no catalogue
   *  entry that states one, nothing the provider declared (lote 195). They stay
   *  in `chatModels` and this is what lets the picker mark them «unknown type»
   *  instead of showing the guess as a fact. */
  untypedModels?: string[];
  /** The context window the provider serves, for its active model. */
  contextSize?: number;
  /** True when `contextSize` is the generic fallback (nothing describes this
   *  model), not a ceiling somebody configured. The picker says so: with a
   *  window nobody knows, a conversation is compacted far earlier than it looks
   *  like it should be, and silently (Ember, 08-12). */
  contextIsDefault?: boolean;
  /** llama-server slots reserved for conversations, as configured on the
   *  server. Empty means "nothing reserved" (the historical behaviour). */
  agentSlots?: number[];
  /** llama-server slot for loose work (titles, recaps, the web filter). */
  auxSlot?: number;
  /** Whether a conversation leaving its slot keeps its KV cache on disk. */
  slotCacheToDisk?: boolean;
  /** Ceiling, in GB, for those caches. Unset means the built-in 10. */
  slotCacheMaxGb?: number;
}

/** Who holds each llama-server slot of one provider, and who waits. */
export interface LocalSlotsState {
  providerId: string;
  agentSlots: number[];
  auxSlot?: number;
  slots: Array<{ slot: number; session?: string; busy: boolean }>;
  waiting: number;
  /** The conversations queued for a slot, so a surface can say which. */
  waitingSessions?: string[];
  cacheToDisk: boolean;
  cacheBytes: number;
}

/** One route of the backend's workloads: who serves it, resolved by the
 *  server. `configuredProviderId` is what the file says; `providerId` is who
 *  answers after the fallbacks (lote 222: the panel shows this one). */
export interface BackendRoute {
  route: string;
  configuredProviderId?: string;
  providerId: string;
  providerLabel: string;
  providerKind: string;
  baseUrl: string;
  model?: string;
}

export interface BackendRoutes {
  agent: BackendRoute;
  fim: BackendRoute;
  vision: BackendRoute;
  oracle: BackendRoute;
  ocr: BackendRoute;
  title: BackendRoute;
  /** The agent and config designers' route: its own provider and model, which
   *  by default is the local model. */
  designer: BackendRoute;
  embeddings?: BackendRoute;
  decision?: BackendRoute;
}

export interface BackendState {
  activeProviderId:          string;
  activeProviderLabel:       string;
  activeProviderKind?:       string;
  activeModel?:              string;
  allowOutboundApi:          boolean;
  configuredFimProviderId?:  string;
  configuredVisionProviderId?: string;
  configuredOracleProviderId?: string;
  configuredOcrProviderId?:  string;
  configuredTitleProviderId?: string;
  configuredWebFilterProviderId?: string;
  /** The `auto`-mode reviewer's route (P4). Absent when no decision provider is
   *  configured, which is also "no reviewer": High actions pass as before P4. */
  configuredDecisionProviderId?: string;
  /** The designers' route (`designer_provider`/`designer_model` in routes.json):
   *  what «Añadir con ayuda» runs on. Absent = automatic (the local model, else
   *  the active provider). */
  configuredDesignerProviderId?: string;
  configuredDesignerModel?:  string;
  configuredFimModel?:       string;
  configuredVisionModel?:    string;
  configuredOracleModel?:    string;
  configuredOcrModel?:       string;
  configuredTitleModel?:     string;
  configuredWebFilterModel?: string;
  configuredDecisionModel?:  string;
  /** The reviewer's block threshold in force (`null`/absent = the core default). */
  decisionThreshold?:       number | null;
  providers:                 BackendProvider[];
  /** Every workload route, resolved: who serves it after the fallbacks, and
   *  which provider the file configured for it. */
  routes?:                   BackendRoutes;
  /** Routes that were configured with a provider that is now switched off, and
   *  the provider id each one used (route name → provider id). The server has
   *  already fallen back to another provider by the time this arrives, so it is
   *  a record of what moved, not a problem to fix. Absent or empty when nothing
   *  moved. Keys are route names: agent, fim, vision, oracle, ocr, title,
   *  web_filter, decision, designer, embeddings. */
  disabledRoutes?:          Record<string, string>;
  /** Providers that reserved llama-server slots. Absent when none did. */
  localSlots?:              LocalSlotsState[];
}

export type CoderJobStatus =
  | 'cloning'
  | 'running'
  // Asked to stop and not out yet: it may still be spending.
  | 'stopping'
  | { type: 'done'; pr_url?: string }
  // It reached the ceiling it was launched with.
  | { type: 'budget'; reason: string }
  // `code`: the key of a sentence the server worded (see `serverText.ts`).
  | { type: 'error'; message: string; code?: string }
  | 'cancelled';

export type AttachType = 'img' | 'pdf' | 'aud' | 'doc' | 'xls' | 'ppt' | 'code' | 'md';

export interface Attachment {
  id?: string;
  type: AttachType;
  name: string;
  size?: string;
  /** The same weight as a number, for anything that formats it itself (the
   *  audio preview's metadata rows). `size` stays the chip's short label. */
  sizeBytes?: number;
  mimeType?: string;
  kind?: string;
  relativePath?: string;
  previewUrl?: string;
  /** Still uploading: the chip shows a spinner and can't be sent yet. The server
   *  only answers once it has extracted the document's text, which for a big PDF
   *  (a 3000-page datasheet) takes ~a minute — without this the UI looked dead. */
  uploading?: boolean;
  /** Client-side key used to swap the placeholder chip for the server's record. */
  tempId?: string;
  /** The file itself, for a session that runs on the person's computer: it has
   *  no workspace on this server, so the bytes travel inside the message
   *  (`data:<mime>;name=<file>;base64,…`). Absent for server-side uploads, which
   *  send an id instead. */
  dataUrl?: string;
}

export interface ToolCall {
  id?: string; // WS correlation id
  name: string;
  args: string;
  status: 'running' | 'done' | 'error';
  output?: string;
  progress?: string; // latest word from a long call, until its result arrives
  /** Client clock when this call started, for the seconds in the live card.
   *  Absent on a call that came from a session file: the transcript keeps the
   *  row but not the clock. */
  startedAt?: number;
  requires_approval?: boolean; // if true, show approve/deny buttons
  risk_warning?: string; // risk warning to display on approval prompt
  /** `set_config` only (lote 135d): the file and the lines that change, so the
   *  approval card paints the diff instead of the call's JSON. The same
   *  `Preview` the TUI draws — `{ file, lines }`, each line carrying its own
   *  `-`/`+` marker. Absent for every other tool. */
  preview?: ConfigPreview;
}

/** What a `set_config` call would change: the file, and the lines that differ. */
export interface ConfigPreview {
  file: string;
  lines: string[];
}

export type ChatMessageKind =
  | 'normal'
  | 'skill_notice' // a passing host notice (provider retry, mode switch); never persisted
  | 'compaction'   // existing: session-compaction marker (non-bubble)
  | 'ask'          // agent asked the user a question (AskUserQuestion)
  | 'stopped'      // job stopped by the user
  | 'done'         // a coder job that ended without a PR, worded by this client
  | 'tool'         // a standalone tool-call marker (coder)
  // A line the agent's own loop asked the person to read, forwarded by the
  // server as `[notice] …` — today, an approval nobody was asked about
  // (decision of 13-12-2026). A note, not an answer.
  | 'notice'
  | 'pr'           // coder job opened a pull request (content = the PR URL)
  | 'error'        // coder job failed (content = the reason the server gave)
  // Comes from the server, on the wire, and survives a reload — unlike the
  // ones above, which this client sets on itself.
  | 'injected'          // a user-role turn the RUNTIME wrote, not the human
  // The last word of a Deep Research run. Rendered as a card that opens the
  // canvas: the report is a document, and a document dumped into the chat is
  // a wall of markdown nobody can navigate. Also set live by the socket store
  // when the run's done card lands, because on the wire the kind only rides
  // `session_loaded`.
  | 'research_report';

export interface ChatMessage {
  id: string;
  role: 'user' | 'assistant' | 'system';
  content: string;
  timestamp?: string;
  attachments?: Attachment[];
  toolCalls?: ToolCall[];
  isThinking?: boolean;
  isThinkingDone?: boolean; // true once first normal chunk arrives after a think block
  thinkingContent?: string;
  done?: boolean; // streaming complete
  errorText?: string; // raw upstream/server error to surface in the bubble
  kind?: ChatMessageKind;
  /** `kind: 'compaction'` only: the expanded body — the auto rung's summary
   *  text and/or the before/after report (messages/tokens, what was dropped,
   *  the error if the summary call failed). `content` stays the one-line
   *  collapsed marker; this is what a `<details>` reveals (design point D,
   *  compaction redesign 2026-09-28). Absent for a marker with nothing to
   *  expand. */
  compactionDetail?: string;
  /** `role: 'system'` only: the slash command the user typed that this note
   *  answers. Shown above the answer, so the note says what produced it. */
  command?: string;
  /** `role: 'system'` only: a picture a command drew (`/status`, `/cost`).
   *  A card, not a paragraph: two labels in a row are read at a glance, the
   *  same two as prose are read twice. Never persisted and never sent. */
  card?: CommandCard;
  /** The text this message had before the browser masked a key out of it (the
   *  configuration designer's chat, lote 222). `content` paints `••••` where
   *  the key was; this holds what the person actually typed, in memory only,
   *  so the bubble's reveal button can show it. Absent on every message that
   *  masked nothing — and on every other chat. */
  unmasked?: string;
}

/** A row of a command card: what is being said, and its figure. */
export interface CommandCardRow {
  label: string;
  value: string;
}

/** What `/status` and `/cost` draw. `note` says where the figures come from —
 *  or why there are none. */
export interface CommandCard {
  kind: 'status' | 'cost';
  rows: CommandCardRow[];
  note?: string;
}

export interface ChatSession {
  id: string;
  title: string;
  lastAt: string;
  preview?: string;
  mode?: string;
  projectSlug?: string;
  agentSlug?: string;
  ephemeral?: boolean;
  // Tracks how many messages buildSessionSummary() last saw, so it can tell
  // genuine new activity (bump lastAt) apart from merely re-viewing an
  // unchanged session (keep lastAt) — see buildSessionSummary in app.svelte.ts.
  messageCount?: number;
}

export interface GitHubAccount {
  login: string;
  avatar_url?: string;
}

export interface CoderJob {
  id: string;
  session_id: string;
  repo: string;
  base_branch: string;
  agent_branch: string;
  task: string;
  status: CoderJobStatus;
  created_at: string;
  provider_id?: string;
  model?: string;
  pr_url?: string;
  agentMessages: string[];
  /** Set when the agent asked a question (AskUserQuestion) and is waiting for an
   *  answer. The input switches to "answer" mode; cleared once answered. */
  pendingQuestion?: string | null;
  /** Why the last resume of this job was refused (lote 193), as the server sent
   *  it. Shown on the job while it is still stopped; a job that moved on drops
   *  it. */
  resumeError?: { code?: string; message: string } | null;
  /** `look`: it reads the repository and answers, without a branch or a PR. */
  mode?: 'change' | 'look';
  /** The service that asked for it. Absent when it was somebody at the web. */
  origin?: string;
  spent?: { cost_usd: number; calls: number; unpriced_calls: number };
  max_cost?: number;
  report?: string;
}

export type AgentStatus = 'idle' | 'running' | 'paused' | 'error' | 'done';

// ── Canvas ─────────────────────────────────────────────────────────────

export type CanvasType = 'html' | 'markdown' | 'code' | 'slides';

export interface CanvasSnapshot {
  id: string;
  title: string;
  type: CanvasType;
  content: string;
  language?: string;
  createdAt: number; // timestamp
  /** The research run behind this document, when it is one. The panel paints
   *  its four views (plan · reasoning · sources · report) instead of a single
   *  markdown stream; `content` stays the markdown «Código», copy and
   *  download use. */
  research?: ResearchCardData;
}

export interface CanvasState {
  active: boolean;
  canvases: CanvasSnapshot[];   // all canvases in this session
  activeCanvasId: string | null; // currently viewing
  viewMode: 'code' | 'preview';
  /** True once the user explicitly closed the canvas panel; suppresses auto-reopen
   *  until a new canvas arrives. */
  userClosed?: boolean;
  /** Immersive mode: the panel covers the whole view instead of sitting
   *  beside the chat. A long report is a document, and reading one in a
   *  side panel with the conversation competing beside it is the wrong shape
   *  — this is the mode that earns the permanent section index. */
  expanded?: boolean;
}

export function createEmptyCanvas(): CanvasState {
  return {
    active: false,
    canvases: [],
    activeCanvasId: null,
    viewMode: 'preview',
    userClosed: false,
  };
}

export function activeCanvas(cs: CanvasState): CanvasSnapshot | null {
  return cs.canvases.find(c => c.id === cs.activeCanvasId) ?? null;
}

// ── Deep Research (spec §B5) ───────────────────────────────────────────

export interface ResearchPhase {
  icon: string;
  label: string;
  summary: string;
  elapsedS: number;
  status: 'active' | 'done';
  /** What the call searched for (`query`/`queries`) or fetched (`url`).
   *  Absent on cards saved before the journey fields existed. */
  queries?: string[];
  /** The citation numbers this call produced, in order, without repeats. */
  sources?: number[];
  /** What the model said just before the call: its visible text, or the tail
   *  of its reasoning when it wrote nothing visible. */
  note?: string | null;
}

export interface ResearchStats {
  toolCalls: number;
  budget: number;
  sources: number;
}

export interface ResearchCardData {
  /** Snake_case while the rest of this shape is camelCase, and deliberately so:
   *  the socket router filters every frame on `msg.session_id` before it looks
   *  at the message type, so this is an envelope field wearing a payload's
   *  clothes. Declared `sessionId` once, which matched the server's camelCase
   *  serialisation and meant the router dropped every card silently. */
  session_id: string;
  state: 'plan' | 'running' | 'done';
  canvasRef: string;
  planSummary?: string | null;
  askId?: string | null;
  reportTitle?: string | null;
  takeaway?: string | null;
  phases: ResearchPhase[];
  stats: ResearchStats;
  /** The plan's sub-questions, ticked off by the agent as it closes them. */
  steps: ResearchStep[];
  /** Citations gathered so far — the canvas's source list. */
  sources: ResearchSource[];
  /** The finished report, served by the server rather than read back out of
   *  the chat transcript. */
  reportMarkdown?: string | null;
  /** The plan in full — the card shows one line, the canvas shows this. */
  planMarkdown?: string | null;
}

export interface ResearchStep {
  text: string;
  done: boolean;
}

export interface ResearchSource {
  n: number;
  url: string;
  title?: string | null;
}

export interface AgentSession {
  id: string;
  workspacePath: string;
  repoName: string;
  activeAgentName: string;
  currentTask: string;
  status: AgentStatus;
  lastActive: string;
  logs: string[];
}
