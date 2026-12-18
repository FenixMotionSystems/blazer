import type { Mode, ChatSession, CoderJob, ChatMessage, GitHubAccount, CanvasSnapshot, CanvasState, CanvasType, ResearchCardData } from '$lib/types';
import { createEmptyCanvas } from '$lib/types';
import { closeActiveChat } from '$lib/closeActiveChat';
import { APP_HOST } from '$lib/runtime';
import { serverFetch, effectiveServerUrl } from '$lib/stores/connection.svelte';
import { parseResearchCard } from '$lib/researchCard';
import { copyFor } from '$lib/i18n';
import { isPlaceholderSessionTitle } from '$lib/sessionTitle';
import { markSessionDeleted, isSessionDeleted } from '$lib/sessionTombstones';
import { mergeInFlightAssistant } from '$lib/streamResume';
import { keepLocalIds } from '$lib/chat/reloadedTurns';
import { clearSelectedPair, forgetSessionModelFor, selectPairForTurn, selectedPair } from '$lib/stores/sessionModel.svelte';
import {
  chatIdForTurn,
  chatIdOutsideTheTab,
  forgetTemporaryChatSlot,
  isLeftoverTemporaryChat,
} from '$lib/temporaryChatResume';
import { coderJobsFromApi } from '$lib/coderJobs';
import { CODER_POLL_MS, hasLiveCoderJob, mergeCoderJobs } from '$lib/coderPoll';
import { armCoderLaunchDeadline } from '$lib/coderLaunch';
import { isDrawerWidth } from '$lib/sidebarDrawer';
import { DEFAULT_CHAT_MODE, type ChatMode } from '$lib/chat/chatModes';
import { loadTheme, nextTheme, saveTheme, type Theme } from '$lib/theme';
import { uniqueBy } from '$lib/unique';

export type Locale = 'es' | 'en';

// ---- Project types (agentes) ----
export interface ProjectSession {
  id: string;
  title: string | null;
}

export interface Project {
  slug: string;
  name: string;
  /** The project's own words (`.blazer/project.toml`, DA5); empty when it has
   *  none yet, and `name` falls back to the folder the same way. */
  description?: string;
  /** What every chat of the project carries with it, agent or not (DA5). */
  instructions?: string;
  hasAgent: boolean;
  agentName: string | null;
  agentCount: number;
  /** Every agent of the project: the chat header says whose conversation it is
   *  with this, instead of always showing the first one (DA3, task 2). The
   *  recommended model lets opening a chat put the pill on it (DA3, task 3), and
   *  the conversation starters are the empty chat's buttons (DA3, task 5). */
  agents?: {
    slug: string;
    name: string;
    description: string;
    recommendedModel?: string | null;
    conversationStarters?: string[] | null;
    /** The mode the agent's file names (`ask`, `accept_edits`…), `default`
     *  when it names none. The chip paints it, because it is what the turn
     *  runs with (decided 13-12-2026). */
    permissionMode?: string | null;
  }[];
  sessions: ProjectSession[];
}

export type ModalPayload =
  | { type: 'img';  name: string; url?: string }
  | { type: 'vid';  name: string; url?: string }
  | { type: 'pdf';  name: string; url?: string }
  | { type: 'aud';  name: string; url?: string; /** What the attachment really is: the modal paints these and nothing else (08-12). */ sizeBytes?: number; mimeType?: string; sampleRate?: number; channels?: number; transcript?: string }
  | { type: 'code'; name: string; content?: string }
  | { type: 'newProject' }
  | { type: 'confirm'; message: string; confirmLabel?: string; onConfirm: () => void; returnTo?: { type: 'settings' } | { type: 'agentProject'; slug: string } | null }
  | { type: 'agentProject'; slug: string }
  | { type: 'moveSessionToProject'; sessionId: string }
  | { type: 'newAgentUnbound' }
  /** `section` is where the modal opens: `/mode` asks for the permissions
   *  section, and Settings is the control that order configures. */
  | { type: 'settings'; section?: string }
  | { type: 'cost' }
  /** «Buscar a fondo»: the words inside the conversations. The query is the one
   *  the sidebar's list found nothing for. */
  | { type: 'deepSearch'; query: string }
  | null;

interface PersistedChatSession extends ChatSession {
  messages: ChatMessage[];
}

const CHAT_STORAGE_KEY = 'blazer_chat_sessions_v1';
const ACTIVE_CHAT_STORAGE_KEY = 'blazer_active_chat_id_v1';
const LOCALE_STORAGE_KEY = 'blazer_locale_v1';
const DEEP_RESEARCH_STORAGE_KEY = 'blazer_deep_research_v1';
const SERVER_BACKED_CHAT_STATE = APP_HOST === 'web';

function cloneMessages(messages: ChatMessage[]): ChatMessage[] {
  return JSON.parse(JSON.stringify(messages)) as ChatMessage[];
}

function loadPersistedChatSessions(): PersistedChatSession[] {
  if (SERVER_BACKED_CHAT_STATE) return [];
  if (typeof localStorage === 'undefined') return [];
  try {
    const raw = localStorage.getItem(CHAT_STORAGE_KEY);
    if (!raw) return [];
    const parsed = JSON.parse(raw) as PersistedChatSession[];
    return parsed.filter((session) => typeof session.id === 'string' && Array.isArray(session.messages));
  } catch {
    return [];
  }
}

/**
 * El idioma con el que abre la web: el que se eligió, y si no hay ninguno, el
 * del navegador — que es el del sistema —, igual que la TUI lee el locale del
 * sistema (lote 203, decisión del 10-12). El español no desaparece: es uno de
 * los dos, y elegirlo se guarda como cualquier otro.
 *
 * Se prueban los idiomas del navegador en su orden y gana el primero que Blazer
 * habla, no el primero de la lista: un equipo en francés con el inglés detrás
 * abre en inglés, como el mismo equipo abriría en inglés en la terminal. Si no
 * habla ninguno de los dos, el español es el defecto, el mismo que la TUI.
 *
 * Pura a propósito (guardado y lista entran por parámetro): el store se importa
 * una sola vez por proceso y esto hay que poder probarlo en sus cuatro casos.
 */
export function resolveLocale(
  stored: string | null,
  browserLanguages: readonly string[],
): Locale {
  if (stored === 'en' || stored === 'es') return stored;
  for (const tag of browserLanguages) {
    const language = String(tag ?? '')
      .trim()
      .toLowerCase()
      .split(/[-_]/)[0];
    if (language === 'en') return 'en';
    if (language === 'es') return 'es';
  }
  return 'es';
}

/** Los idiomas que pide el navegador, el preferido primero. */
function browserLanguages(): string[] {
  if (typeof navigator === 'undefined') return [];
  const listed = Array.isArray(navigator.languages) ? navigator.languages : [];
  return [...listed, navigator.language].filter(
    (tag): tag is string => typeof tag === 'string' && tag.trim() !== '',
  );
}

function loadLocale(): Locale {
  if (typeof localStorage === 'undefined') return resolveLocale(null, browserLanguages());
  return resolveLocale(localStorage.getItem(LOCALE_STORAGE_KEY), browserLanguages());
}

/** El tema con el que abre la pestaña: el último elegido, o el de siempre. */
function loadThemePreference(): Theme {
  if (typeof localStorage === 'undefined') return 'dark';
  return loadTheme(localStorage);
}

