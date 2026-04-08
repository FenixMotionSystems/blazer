use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use codex_common::llm::{ChatInput, ChatMessage, LlmProvider, StreamEvent};

use crate::compaction::CompactionConfig;
use crate::protocol::{AgentMessage, HostMessage, ToolResult};
use crate::session::{now_ts, SessionEntry, SessionStore};
use crate::tools::{
    build_tool_definitions, is_read_only, parse_tool_calls, tool_type_from_name, ToolExecutor,
    ToolExecution,
};

// =============================================================================
// Agent
// =============================================================================

/// Core agent: manages conversation state, tool execution, and session persistence.
pub struct Agent {
    // Behaviour config
    config: AgentConfig,
    state: AgentState,

    // LLM providers
    main_provider: Arc<dyn LlmProvider>,
    oracle_provider: Option<Arc<dyn LlmProvider>>,

    // Tool execution
    tool_executor: ToolExecutor,

    // Communication with host (TUI / server WS handler)
    event_tx: mpsc::Sender<AgentMessage>,

    // Conversation & session persistence
    history: Vec<ChatMessage>,
    system_prompt: String,          // per-app, set at construction
    session: SessionStore,

    // Todo list
    todo_list: Vec<TodoItem>,

    // Compaction
    compaction_config: CompactionConfig,
    current_tokens: usize,

    // Cancellation
    cancel: CancellationToken,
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
    Planning,
    AwaitingPlanApproval,
    ExecutingPlan,
    AwaitingUserInput,
    Error { message: String },
}

// =============================================================================
// Config
// =============================================================================

#[derive(Clone, Debug)]
pub struct AgentConfig {
    pub max_iterations: usize,
    pub tool_timeout_seconds: u64,
    pub auto_approve_read_only: bool,
    pub ask_user_tool_enabled: bool,
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self {
            max_iterations: 50,
            tool_timeout_seconds: 30,
            auto_approve_read_only: true,
            ask_user_tool_enabled: true,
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
    ToolExecutionCompleted { tool_id: String, result: ToolResult },
    ToolApprovalRequested { tool_id: String, tool_name: String },
    MessageGenerated(String),
    Error(String),
    PlanningStarted,
    PlanReady { plan: String },
    PlanExecutionStarted,
    SubAgentCompleted { summary: String, status: String },
    AskUserQuestion { question: String, options: Vec<String>, allow_freeform: bool },
    TodoListUpdated(Vec<TodoItem>),
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct TodoItem {
    pub id: u32,
    pub title: String,
    pub status: TodoStatus,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "kebab-case")]
pub enum TodoStatus {
    NotStarted,
    InProgress,
    Completed,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AskUserResponse {
    pub question: String,
    pub answer: String,
    pub selected_option: Option<usize>,
}

// =============================================================================
// impl Agent
// =============================================================================

impl Agent {
    pub fn state(&self) -> &AgentState {
        &self.state
    }

    async fn set_state(&mut self, new_state: AgentState) -> anyhow::Result<()> {
        self.state = new_state;
        let _ = self
            .event_tx
            .send(AgentMessage::StateChanged {
                state: format!("{:?}", self.state),
            })
            .await;
        Ok(())
    }

    // -------------------------------------------------------------------------
    // Main entry point — called by WS handler / TUI for each user message
    // -------------------------------------------------------------------------

