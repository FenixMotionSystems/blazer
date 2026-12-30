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

/// How a message sent while the agent is working reaches it (lote 192).
///
/// The TUI has had three kinds for a long time — Enter waits for the end of the
/// turn, Ctrl+Enter is read at the next safe point, Ctrl+Shift+Enter cuts the
/// call in flight and redirects — and the web only had the middle one. The wire
/// names them so both surfaces, and any client, say the same three things.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InjectionDelivery {
    /// Enter: read when the turn in flight has finished — a queue at the end of
    /// the turn, never in the middle of the reply.
    Queue,
    /// Ctrl+Enter: read at the next safe point (the next tool result, or the
    /// end of the reply) without cutting anything.
    Now,
    /// Ctrl+Shift+Enter: the call in flight is cut and the text is read as an
    /// explicit change of direction.
    Steer,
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
        ///
        /// Kept for a client from before [`InjectionDelivery`]: when
        /// `delivery` is present it wins.
        #[serde(default)]
        steer: bool,
        /// Which of the three kinds this is (lote 192). Absent on a client that
        /// only knows `steer`, and then `steer` decides.
        #[serde(default)]
        delivery: Option<InjectionDelivery>,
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
        /// The person's own words when they said no with a reason: it travels
        /// to the agent and becomes part of the tool's result (lote 226).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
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
    /// Continue a STOPPED coder job, by job id: the same branch, the same
    /// workspace and the same conversation, running again.
    ///
    /// A stopped job used to be the end of it: `stopped` was a state nothing
    /// could leave. By job id for the same reason as the other three orders —
    /// two jobs can share a session — and because it is the job whose branch,
    /// workspace and transcript are continued.
    ResumeCoderJob {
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
        /// The options the person ticked, zero-based, when the question
        /// offered them (decision 10.3). Empty for a typed answer, which is
        /// what every client sent before this field existed.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        selected: Vec<usize>,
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
    // The person stopped the turn while a call waited for their permission —
    // { "type": "stopped_while_awaiting_approval", "session_id": "...", "tool_name": "..." }.
    // Typed so the browser says it in the language it is reading; the TUI has
    // the same line in its own (21.2). The reply in flight is closed before it.
    StoppedWhileAwaitingApproval {
        session_id: String,
        tool_name: String,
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
    // { "type": "new_generation", "session_id": "...", "discards_previous": false }.
    // Two generations of one turn used to share a message and a reasoning block
    // otherwise (29-11).
    //
    // `discards_previous` says the reply on screen was thrown away and this one
    // takes its place: clear it and keep the same bubble. A surface that does
    // not know the key reads `false` and closes it, which is what it always did.
    NewGeneration {
        session_id: String,
        #[serde(default)]
        discards_previous: bool,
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
        /// What the change would look like, for the one tool that changes a
        /// setting (lote 135c): the file and the lines that differ, so the
        /// card can paint the diff over the arguments. `None` for every other
        /// tool, which is why nothing changes for them.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        preview: Option<crate::config_change::Preview>,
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

    // A compaction notice whose text the SURFACE words in its own language —
    // { "type": "compaction_notice", "session_id": "...", "kind": "tail_condensed",
    //   "stubbed_results": 30, "chars_removed": 12000 }. The core sends facts,
    // not a sentence (lote 260): the old notices went out as one
    // "español / English" string and reached half the people in the wrong
    // language. `kind` is "tail_condensed" or "summary_cut"; the fields beside
    // it are that notice's numbers, absent for the kinds that do not carry them.
    CompactionNotice {
        session_id: String,
        kind: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stubbed_results: Option<usize>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        chars_removed: Option<usize>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        finish_reason: Option<String>,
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
        /// How it ended, as the jobs API writes it: a job somebody stopped, or
        /// one that reached its ceiling, ends here too.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        status: Option<serde_json::Value>,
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
    /// A stopped job is running again: same branch, same workspace, same
    /// conversation. The tab flips that job back to "running" and keeps the
    /// transcript it already has — nothing else on screen changes.
    CoderJobResumed {
        session_id: String,
        job_id: String,
        branch: String,
    },
    /// The resume could not start. `code` is a key the web words (the workspace
    /// is gone, the job is not stopped); the job id is what gives the message an
    /// owner, so it is shown on the job instead of lost in the chat.
    CoderJobResumeRefused {
        job_id: String,
        code: String,
        message: String,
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
        /// The question in the multi-question form (decision 10.3), with each
        /// option's description and preview. `None` for the legacy question,
        /// whose text and bare labels are the fields above.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        rich: Option<crate::ask::AskQuestion>,
        /// Which question of the call this is, when it asked more than one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        position: Option<crate::ask::AskPosition>,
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
    /// What the call looked for, captured when it went out: the `query`
    /// and/or `queries` of a `web_search`, the `url` of a `web_fetch`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub queries: Vec<String>,
    /// The citation numbers this call produced, in order and without
    /// repeats — including pages the run already knew from before.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<u64>,
    /// What the model told just before this call: its visible text, or the
    /// tail of its reasoning when it wrote nothing visible.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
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
    /// The model the session is on, for one that runs elsewhere: the phone
    /// shows it small in the header, and only the owner knows which model it
    /// picked. `None` for the server's own sessions, which the header of a chat
    /// already names from the provider state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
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

// The download name is computed in `crate::file_names`: the same rule names the
// wire attachment below and the `Content-Disposition` of both download
// endpoints, so it lives beside neither of them.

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
            model: None,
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

    /// Decision 10.3: a question of the multi-question form answers with the
    /// rows the person ticked. A client from before the field says nothing and
    /// is read as a typed answer, which is what it is.
    #[test]
    fn an_answer_can_name_the_rows_that_were_ticked() {
        let ticked: ClientMessage = serde_json::from_str(
            r#"{"type":"answer_user_question","session_id":"s1","id":"q1","answer":"pruebas, docs","selected":[0,1]}"#,
        )
        .expect("an answer naming its rows");
        assert!(matches!(
            ticked,
            ClientMessage::AnswerUserQuestion { ref selected, .. } if selected == &vec![0, 1]
        ));

        let typed: ClientMessage = serde_json::from_str(
            r#"{"type":"answer_user_question","session_id":"s1","id":"q1","answer":"lo que sea"}"#,
        )
        .expect("an answer from before the rows existed");
        assert!(matches!(
            typed,
            ClientMessage::AnswerUserQuestion { ref selected, .. } if selected.is_empty()
        ));
    }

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

    /// A stopped job is continued by the job it is, never by "the job of this
    /// session": two jobs can share a conversation, and resuming must land on
    /// the one the tab is showing (same rule as stop, clarify and answer).
    #[test]
    fn a_resume_order_names_the_job_it_continues() {
        let order: ClientMessage =
            serde_json::from_str(r#"{"type":"resume_coder_job","job_id":"job-9"}"#)
                .expect("a resume naming its job");
        assert!(matches!(
            order,
            ClientMessage::ResumeCoderJob { ref job_id } if job_id == "job-9"
        ));
    }

    /// The tab is told that the job is running again, by job id: it flips that
    /// job back to "running" and nothing else on screen.
    #[test]
    fn the_resume_answer_names_the_job_that_is_running_again() {
        let frame = ServerMessage::CoderJobResumed {
            session_id: "sess-a".into(),
            job_id: "job-9".into(),
            branch: "blazer-auto-x".into(),
        };
        let json = serde_json::to_string(&frame).expect("it serializes");
        assert!(json.contains(r#""type":"coder_job_resumed""#), "{json}");
        let back: ServerMessage = serde_json::from_str(&json).expect("and parses back");
        assert!(matches!(
            back,
            ServerMessage::CoderJobResumed { ref job_id, .. } if job_id == "job-9"
        ));
    }

    /// A resume the server refused is news about THAT job: it carries a key the
    /// web words (the workspace is gone, the job is not stopped) and the job id,
    /// so the tab shows the reason on the job instead of losing it in the chat.
    #[test]
    fn a_refused_resume_carries_the_job_and_its_key() {
        let frame = ServerMessage::CoderJobResumeRefused {
            job_id: "job-9".into(),
            code: "coder_workspace_gone".into(),
            message: "The workspace is gone.".into(),
        };
        let json = serde_json::to_string(&frame).expect("it serializes");
        assert!(
            json.contains(r#""type":"coder_job_resume_refused""#),
            "{json}"
        );
        let back: ServerMessage = serde_json::from_str(&json).expect("and parses back");
        match back {
            ServerMessage::CoderJobResumeRefused { job_id, code, .. } => {
                assert_eq!(job_id, "job-9");
                assert_eq!(code, "coder_workspace_gone");
            }
            other => panic!("expected a refusal, got {other:?}"),
        }
    }

    // Lote 192: a message sent while the agent works has three kinds, the ones
    // the TUI already has. The wire names them, and `steer` keeps its old
    // meaning for a client that has not learned them yet.
    #[test]
    fn an_injection_says_which_of_the_three_it_is() {
        let queued: ClientMessage = serde_json::from_str(
            r#"{"type":"inject_user_message","session_id":"s","content":"luego","delivery":"queue"}"#,
        )
        .expect("a queued message");
        assert!(matches!(
            queued,
            ClientMessage::InjectUserMessage {
                delivery: Some(InjectionDelivery::Queue),
                ..
            }
        ));

        let now: ClientMessage = serde_json::from_str(
            r#"{"type":"inject_user_message","session_id":"s","content":"ya","delivery":"now"}"#,
        )
        .expect("a now message");
        assert!(matches!(
            now,
            ClientMessage::InjectUserMessage {
                delivery: Some(InjectionDelivery::Now),
                ..
            }
        ));

        let steer: ClientMessage = serde_json::from_str(
            r#"{"type":"inject_user_message","session_id":"s","content":"no, así","delivery":"steer"}"#,
        )
        .expect("a steer");
        assert!(matches!(
            steer,
            ClientMessage::InjectUserMessage {
                delivery: Some(InjectionDelivery::Steer),
                ..
            }
        ));

        let old_client: ClientMessage = serde_json::from_str(
            r#"{"type":"inject_user_message","session_id":"s","content":"de antes","steer":true}"#,
        )
        .expect("a client that only knows the switch");
        assert!(matches!(
            old_client,
            ClientMessage::InjectUserMessage {
                delivery: None,
                steer: true,
                ..
            }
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
                queries: vec!["mega-fit alternatives".to_string()],
                sources: vec![1, 2],
                note: Some("Voy a buscar alternativas".to_string()),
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
        // What the phase searched, the citations it produced and what the
        // model said before the call ride the same frame.
        assert_eq!(value["phases"][0]["queries"][0], "mega-fit alternatives");
        assert_eq!(value["phases"][0]["sources"][0], 1);
        assert_eq!(
            value["phases"][0]["note"],
            "Voy a buscar alternativas"
        );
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
                assert_eq!(card.phases[0].queries, vec!["mega-fit alternatives"]);
                assert_eq!(card.phases[0].sources, vec![1, 2]);
                assert_eq!(
                    card.phases[0].note.as_deref(),
                    Some("Voy a buscar alternativas")
                );
            }
            other => panic!("expected ResearchCard, got {:?}", other),
        }
    }

    #[test]
    fn a_phase_from_an_old_card_without_the_new_fields_still_parses() {
        // Cards saved before the journey fields existed must not break the
        // reader: the web rebuilds a run's views from `card.json` after a
        // reload, and an old file is still a run worth showing.
        let json = r#"{"icon":"🔎","label":"Búsqueda","summary":"6 fuentes","elapsedS":12,"status":"done"}"#;
        let phase: ResearchPhase = serde_json::from_str(json).unwrap();
        assert!(phase.queries.is_empty());
        assert!(phase.sources.is_empty());
        assert_eq!(phase.note, None);
    }

    #[test]
    fn empty_journey_fields_are_not_serialized() {
        // A phase that searched nothing and said nothing stays the small
        // line it always was — the fields are additive, not noise.
        let phase = ResearchPhase {
            icon: "📝".to_string(),
            label: "Plan".to_string(),
            summary: "listo".to_string(),
            elapsed_s: 3,
            status: "done".to_string(),
            queries: Vec::new(),
            sources: Vec::new(),
            note: None,
        };
        let value = serde_json::to_value(&phase).unwrap();
        assert!(value.get("queries").is_none(), "{value}");
        assert!(value.get("sources").is_none(), "{value}");
        assert!(value.get("note").is_none(), "{value}");
    }
}