/** Deliberately NOT restored from storage.
 *
 *  "Investigar" is an intent for the NEXT turn, not a preference. It used to be
 *  persisted and never cleared, so it survived switching sessions and even
 *  closing the browser: you armed it once, and weeks later an ordinary question
 *  in an unrelated chat silently became a deep-research run. The stored key is
 *  cleared on load so nobody inherits the old sticky value. */
function loadDeepResearch(): boolean {
  try {
    localStorage?.removeItem(DEEP_RESEARCH_STORAGE_KEY);
  } catch {
    /* private window, blocked storage — nothing to clean up */
  }
  return false;
}

function loadActiveChatId(records: PersistedChatSession[]): string | null {
  if (typeof localStorage === 'undefined') return records[0]?.id ?? null;
  const stored = localStorage.getItem(ACTIVE_CHAT_STORAGE_KEY);
  if (stored) {
    // Server-backed chat keeps sessions on the server, so `records` (from
    // localStorage) is empty on a fresh load — trust the stored id and let the
    // session_list handler reload it. Local-backed chat still validates against
    // the persisted records so we don't point at a deleted session.
    if (SERVER_BACKED_CHAT_STATE) return stored;
    if (records.some((record) => record.id === stored)) return stored;
  }
  return records[0]?.id ?? null;
}

function seedSessions(records: PersistedChatSession[]): ChatSession[] {
  return records.map(({ messages: _messages, ...summary }) => summary);
}

function seedMessagesMap(records: PersistedChatSession[]): Record<string, ChatMessage[]> {
  return records.reduce<Record<string, ChatMessage[]>>((acc, session) => {
    acc[session.id] = cloneMessages(session.messages);
    return acc;
  }, {});
}

const persistedSessions = loadPersistedChatSessions();
const persistedMessages = seedMessagesMap(persistedSessions);
const initialActiveChatId = loadActiveChatId(persistedSessions);
// A temporary conversation lives as long as this tab does (design 09-12), so
// the slot the previous build kept for it is swept before anything reads it. An
// id of one that survived the page is an id the next temporary would write into.
if (typeof localStorage !== 'undefined') forgetTemporaryChatSlot(localStorage);

// Single reactive object — property mutation works fine from any component
export const app = $state({
  mode:     'chat' as Mode,
  prevMode: null   as Mode | null,
  theme:    loadThemePreference() as Theme,
  locale:   loadLocale() as Locale,

  // UI
  sidebarWidth: 260,
  // On a phone the sidebar is a drawer over the chat: opening the app should
  // show the chat, not the drawer.
  sidebarOpen: typeof window === 'undefined' || window.innerWidth > 768,
  mobileCanvasView: 'canvas' as 'chat' | 'canvas',

  // Chat
  activeChatId:  initialActiveChatId,
  // A session running on the person's own computer, open in the pane instead
  // of `activeChatId`. The TUI's session keys are not server session ids, so
  // the two cannot share the field (design 2026-11-12, point 6).
  activeRemoteId: null as string | null,
  chatSessions:  seedSessions(persistedSessions),
  chatMessages:  persistedMessages,
  chatSearchQuery: '',
  chatSearchFocusNonce: 0,
  messages:      initialActiveChatId ? cloneMessages(persistedMessages[initialActiveChatId] ?? []) : [],
  isGenerating:  false,
  generatingSessions: new Set<string>(),
  compactingSessions: new Set<string>(),
  /** Conversations waiting for a llama-server slot right now. */
  queuedSessions: new Set<string>(),
  // Messages sent while the agent works, per chat, pinned above the composer
  // until the model reads them (see $lib/messageQueue).
  queuedMessages: {} as Record<string, import('$lib/messageQueue').QueuedMessage[]>,
  /** Questions the agent asked with ask_user and is waiting on, by session. */
  pendingQuestions: {} as Record<string, import('$lib/askUser').AgentQuestion>,
  /** The skill proposed after the last turn, by session, until answered or lapsed. */
  skillProposals: {} as Record<string, { id: string; name: string; description: string }>,
  incognito:     false,
  // The permission mode this chat's turns travel with (`/mode`, and the
  // composer's chip). Every new conversation starts in `auto` and inherits
  // nothing: what runs in the runner's jail is contained by the jail, so asking
  // for each write in it was friction nobody was buying safety with (06-12).
  // The mode is saved with the conversation, so reopening one brings its own
  // back; the tab remembers none (11-12). The server reads it from each message
  // and builds the turn's permissions from it.
  chatMode:      DEFAULT_CHAT_MODE as ChatMode,
  /**
   * The mode the chat's agent profile names, when it names one — what the chip
   * paints instead of `chatMode`, because it is what the server runs the turn
   * with (decided 13-12-2026: the profile speaks over the selector). `null`
   * when the chat has no agent, or its file names no mode: then the person's
   * own choice is the answer.
   *
   * A plain string, not a `ChatMode`: a profile may name `yolo` or `swarm`,
   * which the picker never offers and does not need to — the chip only has to
   * show the mode that is really running.
   */
  agentChatMode: null as string | null,
  // Deep Research: per-chat toggle, localStorage-persisted, rides on every
  // message while on (spec §B1). Toggling off mid-run does not kill the run.
  deepResearch:  loadDeepResearch(),
  // The live research card of the ACTIVE session (plan gate / running / done),
  // fed by research_card WS events (spec §B5). One run per session at a time.
  researchCard:  null as ResearchCardData | null,

  // Coder
  coderState:  'idle' as 'idle' | 'running',
  activeJobId: null   as string | null,
  coderJobs:   [] as CoderJob[],
  pendingCoderForm: null as {
    // The draft chat the launch rides on. The server tags its refusals with it,
    // which is how an error finds its way back to this form (see coderLaunch.ts).
    session_id: string;
    repo: string;
    base_branch: string;
    prompt: string;
    /** The project the job reads knowledge and memory from (DA5); optional. */
    project?: string;
    provider_id?: string;
    model?: string;
  } | null,
  // A launch asked for and not answered yet: the button waits and the next
  // refusal is the form's to show, not the chat's.
  coderLaunching: false,
  coderLaunchError: null as string | null,
  /** The fields a new job's form opens with, when the person got there from a
   *  job that cannot be continued (lote 193). The form reads it once and clears
   *  it, so the next "new job" is the blank one it always was. */
  coderFormDraft: null as { repo: string; base_branch: string; prompt: string } | null,

  // GitHub / Connections
  githubAccounts: [] as GitHubAccount[],
  githubDeviceCode: null as { user_code: string; verification_uri: string; expires_in: number } | null,
  githubAuthError: null as string | null,
  githubRepos: [] as string[],
  githubBranches: [] as string[],

  // Canvas
  canvas: createEmptyCanvas() as CanvasState,

  // Projects (agentes)
  projects: [] as Project[],
  activeProjectSlug: null as string | null,
  pendingAgentSlug: null as string | null,
  pendingAgentCreate: false,

  modal: null as ModalPayload,

  /** Where Settings → Files asked the transcript to land: the chat that holds
   *  the artifact, and the card to reveal. MessageList clears it after the
   *  scroll, so a second click on the same row works again. */
  focusArtifact: null as { sessionId: string; artifactId: string } | null,

  /** Where «Buscar a fondo» sent the reader: that conversation, and the message
   *  the fragment came from (its index in the hydrated transcript, which is the
   *  same number the server counted). MessageList scrolls to it and clears it. */
  focusMessage: null as { sessionId: string; index: number } | null,
});

