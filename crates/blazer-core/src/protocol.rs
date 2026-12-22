use crate::swarm_event::{AgentEventEnvelope, AgentLifecycleStatus};
use serde::{Deserialize, Serialize};

/// Messages sent from host to agent
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum HostMessage {
    /// User input to process
    UserInput {
        content: String,
        context: Vec<ContextFile>,
    },

    /// Approve a tool execution
    ApproveTool { tool_id: String },

    /// Approve a tool execution and carry an approval payload (e.g. the batch
    /// approval modal's `approved_indices` for `swarm_spawn`). The server still
    /// executes the tool; the handler reads the payload. Distinct from
    /// `ApproveWithResult`, which means "the client already ran the tool".
    ApproveToolWithPayload {
        tool_id: String,
        payload: serde_json::Value,
    },

    /// Approve tool and provide a pre-computed result (client-side execution).
    /// The agent will skip its own execution and use this result directly.
    ApproveWithResult {
        tool_id: String,
        result: String,
        is_error: bool,
        #[serde(default)]
        approval_origin: Option<String>,
    },

    /// Reject a tool execution.
    ///
    /// `reason` is the person's own words when they gave any: it travels here
    /// so the model reads it INSIDE the tool's result, where it answers the
    /// call that was refused (lote 226). A rejection with no reason leaves it
    /// empty, and an older client that never sends it keeps working.
    RejectTool {
        tool_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },

    /// Cancel current operation
    Cancel,

    /// Approve the agent's plan (Plan Mode)
    ApprovePlan,

    /// User responds to a question from the agent (AskUser tool)
    UserInputResponse(String),

    /// The same answer, with the choices the person ticked when the question
    /// was one of the multi-question form and offered them (decision 10.3).
    /// `selected` holds zero-based option indices, empty for a typed answer;
    /// `text` is the answer as the person reads it back — the labels they
    /// ticked, or what they typed. A surface that only collects text keeps
    /// sending `UserInputResponse`, and both reach the same place.
    UserInputSelection {
        selected: Vec<usize>,
        text: String,
    },

    /// User annotation — added to system prompt notes on the next agent turn.
    /// Does not interrupt current generation. Images use the same path-based
    /// representation as normal TUI turns and are copied into session assets
    /// when the reminder is consumed.
    Reminder {
        text: String,
        #[serde(default)]
        images: Vec<blazer_common::llm::ImageAttachment>,
    },

    /// Images for the human's NEXT mid-turn injection. The injection channel
    /// carries text only, so a web user who sent a picture while the agent was
    /// working had it reach the model as a text note saying vision was needed
    /// (2026-10-21, MiMo: "No la recibo de forma nativa"). The host sends these
    /// just before the injected text; the loop attaches them to it. Already
    /// persisted by the upload, so nothing is copied or recorded here.
    InjectionImages {
        images: Vec<blazer_common::llm::ImageAttachment>,
    },

    /// Host/runtime metadata — added to system prompt notes on the next agent turn.
    /// Does not interrupt current generation and is not user-authored content.
    RuntimeContext { text: String },

    /// A durable mailbox has wakeable work for this exact session. The payload
    /// stays on disk; this is only a targeted scheduling hint and never becomes
    /// fabricated user text.
    MailboxWake,

    /// Direction change — abort current loop and start a new turn.
    /// Handled TUI-side as Cancel + queued UserMessage; variant exists for server relay.
    Steer { text: String },

    /// Pause the CURRENT turn: abort the in-flight provider call and end the
    /// turn WITHOUT a completion event. Membership, mailbox, provider config,
    /// and injectability stay intact; a later wake/re-task starts a fresh
    /// turn. The reason records who asked and why.
    Pause { reason: crate::AgentStopReason },

    /// The person changed the session's permission mode (`/mode`) while this
    /// agent was alive. The agent is built with the mode of the moment, so
    /// without this a mid-turn switch to yolo kept asking as before.
    SetPermissionMode {
        mode: crate::agent_profile::PermissionMode,
    },

    /// Manual `/compact` trigger. Sent to a dedicated compaction-only agent
    /// run (see `Agent::run_manual_compaction`), which performs the same
    /// core `force_compaction` used by automatic mid-turn compaction — with
    /// `CompactionReason::Manual` — and then returns to idle instead of
    /// continuing a turn.
    Compact,
}