    pub async fn run_autonomous_loop(&mut self, user_input: String) -> anyhow::Result<()> {
        // 1. Persist + add to history
        let ts = now_ts();
        let _ = self
            .session
            .append(&SessionEntry::User { content: user_input.clone(), ts });
        self.history.push(ChatMessage::text("user", &user_input));

        let max_iter = self.config.max_iterations;
        let mut total_tokens: usize = 0;
        let mut total_duration_ms: u64 = 0;

        for _iter in 0..max_iter {
            // 2. Build ChatInput
            let system = format!("{}\n\n{}", build_tool_definitions(), self.system_prompt);
            let input = ChatInput {
                system,
                messages: self.history.clone(),
            };

            // 3. Stream completion
            self.set_state(AgentState::Processing).await?;
            let mut rx = self.main_provider.stream_completion(input, self.cancel.clone());

            let mut full_response = String::new();
            let mut parser = ThinkingParser::new();
            while let Some(event) = rx.recv().await {
                match event {
                    StreamEvent::Token { content } => {
                        full_response.push_str(&content);
                        for msg in parser.feed(&content) {
                            let _ = self.event_tx.send(msg).await;
                        }
                    }
                    StreamEvent::Done { tokens_predicted, duration_ms, .. } => {
                        // Flush any buffered content (e.g. partial tag at end of stream)
                        for msg in parser.flush() {
                            let _ = self.event_tx.send(msg).await;
                        }
                        self.current_tokens += tokens_predicted;
                        total_tokens += tokens_predicted;
                        total_duration_ms += duration_ms;
                        // NOTE: do NOT send ResponseComplete here — the loop may continue
                        // with more tool calls. ResponseComplete is sent only when the
                        // entire agent loop finishes (below).
                        break;
                    }
                    StreamEvent::Error { message } => {
                        let _ = self
                            .event_tx
                            .send(AgentMessage::Error { message: message.clone() })
                            .await;
                        self.set_state(AgentState::Error { message }).await?;
                        return Ok(());
                    }
                }
            }

            // 4. Persist assistant response
            let ts = now_ts();
            let _ = self.session.append(&SessionEntry::Assistant {
                content: full_response.clone(),
                ts,
            });
            self.history.push(ChatMessage::text("assistant", &full_response));

            // 5. Parse tool calls
            let tool_calls = parse_tool_calls(&full_response);
            if tool_calls.is_empty() {
                // No more tool calls → agent loop is truly done
                let _ = self
                    .event_tx
                    .send(AgentMessage::ResponseComplete {
                        tokens_used: total_tokens,
                        duration_ms: total_duration_ms,
                    })
                    .await;
                self.set_state(AgentState::Idle).await?;
                return Ok(());
            }

            // 6. Execute each tool call, collect results
            let mut tool_results_block = String::new();

            for call in tool_calls {
                let tool_id = uuid::Uuid::new_v4().to_string();

                let tool_type = match tool_type_from_name(&call.name) {
                    Some(t) => t,
                    None => {
                        tool_results_block.push_str(&format!(
                            "[Tool: {}]\nError: unknown tool\n\n",
                            call.name
                        ));
                        continue;
                    }
                };

                let requires_approval =
                    !self.config.auto_approve_read_only || !is_read_only(&tool_type);

                // Notify host of tool request
                let _ = self
                    .event_tx
                    .send(AgentMessage::ToolRequest {
                        tool_id: tool_id.clone(),
                        tool_name: call.name.clone(),
                        args: call.arguments.clone(),
                        requires_approval,
                    })
                    .await;

                self.set_state(AgentState::ExecutingTool { tool_id: tool_id.clone() })
                    .await?;

                // Execute (no pause-for-approval in Phase 1; host receives ToolRequest for UI only)
                let result_str = match self.tool_executor.execute(tool_type, call.arguments.clone()).await {
                    Ok(r)  => r.output,
                    Err(e) => format!("Error: {}", e),
                };

                // Notify host of completion
                let _ = self
                    .event_tx
                    .send(AgentMessage::ToolCompleted {
                        tool_id: tool_id.clone(),
                        result: ToolResult {
                            success: true,
                            output: result_str.clone(),
                            error: None,
                        },
                    })
                    .await;

                // Persist
                let ts = now_ts();
                let _ = self.session.append(&SessionEntry::ToolCall {
                    name: call.name.clone(),
                    args: call.arguments,
                    result: result_str.clone(),
                    ts,
                });

                tool_results_block
                    .push_str(&format!("[Tool: {}]\n{}\n\n", call.name, result_str));
            }

            // 7. Feed tool results back to model
            self.history.push(ChatMessage::text("user", tool_results_block));

            // 8. Check compaction
            self.check_and_trigger_compaction().await?;
        }

        // Max iterations reached
        let _ = self
            .event_tx
            .send(AgentMessage::Error {
                message: "Max iterations reached".into(),
            })
            .await;
        self.set_state(AgentState::Error {
            message: "Max iterations reached".into(),
        })
        .await?;
        Ok(())
    }

    // -------------------------------------------------------------------------
    // Host message routing (for WS / TUI dispatch)
    // -------------------------------------------------------------------------

    pub async fn process_message(&mut self, message: HostMessage) -> anyhow::Result<()> {
        match message {
            HostMessage::UserInput { content, .. } => {
                self.run_autonomous_loop(content).await?;
            }
            HostMessage::ApproveTool { tool_id } => {
                self.tool_executor.approve_tool(&tool_id).await?;
            }
            HostMessage::RejectTool { tool_id } => {
                self.tool_executor.reject_tool(&tool_id).await?;
            }
            HostMessage::Cancel => {
                self.cancel.cancel();
                self.tool_executor.cancel_all().await?;
                self.set_state(AgentState::Idle).await?;
            }
            HostMessage::Configure { .. } => {}
            HostMessage::ApprovePlan => {
                self.execute_plan("approved".into()).await?;
            }
            HostMessage::UserInputResponse(r) => {
                self.handle_user_response(r).await?;
            }
        }
        Ok(())
    }

    // -------------------------------------------------------------------------
    // Internal helpers
    // -------------------------------------------------------------------------