export function ensureCanvasState(): CanvasState {
  const holder = app as typeof app & { canvas?: Partial<CanvasState> | null };

  if (!holder.canvas) {
    app.canvas = createEmptyCanvas() as CanvasState;
    return app.canvas;
  }

  const canvas = holder.canvas as CanvasState;
  if (typeof canvas.active !== 'boolean') canvas.active = false;
  if (!Array.isArray(canvas.canvases)) canvas.canvases = [];
  if (typeof canvas.activeCanvasId !== 'string' && canvas.activeCanvasId !== null) {
    canvas.activeCanvasId = null;
  }
  if (canvas.viewMode !== 'code' && canvas.viewMode !== 'preview') {
    canvas.viewMode = 'preview';
  }

  return canvas;
}

function normalizeCanvasType(value: unknown): CanvasType {
  return value === 'markdown' || value === 'code' || value === 'slides' ? value : 'html';
}

function canvasIdentity(title: string, type: CanvasType): string {
  return `${type}:${title.trim().toLowerCase().replace(/\s+/g, ' ') || 'canvas'}`;
}

function parseCanvasAttrs(raw: string): Record<string, string> {
  const attrs: Record<string, string> = {};
  const re = /([a-zA-Z0-9_-]+)=(?:"([^"]*)"|'([^']*)'|([^\s]+))/g;
  let match: RegExpExecArray | null;
  while ((match = re.exec(raw)) !== null) {
    attrs[match[1]] = match[2] ?? match[3] ?? match[4] ?? '';
  }
  return attrs;
}

function parseToolArgs(args: string | undefined): Record<string, unknown> {
  if (!args) return {};
  try {
    const parsed = JSON.parse(args);
    return parsed && typeof parsed === 'object' && !Array.isArray(parsed)
      ? parsed as Record<string, unknown>
      : {};
  } catch {
    return {};
  }
}

function rebuildCanvasFromMessages(messages: ChatMessage[]): CanvasState {
  const canvas = createEmptyCanvas();
  let active = false;

  function upsertSnapshot(snapshot: Omit<CanvasSnapshot, 'id' | 'createdAt'>) {
    const key = canvasIdentity(snapshot.title, snapshot.type);
    const existing = canvas.canvases.find((entry) =>
      canvasIdentity(entry.title, entry.type) === key
    );
    if (existing) {
      existing.content = snapshot.content;
      existing.language = snapshot.language;
      canvas.activeCanvasId = existing.id;
      active = true;
      return;
    }

    const next: CanvasSnapshot = {
      id: crypto.randomUUID(),
      createdAt: Date.now(),
      ...snapshot,
    };
    canvas.canvases.push(next);
    canvas.activeCanvasId = next.id;
    active = true;
  }

  for (const message of messages) {
    for (const tool of message.toolCalls ?? []) {
      if (tool.name !== 'canvas') continue;
      const args = parseToolArgs(tool.args);
      const action = typeof args.action === 'string' ? args.action : 'open';
      if (action === 'close') {
        active = false;
        continue;
      }

      const type = normalizeCanvasType(args.type);
      const title = typeof args.title === 'string' && args.title.trim()
        ? args.title
        : 'Canvas';
      const language = typeof args.language === 'string' ? args.language : undefined;
      const content = typeof args.content === 'string' ? args.content : '';
      upsertSnapshot({ title, type, language, content });
      canvas.viewMode = content && type !== 'code' ? 'preview' : 'code';
    }

    if (message.role === 'assistant' && message.content.includes(':::canvas')) {
      const re = /:::canvas([^\n]*)\n([\s\S]*?):::end/g;
      let match: RegExpExecArray | null;
      while ((match = re.exec(message.content)) !== null) {
        const attrs = parseCanvasAttrs(match[1] ?? '');
        const type = normalizeCanvasType(attrs.type);
        upsertSnapshot({
          title: attrs.title || 'Canvas',
          type,
          language: attrs.language || attrs.lang || (type === 'html' ? 'html' : type),
          content: (match[2] ?? '').trim(),
        });
        canvas.viewMode = type === 'code' ? 'code' : 'preview';
      }
    }
  }

  canvas.active = active && canvas.canvases.length > 0;
  return canvas;
}

function persistLocale(): void {
  if (typeof localStorage === 'undefined') return;
  localStorage.setItem(LOCALE_STORAGE_KEY, app.locale);
}

function persistTheme(): void {
  if (typeof localStorage === 'undefined') return;
  saveTheme(app.theme, localStorage);
}

function persistDeepResearch(): void {
  if (typeof localStorage === 'undefined') return;
  // Intentionally not written back — see `loadDeepResearch`.
}

export function toggleDeepResearch(): void {
  app.deepResearch = !app.deepResearch;
  persistDeepResearch();
}

/**
 * Choose the permission mode of the turns in this conversation.
 *
 * Only the chip moves here: the conversation gets the mode when the chip's own
 * path saves it with the session (`setChatModeForChat`). Nothing is kept for
 * the next conversation, which starts in `auto` like every other (11-12).
 */
export function setChatMode(mode: ChatMode): void {
  app.chatMode = mode;
}

/**
 * The mode the chat's agent profile decides, or `null` when it decides none.
 *
 * Not the same value as `chatMode`: the profile's mode is the one the server
 * runs the turn with, so the chip paints it and the person's choice waits
 * underneath. It is set when a conversation is opened (`openConversation`),
 * from the project's own agent listing.
 */
export function setAgentChatMode(mode: string | null): void {
  app.agentChatMode = mode;
}

/** What the composer's chip paints: the profile's mode when there is one. */
export function displayedChatMode(): string {
  return app.agentChatMode ?? app.chatMode;
}

// ---- Deep Research card + canvas (spec §B5) ----

function researchTimelineMarkdown(card: ResearchCardData): string {
  const lines = card.phases
    .filter((phase) => phase.summary.trim().length > 0)
    .map((phase) => `${phase.icon} **${phase.label}** (${phase.elapsedS}s) — ${phase.summary}`);
  if (lines.length === 0) return 'Sin fases todavía…';
  return lines.join('\n\n');
}

/** A markdown document's own `# ` heading — the title it gave itself.
 *  `undefined` when it has none, so a caller's `||` fallback still fires. */
function markdownHeading(markdown: string | null | undefined): string | undefined {
  return markdown
    ?.split('\n')
    .find((line) => line.startsWith('# '))
    ?.slice(2)
    .trim() || undefined;
}

/** Progress through the plan's sub-questions.
 *
 *  When the plan itself is shown the items are already on screen — they ARE
 *  the plan's sub-questions — so repeating them under a second heading listed
 *  the same four lines twice. Only the count is added there. */
function researchChecklistMarkdown(card: ResearchCardData): string {
  if (card.steps.length === 0) return '';
  const done = card.steps.filter((step) => step.done).length;
  if (card.planMarkdown?.trim()) {
    return `**Progreso: ${done}/${card.steps.length} sub-preguntas cerradas**\n\n`;
  }
  const items = card.steps
    .map((step) => `- ${step.done ? '[x]' : '[ ]'} ${step.text}`)
    .join('\n');
  return `## Plan — ${done}/${card.steps.length}\n\n${items}\n\n`;
}

function researchSourcesMarkdown(card: ResearchCardData): string {
  if (card.sources.length === 0) return '';
  const items = card.sources
    .map((source) => `${source.n}. [${source.title || source.url}](${source.url})`)
    .join('\n');
  return `\n## Fuentes\n\n${items}\n`;
}