/// Messages sent from agent to host
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AgentMessage {
    /// The turn is waiting out a provider told-us-to-wait window (a 429 with
    /// `Retry-After`) before asking again. Surfaced on the status bar: a turn
    /// that goes quiet for half a minute reads as hung otherwise.
    ProviderWait { waited_secs: u64 },

    /// A new generation of the model is about to start *inside* the turn: the
    /// loop finished one call and is asking again — after a tool, after a
    /// steer, after a retry, after the repeat brake cut a degenerate reply.
    ///
    /// Surfaces need this to know where one generation ends, because nothing
    /// else says so: chunks carry no generation, so a turn whose second
    /// generation starts while the first one's text is still on screen wrote
    /// both into one message and one reasoning block («…lote 4.Bien el
    /// resultado…», 29-11). The first generation of a turn carries it too, so
    /// the rule is one line everywhere: this frame opens a message.
    #[serde(rename = "new_generation")]
    NewGeneration {
        /// Which call of the turn this is, counting from one. Only for logs and
        /// tests; the surfaces close the previous generation and show nothing.
        round: u32,
        /// The reply in flight was thrown away — the loop cut it and is asking
        /// again — so what follows REPLACES it in place instead of opening a
        /// second answer. The surface clears what it was showing, keeps the one
        /// reply it has, and lets this generation grow it. Without it the retry
        /// of a discarded answer left two bubbles "thinking" at once (web chat,
        /// 2026-12-06 19:00).
        #[serde(default)]
        discards_previous: bool,
        /// What the call about to leave costs by the estimator, measured by the
        /// loop from the exact `ChatInput` it is about to hand the provider —
        /// system prompt, messages and the native tool schemas when they travel
        /// on the wire. Zero when the call carries images (the estimator refuses
        /// those) or when this frame opens no call (a held-back reaction's
        /// text). A surface that shows a context figure before the provider's
        /// real count arrives shows THIS, marked as an estimate, instead of a
        /// prompt-and-history figure that never counted the schemas (encargo
        /// 278: the header read 12k next to a real 33.3k first call).
        #[serde(default)]
        estimated_prompt_tokens: u64,
    },

    /// Chunk of response being generated
    ResponseChunk(String),

    /// Thinking/reasoning output
    ThinkingChunk(String),

    /// A `canvas` call still being written: what its `content` holds so far
    /// (the live canvas, 2026-11-02). The finished call replaces it.
    CanvasPreview {
        title: Option<String>,
        canvas_type: Option<String>,
        content: String,
    },

    /// Tool execution requested
    ToolRequest {
        tool_id: String,
        tool_name: String,
        args: serde_json::Value,
        requires_approval: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        risk_warning: Option<String>,
        /// The diff a `set_config` would make (lote 135c), computed before the
        /// question so the card paints the lines that change instead of the
        /// call's JSON. `None` for every other tool.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        preview: Option<blazer_common::config_change::Preview>,
        /// Why the `auto` reviewer would stop this call, when its block became
        /// this question (lote 168): the card paints it above the options, so
        /// the person answers with the reviewer's reason in view. `None` for
        /// every question that is not a reviewer's.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        review_note: Option<String>,
    },

    /// A call the turn decided not to run (refused, or stopped before it
    /// started). This is an outcome, not a request: it is never a
    /// `ToolRequest`, because a client that runs tools would run a request.
    /// The reason is what the person sees on the row.
    ToolNotRun {
        tool_id: String,
        tool_name: String,
        args: serde_json::Value,
        reason: String,
    },

    /// The turn was ended by the agent, not finished by the model: the repetition
    /// brake stopped it. Unlike a plain notice, the reply still streaming is
    /// closed before this text, so the text lands after the reply it explains.
    TurnStopped { text: String },

    /// The person stopped the turn while a call was waiting for their
    /// permission. Typed, not a notice string, so each surface words it in the
    /// language it is reading: «lo paraste mientras esperaba permiso».
    /// Nothing failed — before this, the turn ended on an English error that
    /// read as a fault (21.2).
    #[serde(rename = "stopped_while_awaiting_approval")]
    StoppedWhileAwaitingApproval { tool_name: String },

    /// The provider accepted the request and never sent its first byte, so the
    /// turn is asking again after a short pause instead of stopping (18-11).
    /// Typed, not a notice string, so each surface words it in the language the
    /// person is reading.
    ProviderStallRetry {
        /// The first-byte allowance that tripped, when the provider knows it.
        waited_secs: Option<u64>,
        /// Which retry this is, and how many there are in all.
        attempt: u32,
        of: u32,
    },

    /// P11 — early tool name announcement. Emitted as soon as the
    /// ThinkingParser sees the start of a `<tool_call>{"name": "X", …}`
    /// block, before the block is complete. Lets the client show
    /// "preparando X…" in the status bar during the seconds the model
    /// spends streaming a giant tool call (e.g. `swarm_spawn` with
    /// 6 members). The matching `ToolRequest` is still emitted when
    /// the block finishes; the client should clear `partial_tool` on
    /// that arm. The server and client version together in this repo
    /// so a new variant is acceptable; remote forward-compat is
    /// handled by clients ignoring unknown types.
    #[serde(rename = "tool_call_pending")]
    ToolCallPending { name: String },

    /// What the provider says is left of the subscription, when it says
    /// anything.
    ///
    /// Rides the same channel as everything else so the web gets it over the
    /// WebSocket for free, with no second transport to keep in step. Clients
    /// that do not know the variant ignore it, which is the existing
    /// forward-compat rule for this enum.
    #[serde(rename = "usage_windows")]
    UsageWindows(Vec<blazer_common::usage::UsageWindow>),

    /// Real token usage from the provider for one completed LLM call inside a
    /// possibly longer agent/tool loop. Surfaces use this to update context
    /// while tools are still running; billing totals remain on
    /// `ResponseComplete` so they are counted exactly once.
    #[serde(rename = "llm_call_usage")]
    LlmCallUsage {
        input_tokens: u64,
        output_tokens: u64,
        /// Of `input_tokens`, how many the provider served from its cache.
        /// `None` means the provider said nothing — never zero, because a zero
        /// here is a claim that nothing was cached, and `cost.rs` reads that
        /// claim as permission to price the whole prompt fresh.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cached_input_tokens: Option<u64>,
        /// Of `input_tokens`, how many were written into the cache this call.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cache_write_input_tokens: Option<u64>,
    },

    /// Tool execution progress update
    ToolProgress {
        tool_id: String,
        percent: u8,
        message: String,
        /// Which tool this progress belongs to. Optional so an old client (and
        /// an old log) parses: the id alone does not name the tool and the web
        /// shows the name while a long call runs.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tool_name: Option<String>,
    },

    /// The agent needs an answer from the host/user before continuing.
    AskUserQuestion {
        question: String,
        options: Vec<String>,
        allow_freeform: bool,
        /// The question in the multi-question form (decision 10.3): its
        /// header, each option's description and preview, and whether it
        /// takes several answers. `None` on the legacy single question, whose
        /// text and bare labels are the fields above — a surface that knows
        /// nothing of previews still draws it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        rich: Option<blazer_common::ask::AskQuestion>,
        /// Which question of the call this is, when it asked more than one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        position: Option<blazer_common::ask::AskPosition>,
    },

    /// Tool execution completed
    ToolCompleted {
        tool_id: String,
        result: ToolResult,
        /// The `run_script` call this one was made inside, when it was: a
        /// script's calls go through the same gate and leave the same rows as
        /// the model's. Absent for a call the model made itself. It is what
        /// tells a surface that a row is a script's own work and not a step of
        /// the turn — a cap meant for turns must not count it (10-12) — so it
        /// travels as a field and never as a guess about the id.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        parent_tool_id: Option<String>,
    },

    /// A background sub-agent completed and delivered its final answer.
    SubAgentResult {
        session_id: String,
        output: String,
        status: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tool_name: Option<String>,
    },

    /// Typed swarm/runtime activity for UI consumers. The envelope carries
    /// semantic event identity and sender metadata; status is never inferred
    /// from display text.
    SwarmEvent {
        event: AgentEventEnvelope,
        status: AgentLifecycleStatus,
    },

    /// A compaction rung has STARTED — Auto (LLM summary), Micro (tool-result
    /// pruning) or Emergency (hard discard); every rung sends this, not just
    /// Auto (design point 7, 2026-09-28 redesign). Surfaces show a transient
    /// "compacting…" affordance so the user knows the agent isn't stuck.
    Compacting,

    /// A compaction rung FINISHED — same three rungs as `Compacting` above.
    /// `messages_compacted` old turns were folded into a summary (Auto) or
    /// pruned/discarded (Micro/Emergency). Surfaces show a distinct "session
    /// compacted" marker naming the rung.
    Compacted {
        messages_compacted: usize,
        tokens_before: usize,
        tokens_after: usize,
        part: u32,
        /// The session this compaction ran in. Compaction never creates a
        /// child session — it stays in the same one — so this used to be
        /// called `new_session_id`, which claimed otherwise; kept as a wire
        /// alias for older clients/replays.
        #[serde(alias = "new_session_id")]
        session_id: String,
        /// Full summary text for display (collapsible marker).
        summary: String,
        /// Before/after report (design point 6): rung, trigger, messages and
        /// tokens before/after, what was dropped, and the error if a summary
        /// call failed. Populated for every rung; `None` only for a
        /// construction site that predates this field.
        #[serde(default)]
        report: Option<crate::session::CompactionReport>,
    },

    /// Response generation completed
    ResponseComplete {
        tokens_used: usize,
        duration_ms: u64,
        estimated_context_tokens: usize,
        max_context_tokens: usize,
        compaction_trigger_tokens: usize,
        /// Input tokens of the LAST LLM call (= current context size, not cumulative).
        last_input_tokens: u64,
        /// What the estimator said the LAST LLM call would cost the prompt —
        /// one figure over one scope: the system prompt as sent, every message
        /// as sent, and the tool schemas when they travel natively.
        ///
        /// `last_input_tokens` is the provider's count of that same request,
        /// so the ratio between the two is this model's own bias and the only
        /// sound way to learn it (lote 116). Zero means there is no comparable
        /// figure: the request carried images (counted by patches, not by
        /// text), or the call never got as far as being built.
        #[serde(default)]
        estimated_prompt_tokens: u64,
        /// Output tokens of the LAST LLM call.
        last_output_tokens: u64,
        /// Input tokens across EVERY call this turn made, tool loop included.
        ///
        /// `tokens_used` already carries their sum, but a price needs the two
        /// sides apart — output costs several times input everywhere — and
        /// `last_*` above is one call out of however many an agentic turn
        /// makes. Pricing from that would undercount a long turn by an order
        /// of magnitude, which is worse than showing nothing.
        #[serde(default)]
        turn_input_tokens: u64,
        /// Output tokens across every call this turn made.
        #[serde(default)]
        turn_output_tokens: u64,
        /// Of `turn_input_tokens`, how many the provider served from its
        /// cache, added up over the calls this turn made.
        ///
        /// `None` when no call reported a split, or when any call that
        /// reported input did not report one: a partial total is priced as
        /// exact and would overstate the discount. `None` is what makes
        /// `cost.rs` label the figure an upper bound and say so.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        turn_cached_input_tokens: Option<u64>,
        /// Of `turn_input_tokens`, how many were written into the cache this
        /// turn. Same rule: complete or absent, never a partial sum.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        turn_cache_write_input_tokens: Option<u64>,
        /// Provider finish reason from the LAST LLM call, when reported.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        finish_reason: Option<String>,
    },

    /// The session's todo list changed.
    ///
    /// Carries the whole list rather than a diff: it is small, and a surface
    /// that missed an event still lands on the truth. Until this existed the
    /// list was written to disk and shown nowhere — the tools worked and no
    /// screen in the product could tell you what the agent was working on.
    TodoUpdated { items: Vec<crate::todo::TodoItem> },

    /// Error occurred
    Error { message: String },

    /// A non-blocking, out-of-band notice from the post-turn skill reflection
    /// (skill proposal, auto-saved announcement, or workspace-keep offer).
    /// Delivered AFTER ResponseComplete; renderers show it as a system/info line,
    /// not appended to the finalized assistant message.
    SkillNotice { text: String },

    /// A compaction notice whose WORDS the surface puts in its own language:
    /// the core sends the facts, not a sentence (lote 260). The old notices
    /// went out as one "español / English" string and reached half the people
    /// in the wrong language; a surface that knows the facts words them in
    /// the language of the person reading.
    CompactionNotice {
        /// Which notice, and the numbers it carries.
        kind: CompactionNoticeKind,
    },

    /// The post-turn reflection proposes saving a skill. Nothing is saved
    /// until the person accepts it (a button, or saying so to the agent); the
    /// proposal lives in the session's `skill_proposals.json`. Renderers offer
    /// accept / reject while it is the last thing in the chat.
    SkillProposal {
        id: String,
        name: String,
        description: String,
    },

    /// A message the person sent while the agent worked has just entered the
    /// model's context — the moment it stops waiting. A client that queues
    /// such messages moves it into the transcript here, and closes the reply
    /// in progress so what follows starts a new one instead of being glued to
    /// it (2026-10-22: mid-turn messages split the streaming reply in two).
    /// `id` is the client's id when the message came through the
    /// `InjectionBox`; plain injections carry none and arrive in send order.
    UserMessageDelivered { id: Option<String> },

    /// A message another session wrote has just entered the model's context.
    /// `kind` and `content` are what the transcript on disk records, so a
    /// client paints it now exactly as it will when the session is opened again.
    /// Without it a session woken by another one started working with nothing
    /// on screen to say why.
    PeerMessageRead { kind: String, content: String },

    /// Session metadata was updated by the server (server mode only).
    /// The TUI should update its local session name/preview accordingly.
    SessionMetadataUpdated {
        session_id: String,
        name: String,
        preview: Option<String>,
    },

    /// A title attempt ended without a title. The TUI releases its inflight
    /// flag so a later turn can try again; `preview` is what the attempt got.
    SessionMetadataFailed {
        session_id: String,
        reason: String,
        preview: Option<String>,
    },

    /// Swarm mode activated on this session (coordinator role).
    SwarmModeActivated { coordinator_session_id: String },

    /// Permission mode changed mid-session (via the `switch_mode` tool).
    /// Surfaces update their mode indicator; `previous` holds the mode that was
    /// active before the change (same naming as `mode`).
    PermissionModeChanged { mode: String, previous: String },

    /// Goal Mode activated — agent has a new active goal.
    GoalActivated { objective: String },

    /// Goal Mode ended on its own: met (`achieved`), or judged impossible.
    /// Stopping by hand (Esc) or pausing does not send this.
    GoalFinished {
        objective: String,
        achieved: bool,
        reason: String,
    },

    /// A new swarm sub-agent has been spawned and its events will arrive on this channel.
    SwarmMemberAdded {
        session_id: String,
        agent_type: String,
        objective: String,
        /// The one name this member goes by everywhere. Chosen at birth in
        /// the core and persisted in its `agent.json`; `None` only from a
        /// surface old enough not to send it.
        #[serde(default)]
        name: Option<String>,
        /// Las palabras con las que el coordinador encargó el trabajo, para
        /// leerlas al lado del nombre — «Vega · persistencia». No es una
        /// dirección: nada la compara ni la resuelve (lote 226). `None` cuando
        /// el encargo no traía nombre propio.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
    },

    /// Swarm mode has ended; TUI should return to normal view.
    SwarmModeDeactivated,
}

