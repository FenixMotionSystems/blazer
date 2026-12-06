use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::prompting::{ClientSurface, PromptWorkload};

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct ClientCapabilities {
    /// True when this client will execute tools locally and return results via ToolResult messages.
    /// False for web browsers and server-side surfaces that rely on server-side execution.
    pub executes_tools: bool,
    /// Which surface this client represents.
    #[serde(default)]
    pub surface: Option<ClientSurface>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct ClientContext {
    /// True when the client has the Canvas preview panel open for this turn.
    /// This is runtime metadata and must not be merged into the user message text.
    #[serde(default)]
    pub canvas_active: bool,
}

/// Messages sent from client (web UI / TUI) to server
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMessage {
    /// First message sent after WebSocket connect. Declares client identity and capabilities.
    Hello {
        capabilities: ClientCapabilities,
    },

    // Session management
    CreateSession {
        name: String,
        mode: String,
        #[serde(default)]
        surface: Option<ClientSurface>,
        /// Project slug to bind this session to (encapsulates it under the
        /// project + makes it project-agent/knowledge aware). None = global chat.
        #[serde(default)]
        project: Option<String>,
        /// Which of the project's agents this session talks to. None = the
        /// project's single/default agent (or no agent at all).
        #[serde(default)]
        agent_slug: Option<String>,
    },
    LoadSession {
        id: String,
        #[serde(default)]
        surface: Option<ClientSurface>,
    },
    ListSessions {
        #[serde(default)]
        surface: Option<ClientSurface>,
    },
    UpdateSessionMetadata {
        id: String,
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        preview: Option<String>,
        #[serde(default)]
        surface: Option<ClientSurface>,
        #[serde(default)]
        ephemeral: Option<bool>,
    },
    DeleteSession {
        id: String,
        #[serde(default)]
        surface: Option<ClientSurface>,
    },
    MoveSessionToProject {
        id: String,
        // alias: the web client shipped sending camelCase; without it serde
        // drops the field and default=None silently unlinks instead of moving.
        #[serde(default, alias = "projectSlug")]
        project_slug: Option<String>,
        #[serde(default)]
        surface: Option<ClientSurface>,
    },

    // Chat — clients may send either:
    // - legacy inline/base64 `attachments`
    // - already-uploaded `attachment_ids` (preferred for server-backed web flows)
    Message {
        content: String,
        session_id: Option<String>,
        #[serde(default)]
        mode: Option<String>,
        #[serde(default)]
        attachments: Vec<String>,
        #[serde(default)]
        attachment_ids: Vec<String>,
        #[serde(default)]
        surface: Option<ClientSurface>,
        #[serde(default)]
        workload: Option<PromptWorkload>,
        #[serde(default)]
        ephemeral: bool,
        #[serde(default)]
        client_context: Option<ClientContext>,
        #[serde(default)]
        provider_id: Option<String>,
        #[serde(default)]
        model: Option<String>,
        #[serde(default)]
        builder_mode: bool,
        /// This turn is the configuration designer (lote 40): its own prompt,
        /// its five tools, its draft, and the key the person pasted in the chat
        /// taken out before the model reads it. Separate from `builder_mode`
        /// because the two designers change different things — an agent, or
        /// `providers.json` and `generation-models.json`.
        #[serde(default)]
        config_designer: bool,
        /// Project slug this turn belongs to (project-agent chats). Resolves the
        /// knowledge manifest + scopes `knowledge_search` to this project.
        /// None = global chat (no project knowledge), unchanged behaviour.
        #[serde(default)]
        project: Option<String>,
        /// Which of the project's agents this turn talks to. None = the
        /// project's single/default agent (or no agent at all).
        #[serde(default)]
        agent_slug: Option<String>,
        /// Reasoning effort for THIS turn. Effort has been a property of the
        /// model shared by every surface and session, so changing it in the TUI
        /// also changed it for the web and for every sub-agent. Sending it per
        /// turn lets a surface decide how hard to think without reconfiguring
        /// the model for everyone. None keeps the model-wide setting.
        #[serde(default)]
        reasoning_effort: Option<String>,
        /// Deep Research for THIS turn (web-only, per-chat toggle): the turn
        /// runs as a research run — plan → approval gate → search/read loop →
        /// cited report. None = normal turn. Sticky per chat, not persisted on
        /// the message; the client re-sends it on every message.
        #[serde(default)]
        deep_research: Option<bool>,
        /// `/compact` for THIS message: not a turn. The server builds the same
        /// agent a turn would (the session's own provider and model, or the
        /// compaction slot when one is declared) and runs the manual compaction
        /// on it instead of calling the model with a prompt, so `content` is
        /// ignored and nothing is written as a user message. The frames are the
        /// ordinary `compacting` and `compacted` ones.
        #[serde(default)]
        compact: bool,
    },

    /// Inject a user message into an already-running agent session.
    /// The server drains this into the next tool-result context window turn.
    InjectUserMessage {
        session_id: String,
        content: String,
        #[serde(default)]
        attachment_ids: Vec<String>,
        #[serde(default)]
        client_context: Option<ClientContext>,
        /// "Send now": cut the call in progress so the message is read at
        /// once. Without it the message waits for the next point where the
        /// model can take it (a tool result, or the end of the reply).
        #[serde(default)]
        steer: bool,
        /// The client's id for the message. With it the message waits in the
        /// session's queue, where the messages below can still change it, and
        /// its delivery is reported with this id.
        #[serde(default)]
        client_id: Option<String>,
    },

    /// Replace the words of a message still waiting in the queue.
    EditQueuedMessage {
        session_id: String,
        id: String,
        content: String,
    },

    /// Hold a waiting message back while it is being edited, or release it.
    LockQueuedMessage {
        session_id: String,
        id: String,
        locked: bool,
    },

    /// Withdraw a waiting message.
    RemoveQueuedMessage {
        session_id: String,
        id: String,
    },

    /// "Send now" for a message already waiting: cut the call in progress so
    /// it is read at once.
    SteerQueuedMessage {
        session_id: String,
        id: String,
    },

    /// Runtime/client metadata for an active agent. This is injected as a system
    /// reminder, not as user-authored chat content.
    RuntimeContext {
        session_id: String,
        content: String,
    },

    // Control
    /// Stop the generation running in ONE conversation.
    ///
    /// The conversation is required (2026-11-30): this order used to carry no
    /// `session_id` and the server answered it by cancelling every live
    /// generation it had, so a stop in one chat cut another one — and a stop
    /// that named nothing at all cut them all. A stop without it is refused
    /// with an error instead of silently emptying the server.
    StopGeneration {
        #[serde(default)]
        session_id: Option<String>,
    },
    /// Change the session's permission mode (ask / edit / auto / plan). The web
    /// sends it for a session it follows remotely; the server relays it to the
    /// owner, which applies it exactly as `/mode` would. A chat living on the
    /// server changes mode by sending `mode` with its next message instead.
    SetPermissionMode {
        session_id: String,
        mode: String,
    },
    ApproveToolExecution {
        id: String,
        /// Optional approval payload (batch approval: which `swarm_spawn`
        /// members the user selected). `None` = approve everything — old
        /// clients and the web auto-approval send no payload.
        #[serde(default)]
        payload: Option<serde_json::Value>,
    },
    RejectToolExecution {
        id: String,
    },

    // Coder job lifecycle
    /// Launch an autonomous coder agent job against a GitHub repo.
    LaunchCoderJob {
        session_id: String,
        /// "owner/repo" format
        repo: String,
        base_branch: String,
        prompt: String,
        #[serde(default)]
        attachment_ids: Vec<String>,
        /// Optional provider override (server catalog ID, e.g. "openai", "custom").
        #[serde(default)]
        provider_id: Option<String>,
        /// Optional model name override for the selected provider.
        #[serde(default)]
        model: Option<String>,
        /// The project the job belongs to (DA5): its knowledge and memory come
        /// with the job, and its scope names the runner workspace. Absent keeps
        /// what the session already had.
        #[serde(default)]
        project: Option<String>,
    },
    /// Cancel a running coder job, by job id.
    ///
    /// It used to be the session id, and the server found the job with
    /// `values().find(|j| j.session_id == …)`: with two jobs in one conversation
    /// the order landed on whichever the map yielded first, not on the one the
    /// tab was showing. A job id is unambiguous, and it is what the tab has.
    CancelCoderJob {
        job_id: String,
    },
    /// Send a clarification/pointer to a RUNNING coder job without stopping it.
    /// Injected as a user turn at the agent's next iteration boundary.
    SteerCoderJob {
        job_id: String,
        text: String,
    },
    /// Answer a question the coder agent asked (AskUserQuestion). Delivered to the
    /// agent as a UserInputResponse so it resumes from where it blocked.
    AnswerCoderQuestion {
        job_id: String,
        answer: String,
    },

    // GitHub OAuth (Device Flow)
    /// Initiate GitHub Device Flow — server returns GithubDeviceCode.
    #[serde(rename = "github_connect", alias = "git_hub_connect")]
    GitHubConnect,
    /// Disconnect / remove a stored GitHub account.
    #[serde(rename = "github_disconnect", alias = "git_hub_disconnect")]
    GitHubDisconnect {
        login: String,
    },
    /// List repos for a stored account.
    #[serde(rename = "github_list_repos", alias = "git_hub_list_repos")]
    GitHubListRepos {
        login: String,
    },

    /// Revert the agent's file edits to the state recorded at `snapshot_id`
    /// (via the shadow git snapshot system) and truncate the session
    /// `history` to `up_to` messages. Both operations are performed
    /// atomically server-side so the chat and the filesystem stay in sync.
    RevertToSnapshot {
        session_id: String,
        snapshot_id: String,
        /// Number of messages to KEEP at the head of the history.
        up_to: usize,
    },

    // Heartbeat
    Ping,

    /// Accept or drop a skill the agent proposed (`skill_proposal`). Handled
    /// by the server on its own: the agent need not be running.
    AnswerSkillProposal {
        session_id: String,
        id: String,
        accept: bool,
        #[serde(default)]
        surface: Option<crate::prompting::ClientSurface>,
    },

    /// Respond to a question from the agent.
    AnswerUserQuestion {
        session_id: String,
        id: String,
        answer: String,
    },

    /// Client-executed tool result — sent when the client runs a tool locally
    /// and returns the result to the server so the agent can continue without
    /// re-executing the tool server-side.
    ToolResult {
        id: String,
        output: String,
        is_error: bool,
        #[serde(default)]
        approval_origin: Option<String>,
        /// Session that owns this tool call — must match the session_id from ToolRequest.
        session_id: String,
    },
}

/// Messages sent from server to client (web UI / TUI)
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMessage {
    // Connection
    Connected {
        server_version: String,
    },
    Pong,

    // Session
    SessionCreated {
        session: Session,
    },
    SessionLoaded {
        session: Session,
        messages: Vec<ChatMessage>,
    },
    SessionList {
        sessions: Vec<Session>,
    },
    SessionUpdated {
        session: Session,
    },
    // An MCP server changed state; not tied to a session — { "type": "mcp_status", "server": "...", "state": "lost" | "recovered" | "down" | "signin" | "authenticated", "detail": "..." }
    // `signin` is a connector the server owns that answered 401: the browser
    // that finishes it comes back to this server's `/api/mcp/oauth/callback`
    // (lote 119).
    McpStatus {
        server: String,
        state: String,
        detail: String,
    },
    // Out-of-band skill reflection notice — { "type": "skill_notice", "text": "...", "session_id": "..." }
    // Sent AFTER `done`; the client renders it as a separate system/info bubble.
    SkillNotice {
        text: String,
        session_id: String,
    },
    // The post-turn reflection proposes a skill; saved only if the person
    // accepts — { "type": "skill_proposal", "session_id", "id", "name", "description" }.
    SkillProposal {
        session_id: String,
        id: String,
        name: String,
        description: String,
    },
    // A message sent while the agent worked has just reached the model —
    // { "type": "user_message_delivered", "session_id": "..." }. Deliveries
    // arrive in the order the messages were sent; `id` is the client's id for
    // a message that waited in the session's queue (edit/lock/withdraw).
    UserMessageDelivered {
        session_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<String>,
    },
    // Permission mode changed mid-session via the switch_mode tool —
    // { "type": "permission_mode_changed", "mode": "plan", "previous": "default", "session_id": "..." }
    PermissionModeChanged {
        mode: String,
        previous: String,
        session_id: String,
    },
    // A watcher's order lost the race: another watcher had already answered
    // that permission or question, so it was never delivered to the session's
    // owner — { "type": "remote_order_rejected", "session_id": "...",
    // "id": "t1", "reason": "..." }
    RemoteOrderRejected {
        session_id: String,
        id: String,
        reason: String,
    },
    // What a session whose owner is somewhere else is doing right now —
    // { "type": "remote_state_changed", "session_id": "...", "state":
    // "idle" | "working" | "waiting_permission" | "waiting_answer" }. Sent to
    // watchers so the web does not have to poll the session list for it.
    RemoteStateChanged {
        session_id: String,
        state: String,
    },
    SessionDeleted {
        id: String,
    },
    SessionMovedToProject {
        id: String,
        project_slug: Option<String>,
    },

    // A new generation of the model starts inside the turn, so the surface
    // closes the message it is writing before the next `chunk` arrives —
    // { "type": "new_generation", "session_id": "..." }. Two generations of one
    // turn used to share a message and a reasoning block otherwise (29-11).
    NewGeneration {
        session_id: String,
    },

    // Streaming response — { "type": "chunk", "content": "...", "session_id": "..." }
    Chunk {
        content: String,
        session_id: String,
    },

    // Thinking / reasoning — { "type": "thinking", "content": "...", "session_id": "..." }
    /// A `canvas` call still being written: its content so far, so the web
    /// can draw it live (2026-11-02). The finished `tool_call` replaces it.
    CanvasPreview {
        #[serde(skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        canvas_type: Option<String>,
        content: String,
        session_id: String,
    },
    Thinking {
        content: String,
        session_id: String,
    },

    // What the reply being written has produced so far — sent to a connection
    // that arrives mid-answer (a page reload, F5), right after `session_loaded`,
    // and only when a turn is still writing: the transcript on disk carries no
    // reply until the turn ends, so without this the bubble started blank and
    // grew only from the next chunk on.
    // { "type": "stream_catchup", "text": "...", "thinking": "...", "session_id": "..." }
    /// Replaces what the surface holds for the reply in flight. It is not a
    /// delta: the surface may show it as many times as it arrives.
    StreamCatchup {
        text: String,
        thinking: String,
        session_id: String,
    },

    // A call the turn decided not to run. Sent instead of `tool_request` to a
    // client that runs tools: a request there is permission to run, and a
    // refused call must never be one. Clients that do not know it ignore it.
    ToolNotRun {
        id: String,
        name: String,
        args: serde_json::Value,
        reason: String,
        session_id: String,
    },

    // Server notifies about tool being executed — { "type": "tool_request", "id": "...", "name": "ReadFile", "args": {...}, "requires_approval": true, "session_id": "..." }
    ToolRequest {
        id: String,
        name: String,
        args: serde_json::Value,
        requires_approval: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        risk_warning: Option<String>,
        session_id: String,
    },

    // Tool execution result — { "type": "tool_result", "id": "...", "output": "...", "session_id": "...", "success": true, "error": null }
    ToolResult {
        id: String,
        output: String,
        session_id: String,
        success: bool,
        error: Option<String>,
    },

    // Tool progress update
    ToolProgress {
        id: String,
        percent: u8,
        message: String,
        session_id: String,
        /// The tool's name, when the sender knows it. Optional on purpose: a
        /// client from before this field ignores it, and a server from before
        /// it simply omits it — the web falls back to the call it already has.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tool_name: Option<String>,
    },

    // The agent draft changed, so the panel redraws its form —
    // { "type": "agent_draft", "session_id": "...", "draft": {...},
    // "warnings": ["..."] }. The draft no longer travels in every message the
    // panel sends nor in the designer's system prompt: the server holds it, the
    // tool that changes it runs here, and this frame is how the form hears
    // about it (DA2). A draft whose data did not change is still sent when the
    // warnings did — that is the validation's whole point.
    AgentDraft {
        session_id: String,
        /// The draft exactly as stored: only the fields that are set.
        draft: serde_json::Value,
        /// What needs correcting, in the person's own words. Empty when the
        /// patch was accepted whole.
        warnings: Vec<String>,
        /// Which caller changed it: `designer` when the model wrote a field,
        /// `person` when the «Configurar» form saved one by hand. The panel
        /// uses it to know whether it must repaint its own inputs.
        #[serde(default)]
        source: String,
    },

    // Generation complete — { "type": "done", "tokens_used": 123, "duration_ms": 456, "tokens_per_sec": 7.8, "estimated_context_tokens": 2048, ..., "session_id": "..." }
    Done {
        tokens_used: usize,
        duration_ms: u64,
        tokens_per_sec: f32,
        estimated_context_tokens: usize,
        max_context_tokens: usize,
        compaction_trigger_tokens: usize,
        /// Input tokens of the last LLM call (= real context size, not cumulative).
        #[serde(default)]
        last_input_tokens: u64,
        /// Output tokens of the last LLM call.
        #[serde(default)]
        last_output_tokens: u64,
        session_id: String,
    },

    // A compaction rung started (Auto/Micro/Emergency, every one of them,
    // not just Auto — design point 7) — { "type": "compacting",
    // "session_id": "..." }. The web shows a transient "compacting…"
    // affordance.
    Compacting {
        session_id: String,
    },

    // A compaction rung finished (summary/prune/emergency) — the web shows a
    // distinct, expandable "session compacted" marker (overlaid on the
    // background, not a chat bubble).
    Compacted {
        messages_compacted: usize,
        tokens_before: usize,
        tokens_after: usize,
        part: u32,
        session_id: String,
        summary: String,
        /// Before/after report (design point 6): rung, trigger, messages and
        /// tokens before/after, what was dropped, and the error if the
        /// summary call failed. Opaque JSON here — `CompactionReport` lives
        /// in `blazer-core`, which depends on this crate, not the reverse.
        /// The web's `CompactionReport` type in
        /// `src/lib/chat/compactionMarker.ts` mirrors its shape.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        report: Option<serde_json::Value>,
    },

    // Mode changed
    ModeChanged {
        mode: String,
    },

    // Error — { "type": "error", "message": "...", "session_id": "...",
    // "code": "..." }. `code` is the key of a message the SERVER worded: the
    // web translates it into the reader's language and falls back to `message`
    // when it does not know the key or an older server sent none. The server
    // speaks no language of its own, and a sentence written here reaches half
    // the people in the wrong one (2026-12-01).
    Error {
        message: String,
        session_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        code: Option<String>,
    },

    // ─── Mid-session injection ───────────────────────────────────────────────
    /// Confirmation that the user's injected message was queued for the agent.
    UserMessageInjected {
        session_id: String,
        content: String,
    },

    // ─── Coder job lifecycle ─────────────────────────────────────────────────
    /// Agent has created the branch and started working.
    CoderJobStarted {
        session_id: String,
        job_id: String,
        branch: String,
    },
    /// Incremental progress event (step description).
    CoderJobProgress {
        session_id: String,
        job_id: String,
        step: String,
        message: String,
    },
    /// Job finished. pr_url is None if auto-PR was skipped/failed.
    CoderJobDone {
        session_id: String,
        job_id: String,
        pr_url: Option<String>,
        branch: String,
    },
    /// Job failed or was cancelled. `code` is the same key `Error` carries: the
    /// server's own wording (a job cut short by a restart), translated by the
    /// web, with `message` as the fallback.
    CoderJobError {
        session_id: String,
        job_id: String,
        message: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        code: Option<String>,
    },

    // ─── GitHub OAuth (Device Flow) ──────────────────────────────────────────
    /// Server has obtained a device code; client shows the code + URL to the user.
    GithubDeviceCode {
        user_code: String,
        verification_uri: String,
        expires_in: u64,
    },
    /// GitHub has confirmed the user authenticated.
    GithubAuthed {
        login: String,
    },
    /// GitHub OAuth device flow expired or was rejected.
    GithubAuthFailed {
        reason: String,
    },
    /// A GitHub account was removed from the server.
    GithubLogout {
        login: String,
    },
    /// List of available GitHub accounts stored on the server.
    GithubAccountList {
        accounts: Vec<GithubAccountView>,
    },
    /// List of repos for an account.
    RepoList {
        login: String,
        repos: Vec<String>,
    },

    /// The agent is asking the user a question.
    AskUserQuestion {
        session_id: String,
        id: String,
        question: String,
        options: Vec<String>,
        allow_freeform: bool,
    },

    /// Deep Research run status (spec §B5): the compact card in the chat flow
    /// and, via `canvas_ref`, the full-size detail in the canvas panel.
    ResearchCard(ResearchCard),
}

/// Deep Research card payload (spec §B5). `canvas_ref` = the reserved canvas
/// document id (`research:{run_id}`) the full timeline/report streams into.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResearchCard {
    /// Snake_case on the wire, deliberately, while the rest of this struct is
    /// camelCase.
    ///
    /// `session_id` is an ENVELOPE field, not payload: the web client routes
    /// every incoming frame by `msg.session_id` (`ws.svelte.ts`) before it ever
    /// looks at what kind of message it is, and every other `ServerMessage`
    /// variant spells it that way. Letting `rename_all` camelise it emitted
    /// `sessionId`, the router read `undefined`, and the entire feature was dead
    /// on arrival — no card, no gate buttons, no canvas stream.
    ///
    /// Fixed here rather than by teaching the router `sessionId ?? session_id`:
    /// the router is generic, and a per-message exception would leave the same
    /// trap armed for the next camelCase payload struct.
    #[serde(rename = "session_id")]
    pub session_id: String,
    /// `"plan"` (proposal awaiting approval) | `"running"` | `"done"`.
    pub state: String,
    /// The run's reserved canvas document: `research:{run_id}`.
    pub canvas_ref: String,
    /// One/two-line plan summary (state=plan) — the card's gate copy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_summary: Option<String>,
    /// The gate ask's id (state=plan) — accept/reject answers reuse the
    /// AnswerUserQuestion channel.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ask_id: Option<String>,
    /// Report title (state=done).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report_title: Option<String>,
    /// One-line takeaway (state=done).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub takeaway: Option<String>,
    /// Accumulating phase timeline; the card shows the tail, the canvas the
    /// full list.
    pub phases: Vec<ResearchPhase>,
    pub stats: ResearchStats,
    /// The plan's sub-questions as a checklist, straight from the plan file.
    /// This is what the user approves at the gate and what the card shows
    /// ticking off while the run works — the same list, all the way through.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<ResearchStep>,
    /// Citations gathered so far, for the canvas's source list.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<ResearchSource>,
    /// The finished report (state=done), served by the server rather than
    /// scraped back out of the chat transcript.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report_markdown: Option<String>,
    /// The plan in full. The card shows a one-line summary because it must
    /// stay small; approving something you can only read one line of is not
    /// approving it, so the whole text travels for the canvas to show.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_markdown: Option<String>,
}