/** The canvas view: the plan as written, then how the run is going.
 *
 *  The plan leads. It is the document the user is being asked to approve, and
 *  burying it under a status header made the canvas look like a progress panel
 *  that happened to quote a plan — with two competing `#` headings, the
 *  template's and the plan's. Call counts and source counts are execution
 *  state: the card in the chat already carries them, so here they are a
 *  footnote under a rule, not the headline. */
function researchDetailMarkdown(card: ResearchCardData): string {
  const plan = card.planMarkdown?.trim();
  const status = `\n\n---\n\n*${card.stats.toolCalls}/${card.stats.budget} llamadas · ${card.stats.sources} fuentes*\n`;
  if (!plan) {
    return [
      `# Investigación en curso${status}`,
      researchChecklistMarkdown(card),
      `## Fases\n\n${researchTimelineMarkdown(card)}\n`,
      researchSourcesMarkdown(card),
    ].join('\n');
  }
  return [
    plan,
    status,
    researchChecklistMarkdown(card),
    `## Fases\n\n${researchTimelineMarkdown(card)}\n`,
    researchSourcesMarkdown(card),
  ].join('\n');
}

/**
 * The run's reserved canvas document (`research:{run_id}`): the full timeline
 * streams there while running, the report lands when done (spec §B5.3).
 * Returns true when the document is ready to open.
 */
export function syncResearchCanvas(card: ResearchCardData): CanvasSnapshot | null {
  const canvas = ensureCanvasState();
  const id = card.canvasRef; // "research:{run_id}" — stable across events
  const existing = canvas.canvases.find((entry) => entry.id === id);
  const isDone = card.state === 'done';
  const report = reportFromMessages();

  // The report comes from the server. Reading it back out of the transcript
  // tied the report's home to whatever assistant message happened to be last
  // on screen, which is not a home at all.
  const content = isDone && (card.reportMarkdown || report)
    ? `${card.reportMarkdown || report}${researchSourcesMarkdown(card)}`
    : researchDetailMarkdown(card);
  // While the run is going the document IS the plan, so the tab carries the
  // plan's own heading. "Investigación en curso" is the fallback for a plan
  // that never got written, not the name of the document.
  const title = isDone
    ? (card.reportTitle || 'Informe de investigación')
    : (markdownHeading(card.planMarkdown) || 'Investigación en curso');

  if (existing) {
    existing.content = content;
    existing.title = title;
    // The card rides the document: the panel paints the run's four views
    // (plan · reasoning · sources · report) from it, while `content` stays
    // the markdown «Código», copy and download use.
    existing.research = card;
    return existing;
  }
  const created: CanvasSnapshot = {
    id,
    title,
    type: 'markdown',
    content,
    createdAt: Date.now(),
    research: card,
  };
  canvas.canvases.push(created);
  return created;
}

/** The run is alive but blocked on the user's verdict at the plan gate.
 *
 *  A third state the UI had no name for. `isGenerating` stays true through the
 *  gate — the turn really is open, parked inside the tool call that is waiting
 *  for Aceptar/Rechazar — so every "we are working" affordance fired while the
 *  agent was doing nothing at all: typing dots under the plan card and a
 *  "Render actualizándose" chip over a canvas nobody was writing to.
 *
 *  Defined once and read by both, rather than repeating the predicate at each
 *  site — the mistake `ProviderConfig` is still paying for. */
export function awaitingUserGate(): boolean {
  return app.researchCard?.state === 'plan';
}

/** Open the research canvas document in the existing canvas panel (mobile:
 *  the full-screen toggle) — no new panel component. */
export function openResearchCanvas(card: ResearchCardData): void {
  const canvas = ensureCanvasState();
  const doc = syncResearchCanvas(card);
  if (!doc) return;
  canvas.activeCanvasId = doc.id;
  canvas.viewMode = 'preview';
  canvas.active = true;
  canvas.userClosed = false;
}

/** Open a research report that has no live card behind it any more.
 *
 *  `researchCard` is transient: it dies on a session switch and on a reload,
 *  which is exactly when the persisted `research_report` message is all that
 *  is left of the run. The report opens at once, as before — the panel must
 *  not wait on a fetch — and then the conversation's saved cards are asked
 *  for: the one whose report is this message's text completes the document
 *  with its four views (plan · reasoning · sources · report). A failed
 *  request, no card or a mismatch all leave the plain report on screen,
 *  without an error in sight. */
export function openReportCanvas(message: ChatMessage): void {
  const content = message.content?.trim();
  if (!content) return;
  // The live card is still the better door when it is there — but only when
  // it IS this report. A live card of another run must not open in place of
  // the one that was asked for.
  const live = app.researchCard;
  if (live && live.reportMarkdown?.trim() === content) {
    openResearchCanvas(live);
    return;
  }
  openStandaloneReport(message, content);
  void completeReportFromSavedCard(message, content);
}

function openStandaloneReport(message: ChatMessage, content: string): void {
  const canvas = ensureCanvasState();
  const id = `research-report:${message.id}`;
  const title = markdownHeading(content) || 'Informe de investigación';
  const existing = canvas.canvases.find((entry) => entry.id === id);
  if (existing) {
    existing.content = content;
    existing.title = title;
  } else {
    canvas.canvases.push({
      id,
      title,
      type: 'markdown',
      content,
      createdAt: Date.now(),
    });
  }
  canvas.activeCanvasId = id;
  canvas.viewMode = 'preview';
  canvas.active = true;
  canvas.userClosed = false;
}

/** Best-effort completion of a standalone report with its run's saved card
 *  (`GET /api/research/{id}/cards`). Silent on every failure path. */
async function completeReportFromSavedCard(message: ChatMessage, content: string): Promise<void> {
  const sessionId = app.activeChatId;
  if (!sessionId) return;
  try {
    const res = await serverFetch(
      `${effectiveServerUrl()}/api/research/${encodeURIComponent(sessionId)}/cards`
    );
    if (!res.ok) return;
    const data: unknown = await res.json();
    const raw: unknown = Array.isArray(data)
      ? data
      : data && typeof data === 'object'
        ? (data as Record<string, unknown>).cards
        : undefined;
    if (!Array.isArray(raw)) return;
    const match = raw
      .map((entry) => parseResearchCard(entry))
      .find(
        (card): card is ResearchCardData =>
          card !== null && card.reportMarkdown?.trim() === content
      );
    if (!match) return;
    // The person may have moved on while the fetch was in flight: only
    // complete the document that is still this report and still on screen.
    const canvas = ensureCanvasState();
    const id = `research-report:${message.id}`;
    const existing = canvas.canvases.find((entry) => entry.id === id);
    if (!existing || canvas.activeCanvasId !== id) return;
    existing.research = match;
    existing.content = `${match.reportMarkdown ?? content}${researchSourcesMarkdown(match)}`;
    existing.title = match.reportTitle || existing.title;
  } catch {
    // Silent by design: the plain report is already open.
  }
}

/** The report to download. The card carries it when the server sent one; the
 *  marked chat message is the fallback for a run that finished before the
 *  server started serving it.
 *
 *  The marked message, not merely the last assistant one: since the report
 *  carries a `kind` the guess is no longer necessary, and "whatever the
 *  assistant said last" answered with the next ordinary reply once the
 *  conversation moved on. The last-assistant scrape stays for sessions
 *  written before the kind existed. */
export function reportFromMessages(): string | null {
  const served = app.researchCard?.reportMarkdown?.trim();
  if (served) return served;
  const reversed = [...app.messages].reverse();
  const marked = reversed.find((message) => message.kind === 'research_report');
  const last = marked ?? reversed.find((message) => message.role === 'assistant');
  return last && last.content?.trim() ? last.content.trim() : null;
}