    async fn check_and_trigger_compaction(&mut self) -> anyhow::Result<()> {
        if self.current_tokens > self.compaction_config.trigger_threshold() {
            let _ = self
                .event_tx
                .send(AgentMessage::ResponseChunk(
                    "\n[System] Compacting conversation...\n".into(),
                ))
                .await;
            // TODO: wire real compaction.rs here
            self.current_tokens = self.compaction_config.summary_target_tokens;
        }
        Ok(())
    }

    pub async fn update_todo_list(&mut self, new_list: Vec<TodoItem>) -> anyhow::Result<()> {
        self.todo_list = new_list;
        Ok(())
    }

    pub async fn start_planning(&mut self, _user_message: String) -> anyhow::Result<()> {
        self.set_state(AgentState::Planning).await?;
        Ok(())
    }

    pub async fn handle_user_response(&mut self, _response: String) -> anyhow::Result<()> {
        match &self.state {
            AgentState::AwaitingPlanApproval => {
                self.set_state(AgentState::ExecutingPlan).await?;
            }
            AgentState::AwaitingUserInput => {
                self.set_state(AgentState::Processing).await?;
            }
            _ => {}
        }
        Ok(())
    }

    pub async fn execute_plan(&mut self, _plan: String) -> anyhow::Result<()> {
        self.set_state(AgentState::ExecutingPlan).await?;
        Ok(())
    }

    pub async fn handle_todo_update(&mut self, args: serde_json::Value) -> anyhow::Result<String> {
        if let Some(action) = args.get("action").and_then(|v| v.as_str()) {
            match action {
                "add" => {
                    let title = args
                        .get("title")
                        .and_then(|v| v.as_str())
                        .unwrap_or("Untitled task");
                    let id = (self.todo_list.len() + 1) as u32;
                    self.todo_list.push(TodoItem {
                        id,
                        title: title.to_string(),
                        status: TodoStatus::NotStarted,
                    });
                }
                "update_status" => {
                    let id = args.get("id").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
                    let status = args
                        .get("status")
                        .and_then(|v| v.as_str())
                        .unwrap_or("not-started");
                    if let Some(item) = self.todo_list.iter_mut().find(|i| i.id == id) {
                        item.status = match status {
                            "completed" => TodoStatus::Completed,
                            "in-progress" => TodoStatus::InProgress,
                            _ => TodoStatus::NotStarted,
                        };
                    }
                }
                "replace_all" => {
                    if let Some(items) = args.get("items").and_then(|v| v.as_array()) {
                        let mut new_list = Vec::new();
                        for (idx, item_val) in items.iter().enumerate() {
                            let title = item_val
                                .get("title")
                                .and_then(|v| v.as_str())
                                .unwrap_or("Task");
                            new_list.push(TodoItem {
                                id: (idx + 1) as u32,
                                title: title.to_string(),
                                status: TodoStatus::NotStarted,
                            });
                        }
                        self.todo_list = new_list;
                    }
                }
                _ => return Err(anyhow::anyhow!("Invalid TodoList action: {}", action)),
            }
        }
        Ok("Todo list updated".to_string())
    }
}

// =============================================================================
// ThinkingParser — routes token stream to ThinkingChunk / ResponseChunk / drop
// =============================================================================

#[derive(PartialEq)]
enum ParseState { Normal, InThink, InToolCall }

/// Stateful parser that:
///   • routes <think>…</think>       → ThinkingChunk  (shown in collapsible block)
///   • routes <tool_call>…</tool_call> → dropped       (already processed by agent)
///   • everything else               → ResponseChunk
/// Handles tags split across multiple tokens via a pending buffer.
struct ThinkingParser {
    pending: String,
    state: ParseState,
}

impl ThinkingParser {
    fn new() -> Self {
        Self { pending: String::new(), state: ParseState::Normal }
    }