/// One sub-question of the plan, and whether the run has closed it.
///
/// Ticked by the agent itself with `plan_edit` — `- [ ]` becomes `- [x]` —
/// rather than guessed from tool traffic. Nothing in the run's tool stream
/// says which sub-question a given search belongs to, so a derived tick would
/// be a confident lie; the agent is the only party that knows.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResearchStep {
    pub text: String,
    pub done: bool,
}

/// One citation: its number, where it came from, and what it was called.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResearchSource {
    pub n: u64,
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

/// One phase line of the research timeline: a 1–2 line summary of what the
/// phase accomplished (e.g. "🔎 6 fuentes sobre X — clave: …").
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResearchPhase {
    pub icon: String,
    pub label: String,
    pub summary: String,
    pub elapsed_s: u64,
    /// `"active"` | `"done"`.
    pub status: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResearchStats {
    pub tool_calls: u64,
    pub budget: u64,
    pub sources: u64,
}

/// Lightweight view of a stored GitHub account sent to the UI.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GithubAccountView {
    pub login: String,
    pub avatar_url: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Session {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub preview: Option<String>,
    pub mode: String,
    pub workspace: String,
    #[serde(default)]
    pub agent_slug: Option<String>,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub updated_at: chrono::DateTime<chrono::Utc>,
    pub message_count: usize,
    #[serde(default)]
    pub ephemeral: bool,
    /// Where a session that does not live on this server runs: `remote` for one
    /// whose owner is a TUI or host somewhere else. `None` for the server's own.
    /// Skipped when absent so the many frames that describe a local session are
    /// exactly what they were.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    /// The computer the session runs on, for a remote one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine: Option<String>,
    /// Whether its owner is connected right now.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connected: Option<bool>,
    /// What it is doing (`idle`, `working`, `waiting_permission`,
    /// `waiting_answer`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatAttachment {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub mime_type: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub relative_path: Option<String>,
    #[serde(default)]
    pub size_bytes: Option<u64>,
}

/// The user-facing name a published artifact should carry: the human label the
/// agent chose, but always ending in the stored file's real extension — one
/// extension, at the end, whatever the label carries in the middle.
///
/// The label is frequently chosen with no extension (e.g. "PowerToys
/// Components Overview"), while the stored file always keeps one. A name built
/// from the bare label dropped the extension and landed on Windows/macOS as an
/// extension-less "file of unknown type" (live bug 2026-07-12). Two separate
/// code paths compute this name — the download `Content-Disposition` header
/// (blazer-server) and the wire attachment `name` that drives the browser's
/// `a.download` (blazer-core) — so it lives here, in the shared crate, to keep
/// them from diverging. `stored_name` is the on-disk filename (uuid-prefixed,
/// with the real extension); `label` is the agent's chosen name, if any.
pub fn artifact_download_name(label: Option<&str>, stored_name: &str) -> String {
    let base = label
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(stored_name)
        .replace('"', "");
    let Some(ext) = stored_extension(stored_name) else {
        return base;
    };
    // The name already ends in the file's own extension: nothing to add.
    if ends_with_extension(&base, ext) {
        return base;
    }
    // The extension is not at the end, so something is written after it — the
    // title a person reads, which is not part of a filename. What comes before
    // it, extension included, is the file's own name.
    if let Some(cut) = extension_position(&base, ext) {
        return base[..cut].to_string();
    }
    format!("{base}.{ext}")
}

/// The extension the stored file really carries.
///
/// `Path::extension` takes everything after the LAST dot, and a stored name is
/// `<id>-<sanitized label>`: the label's own dots survive, and so do the
/// underscores a sanitizer leaves behind. So `…alumno.ipynb__Opci_n_B__…` has an
/// "extension" of `ipynb__Opci_n_B__…` by that rule — not an extension at all,
/// which is what made the download name grow a second one.
///
/// What counts instead is a dotted run of 1 to 8 ASCII alphanumerics closed by
/// something that is not one (the `_`, a space, or the end of the name). The
/// LAST of those is the file's, because a name may carry a version before it
/// (`informe-v1.2.md`).
fn stored_extension(stored_name: &str) -> Option<&str> {
    let bytes = stored_name.as_bytes();
    let mut found = None;
    for (dot, byte) in bytes.iter().enumerate() {
        if *byte != b'.' {
            continue;
        }
        let mut end = dot + 1;
        while end < bytes.len() && bytes[end].is_ascii_alphanumeric() {
            end += 1;
        }
        let length = end - dot - 1;
        if (1..=8).contains(&length) {
            found = Some(&stored_name[dot + 1..end]);
        }
    }
    found
}

fn ends_with_extension(name: &str, ext: &str) -> bool {
    if name.len() < ext.len() + 1 || !name.is_char_boundary(name.len() - ext.len()) {
        return false;
    }
    let split = name.len() - ext.len();
    name[split..].eq_ignore_ascii_case(ext) && name[..split].ends_with('.')
}

/// Where `.ext` ends, when it appears with something after it.
///
/// Only a closed run counts, so `nota.md5` is not a note and `(v1.2` is not an
/// extension ending in `2`; the search takes the first place the file's own
/// extension is really written, which is where the title begins.
fn extension_position(name: &str, ext: &str) -> Option<usize> {
    let bytes = name.as_bytes();
    let mut start = 0;
    while start + 1 + ext.len() <= bytes.len() {
        if bytes[start] == b'.'
            && bytes[start + 1..start + 1 + ext.len()].eq_ignore_ascii_case(ext.as_bytes())
        {
            let end = start + 1 + ext.len();
            if end == bytes.len() || !bytes[end].is_ascii_alphanumeric() {
                return Some(end);
            }
        }
        start += 1;
    }
    None
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ChatMessage {
    pub id: String,
    pub role: MessageRole,
    pub content: String,
    pub thinking: Option<String>,
    pub tools: Vec<ToolExecution>,
    #[serde(default)]
    pub attachments: Vec<ChatAttachment>,
    /// What kind of message this is, when it is not just prose. See
    /// `SessionEntry::Assistant::kind` in `blazer-core`. `None` for ordinary
    /// prose, which is nearly all of them.
    #[serde(default)]
    pub kind: Option<String>,
    pub timestamp: chrono::DateTime<chrono::Utc>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MessageRole {
    User,
    Assistant,
    System,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ToolExecution {
    pub id: String,
    pub tool_name: String,
    pub args: serde_json::Value,
    pub status: ToolStatus,
    pub result: Option<ToolExecutionResult>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolStatus {
    Pending,
    AwaitingApproval,
    Running { percent: u8, elapsed_ms: u64 },
    Success { duration_ms: u64 },
    Error { message: String },
    Rejected,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ToolExecutionResult {
    pub success: bool,
    pub output: String,
    pub error: Option<String>,
    pub metadata: ToolMetadata,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct ToolMetadata {
    pub duration_ms: u64,
    pub bytes_read: Option<usize>,
    pub bytes_written: Option<usize>,
    pub files_affected: Vec<String>,
}

impl Session {
    pub fn new(name: String, mode: String, workspace: String) -> Self {
        let now = chrono::Utc::now();
        Self {
            id: Uuid::new_v4().to_string(),
            name,
            preview: None,
            mode,
            workspace,
            agent_slug: None,
            created_at: now,
            updated_at: now,
            message_count: 0,
            ephemeral: false,
            origin: None,
            machine: None,
            connected: None,
            state: None,
        }
    }
}

impl ChatMessage {
    pub fn new_user(content: String) -> Self {
        Self {
            id: Uuid::new_v4().to_string(),
            role: MessageRole::User,
            content,
            thinking: None,
            tools: Vec::new(),
            attachments: Vec::new(),
            kind: None,
            timestamp: chrono::Utc::now(),
        }
    }

    pub fn new_assistant(content: String) -> Self {
        Self {
            id: Uuid::new_v4().to_string(),
            role: MessageRole::Assistant,
            content,
            thinking: None,
            tools: Vec::new(),
            attachments: Vec::new(),
            kind: None,
            timestamp: chrono::Utc::now(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// DA5, task 5: a coder job can run inside a project, and the form says
    /// which one. Older clients send nothing and keep the session's own scope.
    #[test]
    fn a_coder_launch_can_name_its_project() {
        let named: ClientMessage = serde_json::from_str(
            r#"{"type":"launch_coder_job","session_id":"sess-a","repo":"o/r","base_branch":"main","prompt":"hazlo","project":"zorro"}"#,
        )
        .expect("a launch naming its project");
        assert!(matches!(
            named,
            ClientMessage::LaunchCoderJob { project: Some(ref slug), .. } if slug == "zorro"
        ));

        let old_client: ClientMessage = serde_json::from_str(
            r#"{"type":"launch_coder_job","session_id":"sess-a","repo":"o/r","base_branch":"main","prompt":"hazlo"}"#,
        )
        .expect("a launch from before the selector");
        assert!(matches!(
            old_client,
            ClientMessage::LaunchCoderJob { project: None, .. }
        ));
    }

    // The web sends the stop with the chat it is in ("stop_generation",
    // session_id), and a tab that has opened no chat still sends the frame.
    #[test]
    fn a_stop_order_carries_the_conversation_it_stops() {
        let named: ClientMessage = serde_json::from_str(
            r#"{"type":"stop_generation","session_id":"sess-a"}"#,
        )
        .expect("a stop naming its conversation");
        assert!(matches!(
            named,
            ClientMessage::StopGeneration {
                session_id: Some(ref id)
            } if id == "sess-a"
        ));

        let old_client: ClientMessage =
            serde_json::from_str(r#"{"type":"stop_generation"}"#).expect("an order with no id");
        assert!(matches!(
            old_client,
            ClientMessage::StopGeneration { session_id: None }
        ));
    }

    // Live bug (2026-07-12): an artifact whose agent-chosen label had no file
    // extension ("PowerToys Components Overview") downloaded on Windows as an
    // extension-less "file of unknown type". The download name must always
    // carry the stored file's real extension.
    #[test]
    fn download_name_appends_stored_extension_when_label_has_none() {
        assert_eq!(
            artifact_download_name(
                Some("PowerToys Components Overview"),
                "e5f1a2b3-PowerToys Components Overview.md",
            ),
            "PowerToys Components Overview.md",
        );
    }

    #[test]
    fn download_name_does_not_double_an_extension_the_label_already_has() {
        assert_eq!(
            artifact_download_name(Some("prueba_artefacto.md"), "uuid-prueba_artefacto.md"),
            "prueba_artefacto.md",
        );
    }

    #[test]
    fn download_name_extension_match_is_case_insensitive() {
        assert_eq!(
            artifact_download_name(Some("Notes.MD"), "uuid-Notes.MD"),
            "Notes.MD",
        );
    }

    #[test]
    fn download_name_falls_back_to_stored_name_when_label_is_blank() {
        assert_eq!(
            artifact_download_name(None, "uuid-report.pdf"),
            "uuid-report.pdf",
        );
        assert_eq!(
            artifact_download_name(Some("   "), "uuid-report.pdf"),
            "uuid-report.pdf",
        );
    }

    // Reported live 06-12: a notebook published with the title
    // "M11_EC_ejercicio_LLM_alumno.ipynb (Opción B, validado en simulación)"
    // downloaded as "…alumno.ipynb (Opción B…).ipynb": the label carried the
    // file's own extension in the middle, and the stored name's last "."
    // segment was the whole parenthetical with underscores in it, so the
    // extension test said "not the extension" and added a second one.
    #[test]
    fn download_name_keeps_the_file_extension_and_drops_the_title_after_it() {
        assert_eq!(
            artifact_download_name(
                Some("M11_EC_ejercicio_LLM_alumno.ipynb (Opción B, validado en simulación)"),
                "uuid-M11_EC_ejercicio_LLM_alumno.ipynb__Opci_n_B__validado_en_simulaci_n_",
            ),
            "M11_EC_ejercicio_LLM_alumno.ipynb",
        );
    }

    // The same mess with nobody to ask: the stored name is the only name left.
    #[test]
    fn download_name_cuts_a_stored_name_at_its_own_extension() {
        assert_eq!(
            artifact_download_name(
                None,
                "uuid-M11_EC_ejercicio_LLM_alumno.ipynb__Opci_n_B__validado_en_simulaci_n_",
            ),
            "uuid-M11_EC_ejercicio_LLM_alumno.ipynb",
        );
    }

    // The cut is anchored on the stored file's real extension, not on "the last
    // dotted run in the label": a version number inside the title is not one.
    #[test]
    fn download_name_does_not_mistake_a_version_in_the_title_for_an_extension() {
        assert_eq!(
            artifact_download_name(
                Some("codigo.ipynb (v1.2, revisado)"),
                "uuid-codigo.ipynb__v1_2__revisado_",
            ),
            "codigo.ipynb",
        );
    }

    // A label that ends in its own extension and carries another one earlier
    // keeps the whole of it: nothing follows the extension it ends with.
    #[test]
    fn download_name_leaves_a_label_that_already_ends_in_the_extension_alone() {
        assert_eq!(
            artifact_download_name(Some("informe-final.md"), "uuid-informe-final.md"),
            "informe-final.md",
        );
        assert_eq!(
            artifact_download_name(Some("v2 informe.pdf"), "uuid-v2 informe.pdf"),
            "v2 informe.pdf",
        );
    }

    // The web names the tool while it runs. The field was added to a frame
    // that already existed, so it has to be optional in both directions: a
    // server that does not send it still parses here, and a client that does
    // not know it must ignore it rather than fail the whole message.
    #[test]
    fn tool_progress_names_the_tool_without_breaking_the_old_frame() {
        let frame = ServerMessage::ToolProgress {
            id: "t1".into(),
            percent: 40,
            message: "mitad".into(),
            session_id: "sess".into(),
            tool_name: Some("grep".into()),
        };
        let json = serde_json::to_string(&frame).expect("serialise a named tool");
        assert!(json.contains("\"tool_name\":\"grep\""));
        assert!(json.contains("\"type\":\"tool_progress\""));

        let old: ServerMessage = serde_json::from_str(
            r#"{"type":"tool_progress","id":"t1","percent":40,"message":"mitad","session_id":"sess"}"#,
        )
        .expect("a frame from a server that did not send the name");
        match old {
            ServerMessage::ToolProgress { tool_name, .. } => assert!(tool_name.is_none()),
            other => panic!("not a tool_progress: {other:?}"),
        }
    }

    #[test]
    fn download_name_strips_quotes_that_would_break_the_header() {
        assert_eq!(
            artifact_download_name(Some("weird\"name"), "uuid-weird name.txt"),
            "weirdname.txt",
        );
    }

    #[test]
    fn download_name_handles_a_stored_file_with_no_extension() {
        assert_eq!(
            artifact_download_name(Some("My Notes"), "uuid-My Notes"),
            "My Notes",
        );
    }

    #[test]
    fn server_skill_notice_serializes_with_snake_case_tag() {
        let msg = ServerMessage::SkillNotice {
            text: "💡 learned X".to_string(),
            session_id: "s1".to_string(),
        };
        let value = serde_json::to_value(&msg).expect("serialize");
        assert_eq!(value["type"], "skill_notice");
        assert_eq!(value["text"], "💡 learned X");
        assert_eq!(value["session_id"], "s1");
    }

    #[test]
    fn move_session_to_project_roundtrips() {
        let msg = ClientMessage::MoveSessionToProject {
            id: "sess-1".to_string(),
            project_slug: Some("hypercar-x".to_string()),
            surface: Some(ClientSurface::Web),
        };
        let json = serde_json::to_value(&msg).unwrap();
        let back: ClientMessage = serde_json::from_value(json).unwrap();
        match back {
            ClientMessage::MoveSessionToProject {
                id, project_slug, ..
            } => {
                assert_eq!(id, "sess-1");
                assert_eq!(project_slug.as_deref(), Some("hypercar-x"));
            }
            other => panic!("expected MoveSessionToProject, got {:?}", other),
        }
    }

    #[test]
    fn move_session_to_project_accepts_camelcase_project_slug() {
        // The web client shipped sending `projectSlug` (camelCase). Without an
        // alias, serde ignores the unknown field and #[serde(default)] turns
        // the move into a silent unlink (None) — the exact bug where sessions
        // could never be placed into a project from the web sidebar.
        let json = r#"{"type":"move_session_to_project","id":"sess-1","projectSlug":"hypercar-x","surface":"web"}"#;
        let back: ClientMessage = serde_json::from_str(json).unwrap();
        match back {
            ClientMessage::MoveSessionToProject {
                id, project_slug, ..
            } => {
                assert_eq!(id, "sess-1");
                assert_eq!(project_slug.as_deref(), Some("hypercar-x"));
            }
            other => panic!("expected MoveSessionToProject, got {:?}", other),
        }
    }

    #[test]
    fn move_session_to_project_none_means_unlink() {
        let msg = ClientMessage::MoveSessionToProject {
            id: "sess-1".to_string(),
            project_slug: None,
            surface: Some(ClientSurface::Web),
        };
        let json = serde_json::to_value(&msg).unwrap();
        let back: ClientMessage = serde_json::from_value(json).unwrap();
        match back {
            ClientMessage::MoveSessionToProject { project_slug, .. } => {
                assert_eq!(project_slug, None);
            }
            other => panic!("expected MoveSessionToProject, got {:?}", other),
        }
    }

    #[test]
    fn message_deep_research_flag_roundtrips() {
        let msg = ClientMessage::Message {
            content: "investiga X".to_string(),
            session_id: Some("s1".to_string()),
            mode: None,
            attachments: vec![],
            attachment_ids: vec![],
            surface: Some(ClientSurface::Web),
            workload: None,
            ephemeral: false,
            client_context: None,
            provider_id: None,
            model: None,
            builder_mode: false,
            config_designer: false,
            project: None,
            agent_slug: None,
            reasoning_effort: None,
            deep_research: Some(true),
            compact: false,
        };
        let json = serde_json::to_value(&msg).unwrap();
        assert_eq!(json["deep_research"], true);
        let back: ClientMessage = serde_json::from_value(json).unwrap();
        match back {
            ClientMessage::Message { deep_research, .. } => {
                assert_eq!(deep_research, Some(true));
            }
            other => panic!("expected Message, got {:?}", other),
        }
    }

    #[test]
    fn message_compact_flag_roundtrips_and_defaults_to_false() {
        // `/compact` rides on a message with a flag: the web has no other way
        // to ask for a compaction, and a client that never heard of it sends
        // nothing — which must parse as "a turn", not an error.
        let json = r#"{"type":"message","content":"/compact","session_id":"s1","ephemeral":false,"builder_mode":false,"compact":true}"#;
        let back: ClientMessage = serde_json::from_str(json).unwrap();
        match back {
            ClientMessage::Message { compact, .. } => assert!(compact),
            other => panic!("expected Message, got {other:?}"),
        }
        let plain = r#"{"type":"message","content":"hola","session_id":"s1","ephemeral":false,"builder_mode":false}"#;
        match serde_json::from_str(plain).unwrap() {
            ClientMessage::Message { compact, .. } => assert!(!compact),
            other => panic!("expected Message, got {other:?}"),
        }
    }

    #[test]
    fn message_deep_research_flag_defaults_to_none() {
        // A client that never heard of deep research sends no field: it must
        // parse as None, not error.
        let json = r#"{"type":"message","content":"hola","session_id":"s1","ephemeral":false,"builder_mode":false}"#;
        let back: ClientMessage = serde_json::from_str(json).unwrap();
        match back {
            ClientMessage::Message { deep_research, .. } => {
                assert_eq!(deep_research, None);
            }
            other => panic!("expected Message, got {:?}", other),
        }
    }

    #[test]
    fn research_card_roundtrips_with_camelcase_wire_shape() {
        let msg = ServerMessage::ResearchCard(ResearchCard {
            session_id: "s1".to_string(),
            state: "running".to_string(),
            canvas_ref: "research:run-9".to_string(),
            plan_summary: None,
            ask_id: None,
            report_title: None,
            takeaway: None,
            phases: vec![ResearchPhase {
                icon: "🔎".to_string(),
                label: "Búsqueda".to_string(),
                summary: "6 fuentes sobre X".to_string(),
                elapsed_s: 12,
                status: "done".to_string(),
            }],
            stats: ResearchStats {
                tool_calls: 3,
                budget: 40,
                sources: 6,
            },
            steps: vec![ResearchStep {
                text: "¿Cuánta corriente por pin?".to_string(),
                done: true,
            }],
            sources: vec![ResearchSource {
                n: 1,
                url: "https://molex.com/mega-fit".to_string(),
                title: Some("Mega-Fit Power Connectors".to_string()),
            }],
            report_markdown: None,
            plan_markdown: Some("- [ ] ¿Cuánta corriente por pin?".to_string()),
        });
        let value = serde_json::to_value(&msg).unwrap();
        assert_eq!(value["type"], "research_card");
        assert_eq!(value["state"], "running");
        // The routing key. The web client filters EVERY frame on `session_id`
        // before dispatching on type, so this one field must stay snake_case
        // even though the rest of the card is camelCase. It was `sessionId`
        // once and the whole feature silently never rendered; nothing else in
        // the suite noticed, because nothing pinned this key.
        assert_eq!(value["session_id"], "s1");
        assert!(
            value.get("sessionId").is_none(),
            "camelCase session key would make the client's router drop the frame: {value}"
        );
        assert_eq!(value["canvasRef"], "research:run-9");
        assert_eq!(value["stats"]["toolCalls"], 3);
        assert_eq!(value["phases"][0]["summary"], "6 fuentes sobre X");
        // The checklist and the citations ride the same frame the card does:
        // what the user approved, and what the run has actually gathered.
        assert_eq!(value["steps"][0]["done"], true);
        assert_eq!(value["sources"][0]["n"], 1);
        // The card shows one line of the plan; the canvas needs all of it,
        // because approving what you cannot read is not approving.
        assert!(value["planMarkdown"]
            .as_str()
            .unwrap()
            .contains("corriente"));
        assert!(
            value.get("reportMarkdown").is_none(),
            "a running card carries no report: {value}"
        );

        let back: ServerMessage = serde_json::from_value(value).unwrap();
        match back {
            ServerMessage::ResearchCard(card) => {
                assert_eq!(card.canvas_ref, "research:run-9");
                assert_eq!(card.stats.budget, 40);
                assert_eq!(card.phases.len(), 1);
            }
            other => panic!("expected ResearchCard, got {:?}", other),
        }
    }
}