function persistActiveChatId(): void {
  if (typeof localStorage === 'undefined') return;
  // A temporary conversation is not named anywhere outside this tab: it dies
  // with the page, so its id in this slot only arms the next one to be written
  // under it (see `chatIdOutsideTheTab`).
  const id = chatIdOutsideTheTab({
    activeChatId: app.activeChatId,
    incognito: app.incognito,
    sessions: app.chatSessions,
  });
  if (id) {
    localStorage.setItem(ACTIVE_CHAT_STORAGE_KEY, id);
  } else {
    localStorage.removeItem(ACTIVE_CHAT_STORAGE_KEY);
  }
}

/** The conversations this tab holds a copy of: a row in the list or a buffer of
 *  its own (a chat nobody has written in yet has an empty one). */
function heldChatIds(): string[] {
  return [...app.chatSessions.map((session) => session.id), ...Object.keys(app.chatMessages)];
}

/** Drop a conversation this tab never had. Only the open pane needs anything:
 *  if it was the one on screen it goes back to empty, and the memory (and the
 *  address, which follows the state) stops naming it. */
function forgetChatOutsideTheTab(id: string): void {
  if (app.activeChatId !== id) return;
  app.activeChatId = null;
  app.messages = [];
  delete app.chatMessages[id];
  app.canvas = createEmptyCanvas() as CanvasState;
  app.researchCard = null;
  app.isGenerating = false;
  app.incognito = false;
  persistActiveChatId();
}

/** Forget the open conversation when the server does not list it and this tab
 *  does not hold it: one deleted from another tab, or the temporary one whose
 *  address survived a reload. The pane is empty either way, but the id kept in
 *  the address is where the next turn would be written. */
export function forgetChatTheServerDoesNotList(id: string, listedIds: readonly string[]): void {
  if (!id.trim() || listedIds.includes(id) || heldChatIds().includes(id)) return;
  forgetChatOutsideTheTab(id);
}

function persistChatSessions(): void {
  if (SERVER_BACKED_CHAT_STATE) {
    persistActiveChatId();
    return;
  }
  if (typeof localStorage === 'undefined') return;

  const records: PersistedChatSession[] = app.chatSessions
    .filter((session) => !session.ephemeral)
    .map((session) => ({
      ...session,
      messages: cloneMessages(
        session.id === app.activeChatId
          ? app.messages
          : (app.chatMessages[session.id] ?? [])
      ),
    }));

  localStorage.setItem(CHAT_STORAGE_KEY, JSON.stringify(records));
  persistActiveChatId();
}

function buildSessionSummary(id: string, messages: ChatMessage[], existing?: ChatSession): ChatSession {
  const firstUser = messages.find((message) => message.role === 'user');
  const lastMeaningful = [...messages]
    .reverse()
    .find((message) => (message.content ?? '').trim().length > 0 || message.thinkingContent?.trim().length);

  const rawFallbackTitle = firstUser ? (firstUser.content ?? '').trim().slice(0, 60) : '';
  const defaultTitle = copyFor(app.locale).newConversation;
  const title = (existing?.title && !isPlaceholderSessionTitle(existing.title) && existing.title !== rawFallbackTitle)
    ? existing.title
    : (rawFallbackTitle || defaultTitle);

  const cleanLastContent = (lastMeaningful?.content ?? '').replace(/:::(?:canvas|canvasedit)[^\n]*\n[\s\S]*?(?::::end|$)/g, '').trim();
  const cleanFirstUserContent = (firstUser?.content ?? '').trim();
  const preview = cleanLastContent.slice(0, 120)
    || cleanFirstUserContent.slice(0, 120)
    || existing?.preview
    || '';
  // message.timestamp is always pre-formatted display text (e.g. "23:24"), never
  // a parseable date — see addUserMessage/mapWireMessages in ws.svelte.ts. It
  // can't be used for lastAt (Sidebar sorts by Date.parse(lastAt)). Only bump
  // lastAt to now() when new messages actually arrived since the last summary;
  // otherwise keep the existing value so merely viewing an old session doesn't
  // reorder it to the top.
  const hasNewActivity = !existing || existing.messageCount !== messages.length;
  const lastAt = hasNewActivity ? now() : (existing?.lastAt ?? now());

  return {
    id,
    title,
    preview,
    lastAt,
    // Only inherit the active project for a genuinely NEW session (no prior
    // summary). A pre-existing session that simply lacks a projectSlug must NOT
    // be adopted into whatever project happens to be active — that stamped the
    // previously-open conversation onto the active project when you started a
    // new chat / edited its draft. Its binding is set at creation (or read back
    // from the server's `workspace` field), never inferred here.
    projectSlug: existing ? existing.projectSlug : (app.activeProjectSlug ?? undefined),
    messageCount: messages.length,
    ephemeral: app.incognito || existing?.ephemeral,
  };
}

export function updateActiveChatSession(): void {
  const meaningfulMessages = app.messages.filter(
    (message) =>
      message.role === 'user'
      || message.role === 'assistant'
      || (message.content?.trim().length ?? 0) > 0
  );

  if (meaningfulMessages.length === 0) {
    if (app.activeChatId) {
      delete app.chatMessages[app.activeChatId];
      app.chatSessions = app.chatSessions.filter((session) => session.id !== app.activeChatId);
      app.activeChatId = null;
      persistChatSessions();
    }
    return;
  }

  // The id the turn may be written into, or a new one: a temporary conversation
  // is addressed only where this tab has it (see `chatIdForTurn`). The leftovers
  // of a reload are the case that matters — their id would put today's words
  // under yesterday's transcript.
  const sessionId =
    chatIdForTurn({
      activeChatId: app.activeChatId,
      incognito: app.incognito,
      knownIds: heldChatIds(),
    }) ?? crypto.randomUUID();
  const existing = app.chatSessions.find((session) => session.id === sessionId);
  const summary = buildSessionSummary(sessionId, meaningfulMessages, existing);

  app.activeChatId = sessionId;
  app.chatMessages[sessionId] = cloneMessages(app.messages);
  // Incognito sessions are listed in the sidebar in-memory (so you can navigate
  // in and out of them) but never persisted — persistChatSessions() drops
  // ephemeral entries, so they vanish on refresh (F5). That's the differentiator.
  app.chatSessions = [
    summary,
    ...app.chatSessions.filter((session) => session.id !== sessionId),
  ];

  persistChatSessions();
}

export function setChatSessionMetadata(
  id: string,
  patch: { title?: string; preview?: string; ephemeral?: boolean; projectSlug?: string },
): void {
  if (app.incognito && id === app.activeChatId && patch.ephemeral !== false) return;
  // A late update for a session the user already deleted (e.g. one more
  // stream chunk from an agent loop that hadn't noticed cancellation yet)
  // must not resurrect it via the placeholder-upsert below.
  if (isSessionDeleted(id)) return;
  const existing = app.chatSessions.find((session) => session.id === id);
  // Upsert: if the session isn't in the local list yet (e.g. server emitted
  // SessionUpdated before the next session_list arrived), create a placeholder
  // so the title still lands in the sidebar instead of being silently dropped.
  const base: ChatSession = existing ?? {
    id,
    title: '',
    preview: '',
    lastAt: now(),
  };

  const updated: ChatSession = {
    ...base,
    title: patch.title?.trim() || base.title,
    preview: patch.preview?.trim() || base.preview,
    projectSlug: patch.projectSlug ?? base.projectSlug,
    ephemeral: patch.ephemeral !== undefined ? patch.ephemeral : base.ephemeral,
    lastAt: now(),
  };

  app.chatSessions = [
    updated,
    ...app.chatSessions.filter((session) => session.id !== id),
  ];

  persistChatSessions();
}

