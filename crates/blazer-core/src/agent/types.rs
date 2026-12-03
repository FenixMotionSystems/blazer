use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::protocol::ToolResult;
use crate::todo::TodoItem;
use crate::tools::ToolExecution;
use crate::PermissionMode;

/// Decision returned by `wait_for_tool_approval`.
pub(crate) enum ToolApprovalDecision {
    /// User (or policy) approved — server should execute the tool.
    Approved,
    /// User approved AND attached a payload (batch approval: which members of
    /// a `swarm_spawn` batch to actually spawn). Server executes the tool; the
    /// handler consumes the payload via `Agent::pending_approval_payload`.
    ApprovedWithPayload { payload: serde_json::Value },
    /// Client executed the tool locally and is providing the result.
    ApprovedWithResult {
        result: String,
        is_error: bool,
        approval_origin: Option<String>,
    },
    /// User rejected the tool.
    Rejected,
}

#[async_trait]
pub trait McpToolExecutor: Send + Sync {
    async fn call_mcp_tool(
        &self,
        server_name: &str,
        tool_name: &str,
        arguments: serde_json::Value,
    ) -> anyhow::Result<String>;

    /// The tools available right now, for executors whose list changes while
    /// the agent runs. `None` means the list given at build time stands.
    fn live_mcp_tools(&self) -> Option<Vec<crate::tools::search::McpToolEntry>> {
        None
    }

    /// Each connected server's own `instructions`, from its handshake: the
    /// guide it wants the model to have, like a native connector's `guide.md`.
    /// `None` means no server has anything to say. Read once, when the
    /// conversation's prompt is built; a server that appears later says it in
    /// a notice, because the prompt of a started conversation does not change.
    fn live_mcp_instructions(&self) -> Option<Vec<(String, String)>> {
        None
    }

    /// How long an agent waits for a call before moving on and hearing about
    /// it when it ends. `None` means it waits for the answer.
    fn foreground_limit(&self) -> Option<std::time::Duration> {
        None
    }

    /// True when the MCP server of that name is this executor's to run,
    /// connected or not. It is what decides which side of a
    /// [`CompositeMcpExecutor`](super::CompositeMcpExecutor) answers a
    /// `mcp_call`: a name on this machine belongs to this machine, and a
    /// server that is merely down must not be answered by the other side.
    fn knows_mcp_server(&self, _name: &str) -> bool {
        false
    }

    /// Every MCP server this executor can reach right now, with its state and
    /// its guide. `None` means "I am not the one who knows", so a side that is
    /// absent is not mistaken for a side with nothing to say.
    fn mcp_servers(&self) -> Option<Vec<McpServerSnapshot>> {
        None
    }
}

/// One MCP server, as the agent can see it right now: whoever runs it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpServerSnapshot {
    pub name: String,
    pub state: McpServerState,
    /// Its handshake's `instructions`, when it is up and wrote any.
    pub instructions: Option<String>,
    /// The last call it failed, as `tool: reason`. A connector can answer the
    /// handshake and still fail every call, and that is what a person asks the
    /// screen about (decided 03-12).
    pub last_error: Option<String>,
}

/// Whether an MCP server can answer, and how much it offers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum McpServerState {
    /// Connected and ready: this many tools.
    Up { tools: usize },
    /// Connecting, or coming back on its own. Its tools fail until then.
    Waiting,
    /// It gave up. Someone has to restart it.
    Down,
}

// =============================================================================
// State machine
// =============================================================================

#[derive(Debug, Clone, PartialEq)]
pub enum AgentState {
    Idle,
    Processing,
    AwaitingToolApproval { tool_id: String },
    ExecutingTool { tool_id: String },
    AwaitingUserInput,
    Error { message: String },
}

// =============================================================================
// Config
// =============================================================================

#[derive(Clone, Debug)]
pub struct AgentConfig {
    pub max_iterations: usize,
    /// Hard number of model calls one turn may make. `None` = the turn is
    /// governed by the batch cap and the context budget.
    ///
    /// `max_iterations` is a *per-batch* cap: when a batch ends, the outer loop
    /// starts another one as long as the context has room, so a model that
    /// keeps calling tools runs past it. An agent's own «Máx. pasos» is a
    /// promise to the person who typed it, so it lands here instead: three
    /// steps mean three calls and the turn closes saying why.
    pub max_turn_calls: Option<usize>,
    pub tool_timeout_seconds: u64,
    pub auto_approve_read_only: bool,
    pub ask_user_tool_enabled: bool,
    pub permission_mode: PermissionMode,
    /// Number of oracle consultations after which an escalation prompt is generated.
    /// 0 = never escalate automatically.
    pub oracle_escalation_threshold: u32,
    pub skills_enabled: bool,
    /// Read-only import of Claude Code skills (`~/.claude/skills`) and user
    /// memory (`~/.claude/CLAUDE.md`). Independent of `skills_enabled` — that
    /// one gates the whole skills subsystem, this one only the Claude source.
    pub claude_code_skills_enabled: bool,
    /// Register the built-in `customize-blazer` skill (config-schema
    /// anti-hallucination vaccine). TUI-level: the TUI turns it on, the
    /// server leaves it off.
    pub builtin_customize_skill: bool,
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self {
            // Per-batch iteration cap. The real governor is the context budget
            // (see should_auto_continue_after_cap), so this is a high safety net,
            // not a tight leash — capable models iterate over hundreds of tool
            // calls without losing the thread.
            max_iterations: 1000,
            max_turn_calls: None,
            tool_timeout_seconds: 30,
            auto_approve_read_only: true,
            ask_user_tool_enabled: true,
            permission_mode: PermissionMode::Default,
            oracle_escalation_threshold: 3,
            skills_enabled: true,
            claude_code_skills_enabled: true,
            builtin_customize_skill: false,
        }
    }
}

// =============================================================================
// Misc types
// =============================================================================

#[derive(Debug, Clone)]
pub enum AgentEvent {
    StateChanged(AgentState),
    ToolExecutionStarted(ToolExecution),
    ToolExecutionCompleted {
        tool_id: String,
        result: ToolResult,
    },
    ToolApprovalRequested {
        tool_id: String,
        tool_name: String,
    },
    MessageGenerated(String),
    Error(String),
    PlanningStarted,
    PlanReady {
        plan: String,
    },
    PlanExecutionStarted,
    SubAgentCompleted {
        summary: String,
        status: String,
    },
    AskUserQuestion {
        question: String,
        options: Vec<String>,
        allow_freeform: bool,
    },
    TodoListUpdated(Vec<TodoItem>),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AskUserResponse {
    pub question: String,
    pub answer: String,
    pub selected_option: Option<usize>,
}