    fn feed(&mut self, token: &str) -> Vec<AgentMessage> {
        self.pending.push_str(token);
        let mut out = Vec::new();
        loop {
            match self.state {
                ParseState::Normal => {
                    let tp = self.pending.find("<think>");
                    let cp = self.pending.find("<tool_call>");
                    match (tp, cp) {
                        (None, None) => {
                            let hold = max_suffix_prefix(&self.pending, &["<think>", "<tool_call>"]);
                            let safe = self.pending.len() - hold;
                            if safe > 0 {
                                out.push(AgentMessage::ResponseChunk(self.pending[..safe].to_string()));
                                self.pending = self.pending[safe..].to_string();
                            }
                            break;
                        }
                        _ => {
                            let (pos, tag, next) = match (tp, cp) {
                                (Some(t), Some(c)) if t <= c => (t, "<think>",     ParseState::InThink),
                                (Some(t), None)              => (t, "<think>",     ParseState::InThink),
                                (_, Some(c))                 => (c, "<tool_call>", ParseState::InToolCall),
                                _ => unreachable!(),
                            };
                            if pos > 0 {
                                out.push(AgentMessage::ResponseChunk(self.pending[..pos].to_string()));
                            }
                            self.pending = self.pending[pos + tag.len()..].to_string();
                            self.state = next;
                        }
                    }
                }
                ParseState::InThink => {
                    if let Some(pos) = self.pending.find("</think>") {
                        if pos > 0 {
                            out.push(AgentMessage::ThinkingChunk(self.pending[..pos].to_string()));
                        }
                        self.pending = self.pending[pos + "</think>".len()..].to_string();
                        self.state = ParseState::Normal;
                    } else {
                        let hold = suffix_prefix_len(&self.pending, "</think>");
                        let safe = self.pending.len() - hold;
                        if safe > 0 {
                            out.push(AgentMessage::ThinkingChunk(self.pending[..safe].to_string()));
                            self.pending = self.pending[safe..].to_string();
                        }
                        break;
                    }
                }
                ParseState::InToolCall => {
                    if let Some(pos) = self.pending.find("</tool_call>") {
                        // drop tool_call content silently
                        self.pending = self.pending[pos + "</tool_call>".len()..].to_string();
                        self.state = ParseState::Normal;
                    } else {
                        // drop what we can, hold back possible partial closing tag
                        let hold = suffix_prefix_len(&self.pending, "</tool_call>");
                        let safe = self.pending.len() - hold;
                        if safe > 0 {
                            self.pending = self.pending[safe..].to_string();
                        }
                        break;
                    }
                }
            }
        }
        out
    }

    fn flush(&mut self) -> Vec<AgentMessage> {
        if self.pending.is_empty() { return vec![]; }
        let content = std::mem::take(&mut self.pending);
        match self.state {
            ParseState::Normal     => vec![AgentMessage::ResponseChunk(content)],
            ParseState::InThink    => vec![AgentMessage::ThinkingChunk(content)],
            ParseState::InToolCall => vec![], // drop incomplete tool call
        }
    }
}

/// Largest suffix-prefix overlap across multiple candidate tags.
fn max_suffix_prefix(s: &str, tags: &[&str]) -> usize {
    tags.iter().map(|t| suffix_prefix_len(s, t)).max().unwrap_or(0)
}

/// How many bytes at the end of `s` match a prefix of `tag`.
fn suffix_prefix_len(s: &str, tag: &str) -> usize {
    let sb = s.as_bytes();
    let tb = tag.as_bytes();
    for len in (1..=tag.len().min(s.len())).rev() {
        if sb[sb.len() - len..] == tb[..len] {
            return len;
        }
    }
    0
}

// =============================================================================
// AgentBuilder
// =============================================================================

pub struct AgentBuilder {
    config: AgentConfig,
    main_provider: Option<Arc<dyn LlmProvider>>,
    oracle_provider: Option<Arc<dyn LlmProvider>>,
    system_prompt: String,
    session_id: Option<String>,
}

impl AgentBuilder {
    pub fn new() -> Self {
        Self {
            config: AgentConfig::default(),
            main_provider: None,
            oracle_provider: None,
            system_prompt: "You are a helpful coding assistant.".into(),
            session_id: None,
        }
    }

    pub fn main_provider(mut self, p: Arc<dyn LlmProvider>) -> Self {
        self.main_provider = Some(p);
        self
    }

    pub fn oracle_provider(mut self, p: Arc<dyn LlmProvider>) -> Self {
        self.oracle_provider = Some(p);
        self
    }

    pub fn system_prompt(mut self, prompt: String) -> Self {
        self.system_prompt = prompt;
        self
    }

    pub fn session_id(mut self, id: String) -> Self {
        self.session_id = Some(id);
        self
    }

    pub fn with_auto_approve_read_only(mut self, v: bool) -> Self {
        self.config.auto_approve_read_only = v;
        self
    }

    pub fn build(self, event_tx: mpsc::Sender<AgentMessage>) -> anyhow::Result<Agent> {
        let main_provider = self
            .main_provider
            .ok_or_else(|| anyhow::anyhow!("main_provider is required"))?;

        let sid = self
            .session_id
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());

        let session = SessionStore::new(&sid)?;
        let tool_timeout = self.config.tool_timeout_seconds;

        Ok(Agent {
            config: self.config,
            state: AgentState::Idle,
            main_provider,
            oracle_provider: self.oracle_provider,
            tool_executor: ToolExecutor::new(tool_timeout),
            event_tx,
            history: Vec::<ChatMessage>::new(),
            system_prompt: self.system_prompt,
            session,
            todo_list: Vec::new(),
            compaction_config: CompactionConfig::default(),
            current_tokens: 0,
            cancel: CancellationToken::new(),
        })
    }
}

impl Default for AgentBuilder {
    fn default() -> Self {
        Self::new()
    }
}