export function replaceChatSessions(sessions: ChatSession[]): void {
  const projectBySession = new Map<string, string>();
  for (const project of app.projects) {
    for (const session of project.sessions) {
      projectBySession.set(session.id, project.slug);
    }
  }
  const existingById = new Map(app.chatSessions.map((session) => [session.id, session]));
  // One row per session. Its id is the key the sidebar draws, and this list
  // comes from the server as-is: a repeated row is one conversation, not two.
  const uniqueSessions = uniqueBy(sessions, (session) => session.id);
  const reconciledSessions = uniqueSessions.map((session) => ({
    ...session,
    projectSlug:
      session.projectSlug
      ?? projectBySession.get(session.id)
      ?? existingById.get(session.id)?.projectSlug,
  }));

  const visibleSessions = reconciledSessions.filter(
    (session) => !session.ephemeral && session.mode !== 'coder',
  );
  // In-memory incognito (ephemeral) sessions never come from the server or
  // persistence, so a session_list refresh must not wipe them — they're listed
  // in the sidebar and stay navigable until a full page reload (F5). Keep them.
  const ephemeralInMemory = app.chatSessions.filter(
    (session) => session.ephemeral && !visibleSessions.some((s) => s.id === session.id)
  );
  if (SERVER_BACKED_CHAT_STATE) {
    app.chatSessions = [...ephemeralInMemory, ...visibleSessions];
    return;
  }

  const currentActiveSummary = app.activeChatId
    ? app.chatSessions.find((session) => session.id === app.activeChatId)
    : undefined;

  const nextSessions = [...ephemeralInMemory, ...visibleSessions];
  if (
    currentActiveSummary
    && !nextSessions.some((session) => session.id === currentActiveSummary.id)
    && app.messages.length > 0
  ) {
    nextSessions.unshift(currentActiveSummary);
  }

  app.chatSessions = nextSessions;
  if (app.activeChatId && !app.chatSessions.some((session) => session.id === app.activeChatId)) {
    closeActiveChat(app);
  }
  persistChatSessions();
}

export function removeChatSession(id: string): void {
  markSessionDeleted(id);
  forgetSessionModelFor(id);
  delete app.chatMessages[id];
  app.chatSessions = app.chatSessions.filter((session) => session.id !== id);
  // The turn belonged to the conversation. A deleted one can no longer report
  // `done` or `error` here, so its generating/compacting marks have to go with
  // it — otherwise the sidebar keeps a spinner for a chat that is gone.
  app.generatingSessions.delete(id);
  app.compactingSessions.delete(id);
  delete app.pendingQuestions[id];
  if (app.activeChatId === id) {
    closeActiveChat(app);
    app.incognito = false;
    app.researchCard = null;
  }
  persistChatSessions();
}

// The stream layer (ws.svelte.ts) imports this module, not the reverse, so it
// hands over how to settle its in-flight buffer. It runs before any switch of
// the open chat, while app.activeChatId still names the chat being left.
let _settleOpenStream: (() => void) | null = null;
export function setSettleOpenStream(fn: (() => void) | null): void {
  _settleOpenStream = fn;
}

/**
 * The pane leaves the conversation it has open, before it shows another one.
 *
 * Two things only exist while a chat is on screen and have to survive the
 * switch: the streaming buffer (a reply half written, which `settle` flushes and
 * stops routing chunks to the pane) and the live transcript of a chat that is
 * still generating — that copy is the only one there is, so it is stashed where
 * background chunks land and where coming back merges it in.
 */
function leaveTheOpenChat(): void {
  if (!app.activeChatId) return;
  _settleOpenStream?.();
  if (app.isGenerating || app.generatingSessions.has(app.activeChatId)) {
    // Record it as generating: it is, and the keep-loop in
    // `hydrateServerChatSession` and the merge on return both read
    // generatingSessions. Only background traffic adds to that set, so a stream
    // that was never seen in the background was not kept.
    app.generatingSessions.add(app.activeChatId);
    app.chatMessages[app.activeChatId] = cloneMessages(app.messages);
  }
}

/**
 * The pane moves to a conversation the server holds, and its transcript follows.
 *
 * The chat list lives on the server, so the transcript of `id` arrives later
 * (`session_loaded`). The pane names it now anyway: the address bar and the
 * tab's presence say which conversation this is, and that is what makes
 * reloading land on it (lote 157). What was in this tab's buffer is what it
 * shows meanwhile.
 */
export function showServerChatSession(id: string): void {
  if (!id.trim() || app.activeChatId === id) return;
  leaveTheOpenChat();
  app.activeChatId = id;
  app.mode = 'chat';
  app.activeRemoteId = null;
  // Armed for the turn you were on, not for whatever you do next.
  app.deepResearch = false;
  app.messages = cloneMessages(app.chatMessages[id] ?? []);
  app.canvas = rebuildCanvasFromMessages(app.messages);
  app.researchCard = null;
  app.incognito = Boolean(app.chatSessions.find((session) => session.id === id)?.ephemeral);
  app.isGenerating = app.generatingSessions.has(id);
  // Deliberately no memory write: naming a conversation is not yet knowing what
  // it is. The address says which one this is (lote 157) and `session_loaded`
  // says it back; writing it here is how the id of a temporary was remembered as
  // an ordinary chat and survived the reload (09-12).
}