/// The facts of a compaction notice, for the surface to word in its own
/// language (lote 260). The core decides WHAT happened; the client decides
/// how to say it.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CompactionNoticeKind {
    /// Old tool results of the kept tail were condensed to one line each;
    /// the person's own messages stayed word for word and the full text
    /// remains in the session JSONL.
    TailCondensed {
        /// How many old tool results became one line.
        stubbed_results: usize,
        /// Characters those stubs removed.
        chars_removed: usize,
    },
    /// The summary call's answer was cut off, so the compaction was NOT
    /// applied and the conversation is untouched (lote 255's guard).
    SummaryCut {
        /// The finish reason that cut the summary ("length", "max_tokens"…).
        finish_reason: String,
    },
}

/// Result of a tool execution
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ToolResult {
    pub success: bool,
    pub output: String,
    pub error: Option<String>,
}

impl ToolResult {
    pub fn ok(output: impl Into<String>) -> Self {
        Self {
            success: true,
            output: output.into(),
            error: None,
        }
    }
}

/// A file in the context
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ContextFile {
    pub path: String,
    pub content: String,
    pub language: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skill_notice_serializes_with_snake_case_tag() {
        let msg = AgentMessage::SkillNotice {
            text: "💡 learned X".to_string(),
        };
        let value = serde_json::to_value(&msg).expect("serialize");
        assert_eq!(value["type"], "skill_notice");
        assert_eq!(value["text"], "💡 learned X");
    }

    #[test]
    fn permission_mode_changed_serializes_with_mode_and_previous() {
        let msg = AgentMessage::PermissionModeChanged {
            mode: "plan".to_string(),
            previous: "default".to_string(),
        };
        let value = serde_json::to_value(&msg).expect("serialize");
        assert_eq!(value["type"], "permission_mode_changed");
        assert_eq!(value["mode"], "plan");
        assert_eq!(value["previous"], "default");
        let roundtrip: AgentMessage = serde_json::from_value(value).expect("deserialize roundtrip");
        match roundtrip {
            AgentMessage::PermissionModeChanged { mode, previous } => {
                assert_eq!(mode, "plan");
                assert_eq!(previous, "default");
            }
            other => panic!("unexpected variant: {:?}", other),
        }
    }

    #[test]
    fn approve_tool_with_payload_roundtrip() {
        let msg = HostMessage::ApproveToolWithPayload {
            tool_id: "t1".to_string(),
            payload: serde_json::json!({"approved_indices": [0, 2]}),
        };
        let value = serde_json::to_value(&msg).expect("serialize");
        assert_eq!(value["type"], "approve_tool_with_payload");
        let back: HostMessage = serde_json::from_value(value).expect("deserialize");
        match back {
            HostMessage::ApproveToolWithPayload { tool_id, payload } => {
                assert_eq!(tool_id, "t1");
                assert_eq!(payload["approved_indices"], serde_json::json!([0, 2]));
            }
            other => panic!("unexpected variant: {:?}", other),
        }
    }

    #[test]
    fn compacted_roundtrip_includes_session_id() {
        let msg = AgentMessage::Compacted {
            messages_compacted: 10,
            tokens_before: 5000,
            tokens_after: 200,
            part: 1,
            session_id: "sess-abc".to_string(),
            summary: "session summary".to_string(),
            report: None,
        };
        let value = serde_json::to_value(&msg).expect("serialize");
        assert_eq!(value["type"], "compacted");
        assert_eq!(value["session_id"], "sess-abc");
        let back: AgentMessage = serde_json::from_value(value).expect("deserialize");
        match back {
            AgentMessage::Compacted { session_id, .. } => {
                assert_eq!(session_id, "sess-abc");
            }
            other => panic!("unexpected variant: {:?}", other),
        }
    }

    /// Wire compatibility: an older sender (or a replayed log) still uses
    /// `new_session_id` — the field must deserialize under either key.
    #[test]
    fn compacted_deserializes_legacy_new_session_id_key() {
        let value = serde_json::json!({
            "type": "compacted",
            "messages_compacted": 3,
            "tokens_before": 100,
            "tokens_after": 10,
            "part": 1,
            "new_session_id": "legacy-sess",
            "summary": "",
        });
        let msg: AgentMessage = serde_json::from_value(value).expect("deserialize legacy key");
        match msg {
            AgentMessage::Compacted { session_id, .. } => {
                assert_eq!(session_id, "legacy-sess");
            }
            other => panic!("unexpected variant: {:?}", other),
        }
    }

    #[test]
    fn typed_swarm_event_protocol_roundtrips_envelope_and_status() {
        let event = AgentEventEnvelope {
            version: 1,
            event_id: crate::AgentEventId::new(),
            swarm_id: Some(crate::SwarmId::new()),
            from: crate::AgentEndpoint {
                kind: crate::EndpointKind::Agent,
                session_id: Some(crate::AgentSessionId::new()),
                display_name: Some("member".into()),
                role: Some("research".into()),
            },
            to_session_id: crate::AgentSessionId::new(),
            kind: crate::AgentEventKind::Completion,
            body: "done".into(),
            description: Some("finished work".into()),
            correlation_id: Some("corr-1".into()),
            reason: None,
            wake_policy: crate::WakePolicy::IfIdleStartTurn,
            created_at: chrono::Utc::now(),
            sequence: 3,
        };
        let message = AgentMessage::SwarmEvent {
            event: event.clone(),
            status: AgentLifecycleStatus::Idle,
        };
        let encoded = serde_json::to_value(&message).unwrap();
        assert_eq!(encoded["type"], "swarm_event");
        assert_eq!(encoded["event"]["kind"], "completion");
        assert_eq!(encoded["status"], "idle");
        let decoded: AgentMessage = serde_json::from_value(encoded).unwrap();
        assert!(matches!(
            decoded,
            AgentMessage::SwarmEvent { event: decoded_event, status: AgentLifecycleStatus::Idle }
                if decoded_event == event
        ));
    }
}