export function hydrateServerChatSession(session: ChatSession, messages: ChatMessage[]): void {
  // A temporary conversation exists only while this tab does (design 09-12). The
  // server keeps its file for a day, so an answer for one can arrive for a tab
  // that never had it — the address a reload left behind, a link someone pasted.
  // Adopting it is one reload's transcript coming back under the next one's.
  if (
    isLeftoverTemporaryChat({
      ephemeral: Boolean(session.ephemeral),
      id: session.id,
      knownIds: heldChatIds(),
    })
  ) {
    forgetChatOutsideTheTab(session.id);
    return;
  }

  const existing = app.chatSessions.find((entry) => entry.id === session.id);
  if (!session.projectSlug) {
    session = {
      ...session,
      projectSlug:
        existing?.projectSlug
        ?? app.projects.find((project) => project.sessions.some((entry) => entry.id === session.id))?.slug,
    };
  }

  if (app.activeChatId !== session.id) {
    leaveTheOpenChat();
  }

  if (SERVER_BACKED_CHAT_STATE) {
    // Preserve messages of ephemeral (temp/incognito) sessions that are still
    // listed in the sidebar — they aren't persisted server-side, so their only
    // copy lives in app.chatMessages. Same for sessions that are mid-stream:
    // their buffer holds the in-flight reply the server can't give back yet.
    const ephemeralIds = new Set(
      app.chatSessions.filter((s) => s.ephemeral).map((s) => s.id),
    );
    for (const id of Object.keys(app.chatMessages)) {
      if (id !== session.id && !ephemeralIds.has(id) && !app.generatingSessions.has(id)) {
        delete app.chatMessages[id];
      }
    }
  }

  // Returning to a generating session: the snapshot lacks the in-flight
  // assistant reply — merge the locally-buffered partial back so the stream
  // stays visible and keeps growing (level-1 resume). A reload has no buffer to
  // merge: the server catches it up with `stream_catchup` instead.
  const stillGenerating = app.generatingSessions.has(session.id);
  const merged = mergeInFlightAssistant(
    messages,
    app.chatMessages[session.id] ?? [],
    stillGenerating,
  );
  // Reloading the conversation already open (its new title fires one) must
  // not repaint it: keep the ids on screen when the lists line up.
  const hydrated =
    app.activeChatId === session.id ? keepLocalIds(app.messages, merged) : merged;
  if (app.activeChatId === session.id && hydrated === merged && app.messages.length) {
    // The lists did not line up, so every message is repainted. Say how they
    // differ, so the next flicker can be read in DevTools instead of guessed.
    const shape = (list: ChatMessage[]) =>
      list.map((m) => `${m.role[0]}${m.toolCalls?.length ? `+${m.toolCalls.length}t` : ''}`).join(' ');
    console.debug('[blazer] reload repaints the open conversation', {
      onScreen: shape(app.messages),
      fromServer: shape(merged),
    });
  }
  app.chatMessages[session.id] = cloneMessages(hydrated);
  app.messages = cloneMessages(hydrated);
  app.canvas = rebuildCanvasFromMessages(app.messages);
  app.researchCard = null;
  app.activeChatId = session.id;
  // The pair this chat talks with: the one the tab remembers for it, else the
  // server's default. Naming a chat is not choosing a model, so a pick made for
  // another conversation does not follow it here (design 2026-11-14, step 7).
  const pair = selectedPair(session.id);
  if (pair) selectPairForTurn(pair, session.id);
  else clearSelectedPair();
  app.incognito = Boolean(session.ephemeral);
  if (session.ephemeral) {
    // Ephemeral sessions are kept in the sidebar (in-memory only) so the
    // user can navigate in and out of them. They vanish on F5 because
    // persistChatSessions() filters them out.
    if (!app.chatSessions.some((entry) => entry.id === session.id)) {
      app.chatSessions = [session, ...app.chatSessions];
    }
    app.isGenerating = stillGenerating;
    app.mode = 'chat';
    persistActiveChatId();
    return;
  }
  app.chatSessions = [
    session,
    ...app.chatSessions.filter((entry) => entry.id !== session.id),
  ];
  app.isGenerating = stillGenerating;
  app.mode = 'chat';
  persistActiveChatId();
}

export function loadChatSession(id: string): void {
  app.activeRemoteId = null;
  if (app.activeChatId !== id) {
    _settleOpenStream?.();
    // Switching conversations disarms "Investigar". It belongs to the turn you
    // were about to send, and carrying it into another session turned the next
    // ordinary question there into a research run with no warning.
    app.deepResearch = false;
    // If generating, just mark done — the ws layer will drop orphaned chunks via _generatingSessionId
    if (app.isGenerating) {
      const last = app.messages.at(-1);
      if (last && last.role === 'assistant') last.done = true;
      app.isGenerating = false;
    }
    updateActiveChatSession();
  }

  const messages = app.chatMessages[id];
  if (!messages) {
    // Messages may be missing for ephemeral (temp/incognito) sessions whose
    // data was never persisted. Rather than leaving the UI in a "nothing
    // selected" limbo, activate the session id and clear the message list so
    // the sidebar shows it as selected and the user can start a fresh turn.
    const sessionEntry = app.chatSessions.find((s) => s.id === id);
    app.activeChatId = id;
    app.incognito = Boolean(sessionEntry?.ephemeral);
    app.messages = [];
    app.canvas = createEmptyCanvas() as CanvasState;
    app.isGenerating = false;
    app.mode = 'chat';
    persistActiveChatId();
    return;
  }

  app.activeChatId = id;
  app.incognito = Boolean(app.chatSessions.find((session) => session.id === id)?.ephemeral);
  app.messages = cloneMessages(messages);
  app.canvas = rebuildCanvasFromMessages(app.messages);
  app.researchCard = null;
  app.isGenerating = false;
  app.mode = 'chat';
  persistActiveChatId();
}

export function startNewChat(): void {
  _settleOpenStream?.();
  app.activeRemoteId = null;
  if (app.isGenerating) {
    const last = app.messages.at(-1);
    if (last && last.role === 'assistant') last.done = true;
    app.isGenerating = false;
  }
  updateActiveChatSession();
  app.incognito = false;
  app.messages = [];
  app.activeChatId = null;
  app.isGenerating = false;
  app.researchCard = null;
  // Armed for the turn you were on, not for whatever you do next.
  app.deepResearch = false;
  app.canvas = createEmptyCanvas() as CanvasState;
  app.mode = 'chat';
  app.pendingAgentSlug = null;
  // A new chat starts at the factory mode and at the server's default pair,
  // not at those of the chat that was open before (design 2026-11-14, step 7;
  // mode, 11-12).
  app.chatMode = DEFAULT_CHAT_MODE;
  // And with no agent picked there is no profile speaking either; the chip
  // picks the mode up again when the person chooses one (`openConversation`).
  app.agentChatMode = null;
  clearSelectedPair();
  persistActiveChatId();
}

export function ensureActiveChatSessionId(): string {
  // A temporary chat mints its id here too (an upload arrives before the first
  // message), and it is the same rule as a turn: only where this tab has it,
  // never in the id a reload left behind (see `chatIdForTurn`).
  const kept = chatIdForTurn({
    activeChatId: app.activeChatId,
    incognito: app.incognito,
    knownIds: heldChatIds(),
  });
  if (kept) return kept;

  const id = crypto.randomUUID();
  const title = copyFor(app.locale).newConversation;
  app.activeChatId = id;
  app.chatMessages[id] = [];
  if (app.incognito) {
    persistActiveChatId();
    return id;
  }
  app.chatSessions = [
    {
      id,
      title,
      preview: '',
      lastAt: now(),
      projectSlug: app.activeProjectSlug ?? undefined,
    },
    ...app.chatSessions.filter((session) => session.id !== id),
  ];
  persistChatSessions();
  return id;
}

export function requestChatSearchFocus(): void {
  app.mode = 'chat';
  app.chatSearchFocusNonce += 1;
}

/** Picking a row in the sidebar takes you to the pane it opens, and on a narrow
 *  window the sidebar is a drawer lying on top of that pane. One rule for every
 *  row — a conversation, a session on the person's computer, a job, *New job*,
 *  a mode tab — because they are all the same gesture. On a desktop column it
 *  stays open: the pane opens beside it, not under it. */
export function closeSidebarOnPick(): void {
  if (typeof window !== 'undefined' && isDrawerWidth(window.innerWidth)) {
    app.sidebarOpen = false;
  }
}

export function toggleLocale(): void {
  app.locale = app.locale === 'es' ? 'en' : 'es';
  persistLocale();
}

/** El tema elegido a mano (Ajustes), y recordado como el idioma. */
export function setTheme(theme: Theme): void {
  if (app.theme === theme) return;
  app.theme = theme;
  persistTheme();
}

/** El botón de la barra lateral: oscuro → claro → Fénix → oscuro. */
export function cycleTheme(): void {
  setTheme(nextTheme(app.theme));
}

export function fetchGithubAccounts(): void {
  serverFetch('/api/github/accounts')
    .then(r => r.json())
    .then(data => { if (data.accounts) app.githubAccounts = data.accounts; });
}

export function fetchGithubRepos(login: string): void {
  serverFetch(`/api/github/repos/${login}`)
    .then(r => r.json())
    .then(data => { if (data.repos) app.githubRepos = data.repos; });
}

export function fetchGithubBranches(login: string, fullName: string): void {
  if (!fullName.includes('/')) return;
  app.githubBranches = [];
  serverFetch(`/api/github/branches/${login}/${fullName}`)
    .then(r => {
      if (!r.ok || !r.headers.get('content-type')?.includes('json')) {
        return { branches: [] }; // Server returned HTML or non-OK
      }
      return r.json();
    })
    .then(data => { if (data.branches) app.githubBranches = data.branches; })
    .catch(() => { app.githubBranches = []; });
}

let coderPollTimer: ReturnType<typeof setTimeout> | null = null;

/** Keep asking about the jobs that are still working.
 *
 *  The server broadcasts a job's steps to the connection that launched it and
 *  to nobody else (`main.rs`), so a tab that reloads — or a second tab — froze
 *  on the last thing it had fetched: no more steps and no ending until the page
 *  was reloaded again (2026-11-30, captures 20 and 43). The transcript is
 *  written to disk as the agent works, so the list endpoint already answers
 *  with more than it did last time; asking again every few seconds is the
 *  smallest thing that catches up, and it needs no new frame, no per-job
 *  subscription on the server and no second way to read a job.
 *
 *  Stops as soon as no job is running, and the next `fetchCoderJobs` (a socket
 *  coming back, a job being launched) starts it again. */
function scheduleCoderPoll(jobs: CoderJob[]): void {
  if (coderPollTimer) clearTimeout(coderPollTimer);
  coderPollTimer = null;
  if (!hasLiveCoderJob(jobs)) return;
  coderPollTimer = setTimeout(() => {
    coderPollTimer = null;
    fetchCoderJobs();
  }, CODER_POLL_MS);
}

let coderLaunchTimer: ReturnType<typeof setTimeout> | null = null;

function clearCoderLaunchTimer(): void {
  if (coderLaunchTimer) clearTimeout(coderLaunchTimer);
  coderLaunchTimer = null;
}

// The Coder form launched a job and is waiting for `coder_job_started` or an
// `error`. Keeping this state here (not in the form) means the answer lands even
// if the form is unmounted meanwhile, and the button can stop accepting clicks.
export function startCoderLaunch(form: NonNullable<typeof app.pendingCoderForm>): void {
  app.pendingCoderForm = form;
  app.coderLaunching = true;
  app.coderLaunchError = null;
  // A launch that is never answered is not a launch in progress: the frame is
  // dropped when the socket is down, and nothing else would ever end the wait.
  // The timer is the whole authority on it (see `armCoderLaunchDeadline`).
  clearCoderLaunchTimer();
  coderLaunchTimer = armCoderLaunchDeadline(app, () => {
    coderLaunchTimer = null;
    return copyFor(app.locale).coderLaunchNoAnswer;
  });
}

// The launch was refused. The form keeps the message next to its button: the
// chat never saw the request, so it has nothing to show and nothing to retry.
export function failCoderLaunch(message: string): void {
  clearCoderLaunchTimer();
  app.coderLaunching = false;
  app.coderLaunchError = message;
  app.pendingCoderForm = null;
}

export function settleCoderLaunch(): void {
  clearCoderLaunchTimer();
  app.coderLaunching = false;
  app.coderLaunchError = null;
}

/** The form, for a job that does not exist yet: the sidebar's *New job* and the
 *  job panel's `+`. A job is what is left open, so asking for the form also
 *  leaves the session on the person's computer that was in front. */
export function openNewCoderJob(): void {
  app.activeRemoteId = null;
  app.coderState = 'idle';
  app.activeJobId = null;
}

/** A new job with the same task as one whose workspace is gone (lote 193).
 *
 *  The stopped job cannot be continued — the jail it was working in was cleaned
 *  up — so the pane offers the thing that can work: the form, filled with that
 *  job's repo, base branch and task. Nothing else is copied (the provider is the
 *  server's default again, and the branch is a new one), because those belong to
 *  the job that is over. */
export function startCoderJobLike(job: CoderJob): void {
  app.coderFormDraft = {
    repo: job.repo,
    base_branch: job.base_branch,
    prompt: job.task,
  };
  openNewCoderJob();
}

/** Open a job in the pane — from the list, a notice, or the job that started.
 *  A job is not a session of somebody's computer: the remote pane gives way. */
export function openCoderJob(id: string): void {
  app.activeRemoteId = null;
  app.activeJobId = id;
}

/** The Coder's home: the form that starts a new job.
 *
 *  Entering the tab lands here, never on the job or the remote session that
 *  was open last time — both stay in the sidebar to be opened by hand, and a
 *  job also has its own address (`/coder/<id>`) for a link or a reload. The
 *  list used to fill the pane with the newest job on every refresh, which is
 *  what made the form unreachable (2026-12-09). */
export function openCoderHome(): void {
  app.mode = 'coder';
  openNewCoderJob();
}

export function fetchCoderJobs(): void {
  serverFetch('/api/coder/jobs')
    .then(r => r.json())
    .then(data => {
      if (!Array.isArray(data.jobs)) return;
      // The mapping (status, messages, and the question a job is waiting on)
      // lives in `coderJobs.ts` so it can be tested without the store.
      const jobs = coderJobsFromApi(data);
      // A refresh is not a reset: it must not take back a step this tab was
      // already told about, nor forget the question a job is waiting on.
      app.coderJobs = mergeCoderJobs(app.coderJobs, jobs);
      // A job that is gone is not on screen either. Nothing is opened in its
      // place: the pane follows the person, not the list.
      if (app.activeJobId && !app.coderJobs.some((job: CoderJob) => job.id === app.activeJobId)) {
        app.activeJobId = null;
      }
      scheduleCoderPoll(app.coderJobs);
    });
}

// ---- Projects (agentes) ----

export function fetchProjects(): void {
  serverFetch('/api/projects')
    .then(r => r.json())
    .then(data => {
      if (Array.isArray(data)) app.projects = data;
    })
    .catch(() => { app.projects = []; });
}

export function setPendingAgentSlug(slug: string | null): void {
  app.pendingAgentSlug = slug;
}

export function enterProject(slug: string): void {
  app.activeProjectSlug = slug;
}

/** Open a session that runs on the person's computer. The pane watches it over
 *  its own socket; nothing of it goes through `load_session`. It belongs to the
 *  Coder tab, beside the jobs the server runs. */
export function openRemoteSession(id: string): void {
  if (!id.trim()) return;
  app.mode = 'coder';
  app.activeRemoteId = id;
}

export function closeRemoteSession(): void {
  app.activeRemoteId = null;
  app.mode = 'coder';
}

export function leaveProject(): void {
  app.activeProjectSlug = null;
}

export async function deleteProject(slug: string): Promise<boolean> {
  const res = await serverFetch(`/api/projects/${slug}`, { method: 'DELETE' });
  if (!res.ok) return false;
  app.projects = app.projects.filter((p) => p.slug !== slug);
  if (app.activeProjectSlug === slug) {
    leaveProject();
  }
  return true;
}

/** Opens the app's custom confirm modal instead of the native browser `confirm()`. */
/** Ask before doing something. The confirm uses the same modal slot as
 *  Settings, so it used to replace it, and closing it left nothing underneath:
 *  removing a provider dropped the user on the welcome screen (2026-11-02).
 *  The modal it covers is remembered and comes back when the confirm closes. */
export function confirmModal(message: string, onConfirm: () => void, confirmLabel?: string): void {
  const current = app.modal;
  const returnTo =
    current?.type === 'settings' || current?.type === 'agentProject' ? current : null;
  app.modal = { type: 'confirm', message, onConfirm, confirmLabel, returnTo };
}

function now(): string {
  return new Date().toISOString();
}
