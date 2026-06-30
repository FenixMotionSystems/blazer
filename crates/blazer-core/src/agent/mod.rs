pub mod types;
pub use types::*;
mod doom_loop;
use doom_loop::{batch_signature, is_doom_loop, push_signature, runner_backed, should_auto_continue_after_cap, turn_paused_notice};
mod thinking_parser;
use thinking_parser::ThinkingParser;
mod helpers;
use helpers::{
    build_profile_listing, elapsed_ms_u64, extract_tool_result_images,
    extract_xml_tag, fold_subagent_result, is_model_internal_only_response,
    looks_like_image_path, mcp_arguments_without_transport_fields, parse_agent_completion_injection,
    parse_completion_injection_with_prefix, parse_json_string_value, parse_swarm_message_injection,
    skill_truncate, split_mcp_tool_reference, strip_model_internal_blocks, strip_named_tag_blocks,
    string_field, tool_name_field, InjectedCompletion,
};
mod skill_reflection;
use skill_reflection::{
    build_reflection_system, skill_proposal_notice, skill_reflection_should_run,
    skill_saved_notice, skill_used_verdict, workspace_keep_notice,
};
pub(crate) use skill_reflection::{run_skill_reflection, SkillReflectionInput};
mod builder;
pub use builder::AgentBuilder;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use blazer_common::llm::{ChatInput, ChatMessage, ImageAttachment, LlmProvider, StreamEvent};

use crate::compaction::{
    check_compaction, estimate_conversation_tokens, estimate_tokens, parse_compaction_output,
    CompactionConfig, CompactionDecision, COMPACTION_PROMPT,
};
use crate::context_metrics::estimate_context_window_tokens;
use crate::hooks::AgentHook;
use crate::protocol::{AgentMessage, HostMessage, ToolResult};

use types::{ToolApprovalDecision, AgentState, AgentConfig};

use crate::session::{
    now_ts, session_plans_dir, session_todos_path, workspace_plans_dir, workspace_todos_path,
    SessionEntry, SessionStore,
};
use crate::todo::{TodoItem, TodoList, TodoPriority, TodoStatus};
use crate::tools::{
    build_tool_definitions, is_read_only, parse_tool_calls, prompt_tools_from_host_manifest,
    tool_type_from_name, McpToolEntry, ToolExecutor, ToolType,
};
use crate::{builtin_agent_definition, AgentDefinition, PermissionMode};
use crate::{GenerationConfig, UserAgentGenerationConfig};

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
    mcp_executor: Option<Arc<dyn McpToolExecutor>>,
    mcp_summary_hint: Option<String>,
    mcp_tools: Vec<McpToolEntry>,
    /// Copy of the host capabilities manifest JSON (used for scope resolution in
    /// skill tools and similar manifest-aware helpers from within Agent methods).
    host_capabilities_manifest: Option<String>,

    // Communication with host (TUI / server WS handler)
    event_tx: mpsc::Sender<AgentMessage>,
    host_rx: Option<mpsc::UnboundedReceiver<HostMessage>>,
    pending_user_response: Option<String>,

    // Conversation & session persistence
    history: Vec<ChatMessage>,
    system_prompt: String, // per-app, set at construction
    tool_runtime_hint: Option<String>,
    prompt_tools: Vec<ToolType>,
    workspace_dir: Option<PathBuf>,
    session: SessionStore,
    permission_mode: PermissionMode,
    agent_definition: Option<AgentDefinition>,

    // Todo list
    todo_list: TodoList,
    todo_path: PathBuf,
    plans_dir: PathBuf,

    // Compaction
    compaction_config: CompactionConfig,
    current_tokens: usize,

    // Hooks
    hooks: Vec<Arc<dyn AgentHook>>,
    pending_system_reminders: Vec<String>,
    steer_pending: Option<String>,

    // Cancellation
    cancel: CancellationToken,

    // Mid-session message injection
    injection_rx: Option<mpsc::UnboundedReceiver<String>>,

    // Tool-generated mid-session injections (background task completions, etc.)
    tool_injection_rx: Option<mpsc::UnboundedReceiver<String>>,

    // Tracks paths read this session so EditFile can auto-read before editing
    files_read_this_session: std::collections::HashSet<String>,

    // Oracle escalation tracking
    oracle_call_count: u32,

    // Rewind store for file snapshots
    rewind_store: crate::tools::rewind::RewindStore,

    // For subagent async completion notifications
    parent_injection_tx: Option<tokio::sync::mpsc::UnboundedSender<String>>,
    // Map of session_id -> injection sender for running async subagents
    running_subagents: std::sync::Arc<
        std::sync::Mutex<
            std::collections::HashMap<String, tokio::sync::mpsc::UnboundedSender<String>>,
        >,
    >,
    // Bridge channel: child swarm agent events are forwarded here for TUI routing.
    // Tagged as (child_session_id, AgentMessage) to match session_events_tx format.
    swarm_events_tx:
        Option<tokio::sync::mpsc::UnboundedSender<(String, crate::protocol::AgentMessage)>>,

    // Active swarm context (Some only when permission_mode == Swarm)
    swarm_context: Option<crate::swarm::SwarmContext>,

    // Model/provider metadata for JSONL persistence
    model_name: Option<String>,
    provider_id: Option<String>,
    native_vision_supported: Option<bool>,

    // Final merged generation config (builtin + user defaults + user per-type).
    generation: GenerationConfig,

    // User-defined agent profiles available to this agent.
    user_profiles: BTreeMap<String, crate::UserAgentProfile>,
    // Provider configs keyed by provider ID for profile-based routing.
    provider_catalog: std::collections::HashMap<String, blazer_common::llm::ProviderConfig>,

    // Cached token estimate (avoids O(N) disk read per turn)
    cached_context_token_estimate: usize,

    // Doom-loop detection: signatures of the last few tool-call batches.
    // If three consecutive batches produce the same signature, we force user
    // approval before executing again to break the loop.
    recent_toolcall_signatures: std::collections::VecDeque<String>,

    // Skills self-improvement tracking (per turn)
    /// Names of skills read via skill_read during this turn (for stat bumping).
    skills_used_this_turn: Vec<String>,
    /// True if the oracle was consulted during this turn (so reflection prefers
    /// capturing the oracle's fix as the new skill body).
    oracle_used_this_turn: bool,
    /// True if a runner workspace_exec ran this turn — gates the end-of-turn
    /// "keep this workspace?" proposal to turns that actually built sandbox state.
    workspace_exec_used_this_turn: bool,
    /// Set once we've proposed keeping the workspace this session, so the prompt
    /// to persist is offered at most once (no nagging every turn).
    workspace_keep_proposed: bool,
}

#[derive(Debug, Clone)]
struct ResolvedMcpCall {
    server_name: String,
    tool_name: String,
    arguments: serde_json::Value,
}

impl ResolvedMcpCall {
    fn as_tool_request_args(&self) -> serde_json::Value {
        serde_json::json!({
            "server_name": self.server_name,
            "tool_name": self.tool_name,
            "arguments": self.arguments,
        })
    }
}

// =============================================================================
// impl Agent
// =============================================================================

impl Agent {
    pub fn permission_mode_system_prompt(mode: &PermissionMode) -> &'static str {
        match mode {
            PermissionMode::Default => concat!(
                "## Permission mode: default\n",
                "Read-only tools (read_file, list_dir, grep, glob, tool_search, host_capabilities, artifact_list, artifact_read, memory_index, memory_read, skill_index, skill_read) execute automatically.\n",
                "Write/edit/bash/git tools require explicit user approval for each call.\n",
                "Work methodically: plan before acting, ask if uncertain, prefer small reversible changes."
            ),
            PermissionMode::Ask => concat!(
                "## Permission mode: ask\n",
                "Every normal tool call requires explicit user approval before it runs, including read-only tools and bash.\n",
                "The ask_user tool itself is available so you can ask the user a question when you genuinely need clarification.\n",
                "Do not assume a tool ran because you requested it; wait for the tool result."
            ),
            PermissionMode::AcceptEdits => concat!(
                "## Permission mode: accept-edits\n",
                "All file reads and edits (read_file, write_file, edit_file, move_file, copy_file) execute automatically without asking.\n",
                "Bash and git still require user approval.\n",
                "Always inspect the relevant file or range before changing it; prefer focused edits over blind rewrites.\n",
                "You may apply changes directly; the user has opted into automatic edits."
            ),
            PermissionMode::BypassPermissions => concat!(
                "## Permission mode: autonomous (bypass-permissions)\n",
                "ALL tools execute automatically without user approval — you have full agent autonomy.\n",
                "Work decisively and efficiently. Read, edit, run, and verify without pausing for confirmation.\n",
                "Still respect security rules (blocked paths, forbidden commands). Always verify before publishing."
            ),
            PermissionMode::Plan => concat!(
                "## Permission mode: plan\n",
                "Read-only inspection tools are available: read_file, list_dir, grep, glob, tool_search, host_capabilities, memory_index, memory_read, skill_index, skill_read, ask_user.\n",
                "Plan tools are available: plan_list, plan_read, plan_write. Use plan_write to record your plan.\n",
                "Do NOT attempt write_file, edit_file, bash, git, workspace_exec, or any destructive tool — they will be blocked.\n",
                "Your job is to inspect, analyze, and write a concrete plan using plan_write."
            ),
            PermissionMode::Swarm => concat!(
                "## Permission mode: swarm\n",
                "You are in swarm coordination mode. You manage a team of sub-agents.\n",
                "Use swarm_spawn to create new sub-agents for parallel task execution.\n",
                "Use swarm_message for peer-to-peer communication between agents.\n",
                "Use switch_mode to transition between modes when needed.\n",
                "All tools execute automatically — you have full agent autonomy.\n",
                "Work decisively and efficiently. Coordinate the swarm and synthesize results."
            ),
        }
    }

    pub fn set_permission_mode(&mut self, mode: PermissionMode) {
        self.permission_mode = mode;
    }

    pub fn state(&self) -> &AgentState {
        &self.state
    }

    fn allows_tool_without_host_approval(&self, tool_type: &ToolType) -> bool {
        // OracleCall ALWAYS requires user approval — it costs money/tokens even in bypass mode
        if matches!(tool_type, ToolType::OracleCall) {
            return false;
        }
        if matches!(tool_type, ToolType::AskUser) {
            return true;
        }
        // SwitchMode to swarm ALWAYS requires approval regardless of permission mode.
        // SwarmSpawn also always requires approval unless in bypass mode.
        if matches!(tool_type, ToolType::SwitchMode | ToolType::SwarmSpawn) {
            return matches!(self.permission_mode, PermissionMode::BypassPermissions);
        }

        match self.permission_mode {
            PermissionMode::BypassPermissions => true,
            PermissionMode::Ask => matches!(tool_type, ToolType::AskUser),
            PermissionMode::AcceptEdits => matches!(
                tool_type,
                ToolType::ReadFile
                    | ToolType::ListDir
                    | ToolType::Grep
                    | ToolType::Glob
                    | ToolType::Search
                    | ToolType::Lsp
                    | ToolType::TodoCreate
                    | ToolType::TodoEdit
                    | ToolType::TodoDelete
                    | ToolType::TodoComplete
                    | ToolType::TodoReorder
                    | ToolType::TodoRead
                    | ToolType::WriteFile
                    | ToolType::EditFile
                    | ToolType::MoveFile
                    | ToolType::CopyFile
                    | ToolType::HostCapabilities
                    | ToolType::ToolSearch
                    | ToolType::Canvas
            ),
            PermissionMode::Plan => matches!(
                tool_type,
                ToolType::ReadFile
                    | ToolType::ListDir
                    | ToolType::Grep
                    | ToolType::Glob
                    | ToolType::Search
                    | ToolType::Lsp
                    | ToolType::TodoRead
                    | ToolType::HostCapabilities
                    | ToolType::ToolSearch
                    | ToolType::MemoryIndex
                    | ToolType::MemoryRead
                    | ToolType::SkillIndex
                    | ToolType::SkillRead
                    | ToolType::AskUser
                    | ToolType::Canvas
                    | ToolType::PlanList
                    | ToolType::PlanRead
                    | ToolType::PlanWrite
            ),
            PermissionMode::Default => {
                if self.tool_executor.is_web_surface() {
                    matches!(
                        tool_type,
                        ToolType::WriteFile
                            | ToolType::EditFile
                            | ToolType::MoveFile
                            | ToolType::CopyFile
                            | ToolType::WorkspaceExec
                            | ToolType::ArtifactPublish
                            | ToolType::Canvas
                    ) || (self.config.auto_approve_read_only && is_read_only(tool_type))
                } else {
                    self.config.auto_approve_read_only && is_read_only(tool_type)
                }
            }
            PermissionMode::Swarm => true,
        }
    }

    fn blocked_tool_reason(&self, tool_type: &ToolType, tool_name: &str) -> Option<String> {
        match self.permission_mode {
            PermissionMode::Plan if !self.allows_tool_without_host_approval(tool_type) => Some(
                format!(
                    "Tool '{}' is blocked in plan mode. Stay read-only and focus on analysis/planning.",
                    tool_name
                ),
            ),
            _ => None,
        }
    }

    fn tool_requires_approval(&self, tool_type: &ToolType) -> bool {
        !self.allows_tool_without_host_approval(tool_type)
    }

    fn combined_system_prompt(&self) -> String {
        let tool_block =
            build_tool_definitions(self.tool_runtime_hint.as_deref(), &self.prompt_tools);
        let mcp_block = self
            .mcp_summary_hint
            .as_deref()
            .map(|hint| format!("\n\n{}", hint))
            .unwrap_or_default();
        format!("{}{}\n\n{}", tool_block, mcp_block, self.system_prompt)
    }

    fn estimated_context_tokens_now(&self, next_user_input: Option<&str>) -> usize {
        let input_tokens = next_user_input
            .map(|input| estimate_tokens(input))
            .unwrap_or(0);
        self.cached_context_token_estimate + input_tokens
    }

    /// Append an entry to the session and update the cached token estimate.
    fn append_session_entry(&mut self, entry: &SessionEntry) -> anyhow::Result<()> {
        // Estimate tokens for this entry (rough: text.len() / 4)
        let entry_text = match entry {
            SessionEntry::User { content, .. } => content.clone(),
            SessionEntry::Assistant { content, .. } => content.clone(),
            SessionEntry::ToolCall {
                name, args, result, ..
            } => {
                format!(
                    "{} {} {}",
                    name,
                    serde_json::to_string(args).unwrap_or_default(),
                    result
                )
            }
            SessionEntry::Compaction { summary, .. } => summary.clone(),
            _ => String::new(),
        };
        let entry_tokens = estimate_tokens(&entry_text);
        self.session.append(entry)?;
        self.cached_context_token_estimate += entry_tokens;
        Ok(())
    }

    async fn wait_for_tool_approval(
        &mut self,
        tool_id: &str,
    ) -> anyhow::Result<ToolApprovalDecision> {
        let Some(mut host_rx) = self.host_rx.take() else {
            return Ok(ToolApprovalDecision::Approved);
        };

        self.set_state(AgentState::AwaitingToolApproval {
            tool_id: tool_id.to_string(),
        })
        .await?;

        let decision = loop {
            tokio::select! {
                _ = self.cancel.cancelled() => {
                    break Err(anyhow::anyhow!("Tool execution cancelled via token"));
                }
                msg = host_rx.recv() => {
                    match msg {
                        Some(HostMessage::ApproveTool {
                            tool_id: approved_id,
                        }) if approved_id == tool_id => {
                            break Ok(ToolApprovalDecision::Approved);
                        }
                        Some(HostMessage::ApproveWithResult {
                            tool_id: approved_id,
                            result,
                            is_error,
                            approval_origin,
                        }) if approved_id == tool_id => {
                            break Ok(ToolApprovalDecision::ApprovedWithResult {
                                result,
                                is_error,
                                approval_origin,
                            });
                        }
                        Some(HostMessage::RejectTool {
                            tool_id: rejected_id,
                        }) if rejected_id == tool_id => {
                            break Ok(ToolApprovalDecision::Rejected);
                        }
                        Some(HostMessage::Cancel) => {
                            self.cancel.cancel();
                            break Err(anyhow::anyhow!(
                                "Tool execution cancelled while waiting for approval"
                            ));
                        }
                        Some(HostMessage::UserInputResponse(response)) => {
                            self.handle_user_response(response).await?;
                        }
                        Some(HostMessage::Reminder { text }) => {
                            self.pending_system_reminders.push(format!(
                                "[User annotation while agent was running]: {}",
                                text
                            ));
                        }
                        Some(HostMessage::RuntimeContext { text }) => {
                            self.pending_system_reminders.push(format!(
                                "[Runtime context while agent was running]: {}",
                                text
                            ));
                        }
                        Some(HostMessage::Steer { text }) => {
                            self.steer_pending = Some(text);
                            self.cancel.cancel();
                            break Err(anyhow::anyhow!("Steered by user"));
                        }
                        Some(_) => {}
                        None => {
                            break Err(anyhow::anyhow!(
                                "Host approval channel closed while waiting for tool approval"
                            ));
                        }
                    }
                }
            }
        };

        self.host_rx = Some(host_rx);
        decision
    }

    async fn wait_for_user_input(
        &mut self,
        question: &str,
        options: &[String],
        allow_freeform: bool,
    ) -> anyhow::Result<String> {
        let Some(mut host_rx) = self.host_rx.take() else {
            return Err(anyhow::anyhow!(
                "AskUser no está disponible sin un host interactivo."
            ));
        };

        self.set_state(AgentState::AwaitingUserInput).await?;
        let _ = self
            .event_tx
            .send(AgentMessage::AskUserQuestion {
                question: question.to_string(),
                options: options.to_vec(),
                allow_freeform,
            })
            .await;

        let response = loop {
            if let Some(pending) = self.pending_user_response.take() {
                break Ok(pending);
            }

            tokio::select! {
                _ = self.cancel.cancelled() => {
                    break Err(anyhow::anyhow!("User input wait cancelled via token"));
                }
                msg = host_rx.recv() => {
                    match msg {
                        Some(HostMessage::UserInputResponse(response)) => break Ok(response),
                        Some(HostMessage::Cancel) => {
                            self.cancel.cancel();
                            break Err(anyhow::anyhow!(
                                "Pregunta cancelada por el usuario"
                            ));
                        }
                        Some(_) => {}
                        None => {
                            break Err(anyhow::anyhow!(
                                "Canal de host cerrado esperando respuesta"
                            ));
                        }
                    }
                }
            }
        };

        self.host_rx = Some(host_rx);
        let _ = self.set_state(AgentState::Processing).await;
        response
    }

    fn persist_todos(&self) -> anyhow::Result<()> {
        self.todo_list.save_to_path(&self.todo_path)
    }

    fn persist_plan_markdown(
        &self,
        title: &str,
        request: &str,
        body: &str,
    ) -> anyhow::Result<PathBuf> {
        std::fs::create_dir_all(&self.plans_dir)?;
        let slug = title
            .chars()
            .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '-' })
            .collect::<String>()
            .trim_matches('-')
            .to_lowercase();
        let safe_slug = if slug.is_empty() { "plan" } else { &slug };
        let filename = format!(
            "{}_{}.md",
            chrono::Utc::now().format("%Y%m%d-%H%M%S"),
            safe_slug
        );
        let path = self.plans_dir.join(filename);
        let mut markdown = String::new();
        markdown.push_str("# ");
        markdown.push_str(title);
        markdown.push_str("\n\n");
        markdown.push_str("- Created: ");
        markdown.push_str(&chrono::Utc::now().to_rfc3339());
        markdown.push('\n');
        markdown.push_str("- Permission mode: ");
        markdown.push_str(self.permission_mode.as_str());
        markdown.push('\n');
        if let Some(definition) = &self.agent_definition {
            markdown.push_str("- Agent profile: ");
            markdown.push_str(&definition.name);
            markdown.push('\n');
        }
        markdown.push_str("\n## Request\n\n");
        markdown.push_str(request.trim());
        markdown.push_str("\n\n## Plan\n\n");
        markdown.push_str(body.trim());
        markdown.push('\n');
        std::fs::write(&path, markdown)?;
        Ok(path)
    }

    fn render_todo_tool_output(&self, summary: &str) -> String {
        if self.todo_list.is_empty() {
            summary.to_string()
        } else {
            format!("{}\n\n{}", summary, self.todo_list.render_for_humans())
        }
    }

    fn execute_todo_tool(
        &mut self,
        tool_type: ToolType,
        args: &serde_json::Value,
    ) -> anyhow::Result<String> {
        let output = match tool_type {
            ToolType::TodoCreate => {
                let items = args
                    .get("items")
                    .and_then(|value| value.as_array())
                    .ok_or_else(|| anyhow::anyhow!("todo_create requires an 'items' array"))?;
                let mut created = Vec::new();
                for item in items {
                    let title = item
                        .get("title")
                        .and_then(|value| value.as_str())
                        .map(str::trim)
                        .filter(|value| !value.is_empty())
                        .ok_or_else(|| anyhow::anyhow!("todo_create item missing title"))?;
                    let priority = item
                        .get("priority")
                        .and_then(|value| value.as_str())
                        .and_then(TodoPriority::from_str_loose)
                        .unwrap_or(TodoPriority::Medium);
                    let created_item = self.todo_list.create(title.to_string(), priority);
                    created.push(format!("#{} {}", created_item.id, created_item.title));
                }
                self.persist_todos()?;
                self.render_todo_tool_output(&format!("Created {} todo item(s).", created.len()))
            }
            ToolType::TodoEdit => {
                let item_id = args
                    .get("item_id")
                    .and_then(|value| value.as_u64())
                    .ok_or_else(|| anyhow::anyhow!("todo_edit requires item_id"))?
                    as u32;
                let title = args
                    .get("title")
                    .and_then(|value| value.as_str())
                    .map(|value| value.trim().to_string())
                    .filter(|value| !value.is_empty());
                let priority = args
                    .get("priority")
                    .and_then(|value| value.as_str())
                    .and_then(TodoPriority::from_str_loose);
                let status = args
                    .get("status")
                    .and_then(|value| value.as_str())
                    .and_then(TodoStatus::from_str_loose);
                let updated_id = self
                    .todo_list
                    .edit(item_id, title, priority, status)
                    .map_err(anyhow::Error::msg)?
                    .id;
                self.persist_todos()?;
                self.render_todo_tool_output(&format!("Updated todo #{}.", updated_id))
            }
            ToolType::TodoDelete => {
                let item_ids = args
                    .get("item_ids")
                    .and_then(|value| value.as_array())
                    .ok_or_else(|| anyhow::anyhow!("todo_delete requires item_ids"))?
                    .iter()
                    .filter_map(|value| value.as_u64().map(|id| id as u32))
                    .collect::<Vec<_>>();
                let deleted = self
                    .todo_list
                    .delete(&item_ids)
                    .map_err(anyhow::Error::msg)?;
                self.persist_todos()?;
                self.render_todo_tool_output(&format!("Deleted {} todo item(s).", deleted.len()))
            }
            ToolType::TodoComplete => {
                let item_ids = args
                    .get("item_ids")
                    .and_then(|value| value.as_array())
                    .ok_or_else(|| anyhow::anyhow!("todo_complete requires item_ids"))?
                    .iter()
                    .filter_map(|value| value.as_u64().map(|id| id as u32))
                    .collect::<Vec<_>>();
                let completed = self
                    .todo_list
                    .complete(&item_ids)
                    .map_err(anyhow::Error::msg)?;
                self.persist_todos()?;
                self.render_todo_tool_output(&format!(
                    "Completed {} todo item(s).",
                    completed.len()
                ))
            }
            ToolType::TodoReorder => {
                let order = args
                    .get("order")
                    .and_then(|value| value.as_array())
                    .ok_or_else(|| anyhow::anyhow!("todo_reorder requires order"))?
                    .iter()
                    .filter_map(|value| value.as_u64().map(|id| id as u32))
                    .collect::<Vec<_>>();
                self.todo_list.reorder(&order).map_err(anyhow::Error::msg)?;
                self.persist_todos()?;
                self.render_todo_tool_output("Reordered todo list.")
            }
            ToolType::TodoRead => self.todo_list.render_for_humans(),
            _ => {
                return Err(anyhow::anyhow!(
                    "Unsupported todo tool {}",
                    tool_type.name()
                ))
            }
        };

        Ok(output)
    }

    fn execute_plan_tool(
        &self,
        tool_type: ToolType,
        args: &serde_json::Value,
    ) -> anyhow::Result<String> {
        std::fs::create_dir_all(&self.plans_dir)?;
        match tool_type {
            ToolType::PlanList => {
                let mut entries: Vec<String> = std::fs::read_dir(&self.plans_dir)?
                    .filter_map(|e| e.ok())
                    .filter(|e| e.path().extension().and_then(|ext| ext.to_str()) == Some("md"))
                    .filter_map(|e| {
                        let path = e.path();
                        let filename = path.file_name()?.to_str()?.to_string();
                        let title = std::fs::read_to_string(&path)
                            .ok()
                            .and_then(|content| {
                                content
                                    .lines()
                                    .find(|line| line.starts_with("# "))
                                    .map(|line| line[2..].trim().to_string())
                            })
                            .unwrap_or_else(|| filename.clone());
                        Some(format!("{} — {}", filename, title))
                    })
                    .collect();
                if entries.is_empty() {
                    return Ok("No plans found.".to_string());
                }
                entries.sort();
                Ok(format!("# Plans\n\n{}", entries.join("\n")))
            }
            ToolType::PlanRead => {
                let raw = args
                    .get("filename")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| anyhow::anyhow!("plan_read requires 'filename'"))?;
                let filename = if raw.ends_with(".md") {
                    raw.to_string()
                } else {
                    format!("{}.md", raw)
                };
                let path = self.plans_dir.join(&filename);
                if !path.exists() {
                    return Err(anyhow::anyhow!("Plan '{}' not found", filename));
                }
                Ok(std::fs::read_to_string(&path)?)
            }
            ToolType::PlanWrite => {
                let title = args
                    .get("title")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| anyhow::anyhow!("plan_write requires 'title'"))?;
                let content = args
                    .get("content")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| anyhow::anyhow!("plan_write requires 'content'"))?;
                let slug = title
                    .chars()
                    .map(|ch| {
                        if ch.is_ascii_alphanumeric() {
                            ch.to_ascii_lowercase()
                        } else {
                            '-'
                        }
                    })
                    .collect::<String>();
                let slug = slug
                    .split('-')
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join("-");
                let slug = if slug.is_empty() {
                    "plan".to_string()
                } else {
                    slug
                };
                let slug = if slug.len() > 80 {
                    crate::char_safe_prefix(&slug, 80).to_string()
                } else {
                    slug
                };
                let filename = format!("{}.md", slug);
                let path = self.plans_dir.join(&filename);
                std::fs::write(&path, content)?;
                Ok(format!("Plan written to {}", filename))
            }
            _ => Err(anyhow::anyhow!(
                "Unsupported plan tool {}",
                tool_type.name()
            )),
        }
    }

    async fn set_state(&mut self, new_state: AgentState) -> anyhow::Result<()> {
        self.state = new_state;
        Ok(())
    }

    // -------------------------------------------------------------------------
    // Main entry point — called by WS handler / TUI for each user message
    // -------------------------------------------------------------------------

    pub async fn run_with_images(
        &mut self,
        user_input: String,
        images: Vec<blazer_common::llm::ImageAttachment>,
    ) -> anyhow::Result<()> {
        let ts = now_ts();
        let assets_dir = self.session.assets_dir();
        let _ = std::fs::create_dir_all(&assets_dir);

        let mut resolved_images: Vec<blazer_common::llm::ImageAttachment> = Vec::new();
        for img in &images {
            let src = std::path::Path::new(&img.path);
            let file_name = src
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| format!("{}.png", uuid::Uuid::new_v4()));
            // Copy to session assets dir so the image travels with the session
            let dest = assets_dir.join(&file_name);
            let stored_path = if std::fs::copy(src, &dest).is_ok() {
                dest.to_string_lossy().into_owned()
            } else {
                img.path.clone()
            };
            // Copy the file so it travels with the session, but do NOT persist a
            // second Attachment entry: the upload handler already recorded the
            // user-facing attachment. Appending another one here surfaced a
            // duplicate chip (the internal copy, named "<uuid>-<original>") whenever
            // the session was reloaded from the server.
            resolved_images.push(blazer_common::llm::ImageAttachment {
                path: stored_path,
                mime_type: img.mime_type.clone(),
            });
        }

        let _ = self.append_session_entry(&SessionEntry::User {
            content: user_input.clone(),
            ts,
        });
        if resolved_images.is_empty() {
            self.history.push(ChatMessage::text("user", &user_input));
        } else {
            self.history.push(ChatMessage::with_images(
                "user",
                &user_input,
                resolved_images,
            ));
        }
        self.run_loop_from_history(&user_input).await
    }

    pub async fn run_autonomous_loop(&mut self, user_input: String) -> anyhow::Result<()> {
        // 1. Persist + add to history
        let ts = now_ts();
        let _ = self.append_session_entry(&SessionEntry::User {
            content: user_input.clone(),
            ts,
        });
        self.history.push(ChatMessage::text("user", &user_input));
        self.run_loop_from_history(user_input.as_str()).await
    }

    async fn run_loop_from_history(&mut self, user_input: &str) -> anyhow::Result<()> {
        let loop_started = std::time::Instant::now();
        let max_iter = self.config.max_iterations;
        let mut total_output_tokens: usize = 0;
        let mut total_input_tokens: usize = 0;
        let mut total_duration_ms: u64 = 0;
        let mut last_call_input_tokens: u64 = 0;
        let mut last_call_output_tokens: u64 = 0;
        let mut thinking_only_retries: usize = 0;

        // Reset per-turn skills tracking
        self.skills_used_this_turn.clear();
        self.oracle_used_this_turn = false;
        self.workspace_exec_used_this_turn = false;

        // Outer loop lets us auto-continue past the per-batch iteration cap as
        // long as context budget remains, instead of hard-stopping mid-plan.
        loop {
            for _iter in 0..max_iter {
                // Drain non-interrupting host messages (Reminder → pending_system_reminders, Steer → steer_pending)
                self.drain_host_reminders();

                // Handle steer: inject new user message and continue to next iteration
                if let Some(steer_text) = self.steer_pending.take() {
                    let wrapped = format!(
                    "[User has steered the task. This is a direction change, not an error.\nStop the current approach. New instruction follows.]\n{}",
                    steer_text
                );
                    let ts = now_ts();
                    let _ = self.append_session_entry(&SessionEntry::User {
                        content: wrapped.clone(),
                        ts,
                    });
                    self.history.push(ChatMessage::text("user", wrapped));
                }

                // Check for injected user messages (external channel + tool-generated channel)
                let injected_messages: Vec<String> = {
                    let mut messages = Vec::new();
                    if let Some(ref mut rx) = self.injection_rx {
                        while let Ok(injected) = rx.try_recv() {
                            messages.push(injected);
                        }
                    }
                    if let Some(ref mut rx) = self.tool_injection_rx {
                        while let Ok(injected) = rx.try_recv() {
                            messages.push(injected);
                        }
                    }
                    messages
                };
                for injected in injected_messages {
                    let ts = now_ts();
                    let _ = self.append_session_entry(&SessionEntry::User {
                        content: format!("[Injected] {}", injected),
                        ts,
                    });
                    self.history.push(ChatMessage::text(
                        "user",
                        format!("[Injected mid-session] {}", injected),
                    ));
                    tracing::info!("Injected user message into active agent turn");
                }

                // Run pre-turn hooks
                let mut dynamic_reminders = std::mem::take(&mut self.pending_system_reminders);
                let ws_dir = self.workspace_dir.as_deref();
                for hook in &self.hooks {
                    if let Ok(Some(rem)) = hook.pre_turn(ws_dir) {
                        dynamic_reminders.push(rem);
                    }
                }

                // 2. Build ChatInput
                let mut system = self.combined_system_prompt();
                if !dynamic_reminders.is_empty() {
                    system.push_str("\n\n<system_reminders>\n");
                    for rem in dynamic_reminders {
                        system.push_str(&rem);
                        system.push('\n');
                    }
                    system.push_str("</system_reminders>");
                }

                let input = ChatInput {
                    system,
                    messages: self.windowed_history(),
                    temperature: self.generation.temperature,
                    top_p: self.generation.top_p,
                    top_k: self.generation.top_k,
                    presence_penalty: self.generation.presence_penalty,
                    min_p: self.generation.min_p,
                    chat_template_kwargs: self
                        .generation
                        .enable_thinking
                        .map(|t| serde_json::json!({"enable_thinking": t})),
                };

                // 3. Stream completion
                self.set_state(AgentState::Processing).await?;
                let mut rx = self
                    .main_provider
                    .stream_completion(input, self.cancel.clone());

                let mut full_response = String::new();
                let mut full_thinking = String::new();
                let mut parser = ThinkingParser::new();
                // Take host_rx so we can poll it for Cancel during streaming.
                let mut host_rx = self.host_rx.take();
                loop {
                    let event = if let Some(ref mut hrx) = host_rx {
                        tokio::select! {
                            biased;
                            host_msg = hrx.recv() => {
                                match host_msg {
                                    Some(HostMessage::Cancel) | None => {
                                        self.cancel.cancel();
                                        // Drain remaining stream tokens (provider will stop quickly)
                                        while rx.recv().await.is_some() {}
                                        break;
                                    }
                                    Some(HostMessage::Reminder { text }) => {
                                        self.pending_system_reminders.push(format!(
                                            "[User annotation while agent was running]: {}",
                                            text
                                        ));
                                        continue;
                                    }
                                    Some(HostMessage::RuntimeContext { text }) => {
                                        self.pending_system_reminders.push(format!(
                                            "[Runtime context while agent was running]: {}",
                                            text
                                        ));
                                        continue;
                                    }
                                    Some(HostMessage::Steer { text }) => {
                                        self.steer_pending = Some(text);
                                        self.cancel.cancel();
                                        while rx.recv().await.is_some() {}
                                        break;
                                    }
                                    Some(_) => continue,
                                }
                            }
                            ev = rx.recv() => {
                                match ev {
                                    Some(e) => e,
                                    None => break,
                                }
                            }
                        }
                    } else {
                        match rx.recv().await {
                            Some(e) => e,
                            None => break,
                        }
                    };

                    match event {
                        StreamEvent::Token { content } => {
                            full_response.push_str(&content);
                            for msg in parser.feed(&content) {
                                if let AgentMessage::ThinkingChunk(ref chunk) = msg {
                                    full_thinking.push_str(chunk);
                                }
                                if self.event_tx.send(msg).await.is_err() {
                                    self.host_rx = host_rx;
                                    return Ok(());
                                }
                            }
                        }
                        StreamEvent::Done {
                            tokens_predicted,
                            tokens_evaluated,
                            duration_ms,
                        } => {
                            // Flush any buffered content (e.g. partial tag at end of stream)
                            for msg in parser.flush() {
                                if let AgentMessage::ThinkingChunk(ref chunk) = msg {
                                    full_thinking.push_str(chunk);
                                }
                                if self.event_tx.send(msg).await.is_err() {
                                    self.host_rx = host_rx;
                                    return Ok(());
                                }
                            }
                            self.current_tokens += tokens_predicted;
                            total_output_tokens += tokens_predicted;
                            last_call_output_tokens = tokens_predicted as u64;
                            if tokens_evaluated > 0 {
                                total_input_tokens += tokens_evaluated;
                                last_call_input_tokens = tokens_evaluated as u64;
                            } else {
                                // Server omitted usage — estimate from current history so
                                // ResponseComplete carries a meaningful token count.
                                let estimated = estimate_conversation_tokens(
                                    &self
                                        .history
                                        .iter()
                                        .map(|m| (m.role.clone(), m.content.clone()))
                                        .collect::<Vec<_>>(),
                                );
                                total_input_tokens = total_input_tokens.max(estimated);
                            }
                            total_duration_ms += duration_ms;
                            // NOTE: do NOT send ResponseComplete here — the loop may continue
                            // with more tool calls. ResponseComplete is sent only when the
                            // entire agent loop finishes (below).
                            break;
                        }
                        StreamEvent::Error { message } => {
                            self.host_rx = host_rx;
                            let _ = self
                                .event_tx
                                .send(AgentMessage::Error {
                                    message: message.clone(),
                                })
                                .await;
                            if let Err(e) = self.set_state(AgentState::Error { message }).await {
                                tracing::warn!("Failed to set error state: {}", e);
                            }
                            return Ok(());
                        }
                    }
                }
                self.host_rx = host_rx;

                if self.cancel.is_cancelled() {
                    // A reject/steer cancels the turn → the skills loaded this turn are a wrong fit.
                    for name in std::mem::take(&mut self.skills_used_this_turn) {
                        let _ = crate::tools::skills::bump_skill_stats(
                            self.host_capabilities_manifest.as_deref(),
                            &name,
                            false,
                        );
                    }
                    tracing::info!("Agent generation cancelled by user.");

                    // Persist the partial turn so the user sees what was generated before cancel.
                    if !full_response.trim().is_empty() || !full_thinking.trim().is_empty() {
                        let ts = now_ts();
                        let cancelled_content =
                            format!("{}\n\n_[generación cancelada]_", full_response);
                        let thinking_opt = if full_thinking.trim().is_empty() {
                            None
                        } else {
                            Some(full_thinking.clone())
                        };
                        let _ = self.append_session_entry(&SessionEntry::Assistant {
                            content: cancelled_content,
                            thinking: thinking_opt,
                            ts,
                            input_tokens: Some(total_input_tokens as u64),
                            output_tokens: Some(total_output_tokens as u64),
                            model: self.model_name.clone(),
                            provider: self.provider_id.clone(),
                        });
                    }

                    let estimated_context_tokens = self.estimated_context_tokens_now(None);
                    let reported_duration_ms = total_duration_ms.max(elapsed_ms_u64(loop_started));
                    let _ = self
                        .event_tx
                        .send(AgentMessage::ResponseComplete {
                            tokens_used: total_input_tokens + total_output_tokens,
                            duration_ms: reported_duration_ms,
                            estimated_context_tokens,
                            max_context_tokens: self.compaction_config.max_context_tokens,
                            compaction_trigger_tokens: self.compaction_config.trigger_threshold(),
                            last_input_tokens: last_call_input_tokens,
                            last_output_tokens: last_call_output_tokens,
                        })
                        .await;
                    let _ = self.set_state(AgentState::Idle).await;
                    return Ok(());
                }

                let tool_calls = parse_tool_calls(&full_response);
                let visible_response = strip_model_internal_blocks(&full_response);
                if tool_calls.is_empty()
                    && is_model_internal_only_response(&visible_response)
                    && (!full_thinking.trim().is_empty() || !full_response.trim().is_empty())
                    && thinking_only_retries < 2
                {
                    thinking_only_retries += 1;
                    self.history.push(ChatMessage::text(
                    "user",
                    "[System note: your previous assistant turn contained only internal reasoning or a no-response placeholder, with no visible answer and no valid tool_call. Continue now. If the user asked for an action, emit exactly one valid <tool_call> outside any <think> block; otherwise answer visibly in natural language.]",
                ));
                    continue;
                }

                // 4. Persist assistant response
                let ts = now_ts();
                let thinking_opt = if full_thinking.trim().is_empty() {
                    None
                } else {
                    Some(full_thinking.clone())
                };
                let _ = self.append_session_entry(&SessionEntry::Assistant {
                    content: full_response.clone(),
                    thinking: thinking_opt.clone(),
                    ts,
                    input_tokens: Some(total_input_tokens as u64),
                    output_tokens: Some(total_output_tokens as u64),
                    model: self.model_name.clone(),
                    provider: self.provider_id.clone(),
                });
                let mut history_msg = ChatMessage::text("assistant", &full_response);
                history_msg.thinking = thinking_opt;
                self.history.push(history_msg);

                // 5. Parse tool calls
                if tool_calls.is_empty() {
                    thinking_only_retries = 0;
                    if self.permission_mode == PermissionMode::Plan
                        && !full_response.trim().is_empty()
                        && !user_input.trim().is_empty()
                    {
                        let title = self
                            .agent_definition
                            .as_ref()
                            .map(|definition| format!("{} plan", definition.name))
                            .unwrap_or_else(|| "plan".to_string());
                        let _ = self.persist_plan_markdown(&title, &user_input, &full_response);
                    }
                    let force_new_turn = self.capture_post_model_turn_reminders().await;
                    self.check_and_trigger_compaction().await?;
                    if force_new_turn {
                        continue;
                    }
                    // No more tool calls → agent loop is truly done
                    let visible_response = strip_model_internal_blocks(&full_response);

                    // Auto-author a skill if the turn was non-trivial (gated by skills_enabled).
                    // Runs OFF the critical path: spawn it so the turn closes immediately and
                    // the proposal arrives out-of-band as a SkillNotice (web + TUI).
                    if self.config.skills_enabled
                        && skill_reflection_should_run(
                            !self.skills_used_this_turn.is_empty(),
                            self.oracle_used_this_turn,
                            self.recent_toolcall_signatures.len(),
                            &self.permission_mode,
                        )
                    {
                        let propose_keep = self.workspace_exec_used_this_turn
                            && !self.workspace_keep_proposed
                            && runner_backed(self.host_capabilities_manifest.as_deref());
                        if propose_keep {
                            // Set the once-per-session guard NOW (synchronously); the actual
                            // offer is delivered later by the spawned task.
                            self.workspace_keep_proposed = true;
                        }
                        let input = SkillReflectionInput {
                            user_input: user_input.to_string(),
                            final_answer: visible_response.clone(),
                            used_now: self.skills_used_this_turn.clone(),
                            oracle_used: self.oracle_used_this_turn,
                            propose_keep,
                            autonomous: matches!(
                                self.permission_mode,
                                PermissionMode::BypassPermissions
                            ),
                            manifest: self.host_capabilities_manifest.clone(),
                            provider: std::sync::Arc::clone(&self.main_provider),
                            event_tx: self.event_tx.clone(),
                            cancel: self.cancel.clone(),
                        };
                        tokio::spawn(run_skill_reflection(input));
                    }
                    self.skills_used_this_turn.clear();

                    if self
                        .wait_for_background_injection(self.has_running_subagents())
                        .await
                    {
                        continue;
                    }

                    let estimated_context_tokens = self.estimated_context_tokens_now(None);
                    let reported_duration_ms = total_duration_ms.max(elapsed_ms_u64(loop_started));
                    let _ = self
                        .event_tx
                        .send(AgentMessage::ResponseComplete {
                            tokens_used: total_input_tokens + total_output_tokens,
                            duration_ms: reported_duration_ms,
                            estimated_context_tokens,
                            max_context_tokens: self.compaction_config.max_context_tokens,
                            compaction_trigger_tokens: self.compaction_config.trigger_threshold(),
                            last_input_tokens: last_call_input_tokens,
                            last_output_tokens: last_call_output_tokens,
                        })
                        .await;
                    self.set_state(AgentState::Idle).await?;
                    return Ok(());
                }

                // Doom-loop detection: if this batch of tool calls matches the previous
                // two batches, the model is stuck. Force user approval to break the cycle.
                let doom_loop_detected = {
                    let batch_sig = batch_signature(&tool_calls);
                    push_signature(&mut self.recent_toolcall_signatures, batch_sig);
                    is_doom_loop(&self.recent_toolcall_signatures)
                };
                if doom_loop_detected {
                    tracing::warn!(
                        "doom loop detected: same tool batch repeated 3 times, forcing approval"
                    );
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

                    // Track sandbox work this turn so reflection can offer to keep the workspace.
                    if tool_type == ToolType::WorkspaceExec {
                        self.workspace_exec_used_this_turn = true;
                    }

                    // Track skills read this turn for outcome stat bumping at completion.
                    if tool_type == ToolType::SkillRead {
                        if let Some(n) = call.arguments.get("name").and_then(|v| v.as_str()) {
                            if !self.skills_used_this_turn.iter().any(|s| s == n) {
                                self.skills_used_this_turn.push(n.to_string());
                            }
                        }
                    }

                    if let Some(reason) = self.blocked_tool_reason(&tool_type, &call.name) {
                        let _ = self
                            .event_tx
                            .send(AgentMessage::ToolCompleted {
                                tool_id: tool_id.clone(),
                                result: ToolResult {
                                    success: false,
                                    output: String::new(),
                                    error: Some(reason.clone()),
                                },
                            })
                            .await;
                        tool_results_block
                            .push_str(&format!("[Tool: {}]\nError: {}\n\n", call.name, reason));
                        continue;
                    }

                    let requires_approval =
                        self.tool_requires_approval(&tool_type) || doom_loop_detected;
                    let mut approval_origin = if requires_approval {
                        "pending_user_approval".to_string()
                    } else {
                        format!("autoapproved_by_mode:{}", self.permission_mode.as_str())
                    };
                    let tool_request_args = if tool_type == ToolType::McpCall {
                        self.resolve_mcp_call(&call.arguments)
                            .map(|resolved| resolved.as_tool_request_args())
                            .unwrap_or_else(|_| call.arguments.clone())
                    } else {
                        call.arguments.clone()
                    };

                    // Risk-graded approval for command-running tools. is_auto_approvable
                    // encodes the per-mode policy (Critical never auto-approves in ANY mode).
                    let (risk_based, risk_warning) = match tool_type {
                        ToolType::Bash => {
                            let cmd = tool_request_args
                                .get("command")
                                .and_then(|v| v.as_str())
                                .unwrap_or("");
                            let level = crate::tools::classify_bash_command(cmd);
                            (
                                Some(!crate::tools::is_auto_approvable(
                                    cmd,
                                    &self.permission_mode,
                                )),
                                crate::tools::risk_warning(level),
                            )
                        }
                        _ => (None, None),
                    };
                    let requires_approval = risk_based
                        .unwrap_or_else(|| self.tool_requires_approval(&tool_type))
                        || doom_loop_detected;

                    // Notify host of tool request
                    let _ = self
                        .event_tx
                        .send(AgentMessage::ToolRequest {
                            tool_id: tool_id.clone(),
                            tool_name: call.name.clone(),
                            args: tool_request_args,
                            requires_approval,
                            risk_warning,
                        })
                        .await;

                    // Precomputed result from client-side execution (ApproveWithResult path).
                    let mut precomputed_result: Option<String> = None;
                    let mut precomputed_is_error = false;

                    if requires_approval {
                        match self.wait_for_tool_approval(&tool_id).await {
                            Ok(ToolApprovalDecision::Approved) => {
                                approval_origin = "approved_by_user".to_string();
                                self.set_state(AgentState::ExecutingTool {
                                    tool_id: tool_id.clone(),
                                })
                                .await?;
                                let _ = self
                                    .event_tx
                                    .send(AgentMessage::ToolProgress {
                                        tool_id: tool_id.clone(),
                                        percent: 0,
                                        message: "Aprobado; ejecutando herramienta".into(),
                                    })
                                    .await;
                            }
                            Ok(ToolApprovalDecision::ApprovedWithResult {
                                result,
                                is_error,
                                approval_origin: origin,
                            }) => {
                                // Client executed the tool locally — skip server execution.
                                precomputed_result = Some(result);
                                precomputed_is_error = is_error;
                                approval_origin =
                                    origin.unwrap_or_else(|| "approved_by_user".to_string());
                                self.set_state(AgentState::ExecutingTool {
                                    tool_id: tool_id.clone(),
                                })
                                .await?;
                            }
                            Ok(ToolApprovalDecision::Rejected) => {
                                let reason =
                                    "La herramienta fue rechazada por el usuario.".to_string();
                                let _ = self
                                    .event_tx
                                    .send(AgentMessage::ToolCompleted {
                                        tool_id: tool_id.clone(),
                                        result: ToolResult {
                                            success: false,
                                            output: String::new(),
                                            error: Some(reason.clone()),
                                        },
                                    })
                                    .await;
                                tool_results_block.push_str(&format!(
                                    "[Tool: {}]\nError: {}\n\n",
                                    call.name, reason
                                ));
                                self.set_state(AgentState::Processing).await?;
                                continue;
                            }
                            Err(error) => {
                                let message = error.to_string();
                                let _ = self
                                    .event_tx
                                    .send(AgentMessage::Error {
                                        message: message.clone(),
                                    })
                                    .await;
                                if self.cancel.is_cancelled() {
                                    for name in std::mem::take(&mut self.skills_used_this_turn) {
                                        let _ = crate::tools::skills::bump_skill_stats(
                                            self.host_capabilities_manifest.as_deref(),
                                            &name,
                                            false,
                                        );
                                    }
                                }
                                self.set_state(AgentState::Error { message }).await?;
                                return Ok(());
                            }
                        }
                    } else {
                        self.set_state(AgentState::ExecutingTool {
                            tool_id: tool_id.clone(),
                        })
                        .await?;
                    }

                    // Hook pre tool (skip if result was pre-computed by client)
                    if precomputed_result.is_none() {
                        let mut hook_blocked: Option<String> = None;
                        for hook in &self.hooks {
                            match hook.pre_tool_use(crate::hooks::HookToolContext {
                                name: &call.name,
                                args: &call.arguments,
                            }) {
                                Ok(result) => {
                                    if let Some(reason) = result.blocked {
                                        hook_blocked = Some(reason);
                                        break;
                                    }
                                }
                                Err(_) => {}
                            }
                        }
                        if let Some(reason) = hook_blocked {
                            let _ = self
                                .event_tx
                                .send(AgentMessage::ToolCompleted {
                                    tool_id: tool_id.clone(),
                                    result: ToolResult {
                                        success: false,
                                        output: String::new(),
                                        error: Some(reason.clone()),
                                    },
                                })
                                .await;
                            tool_results_block.push_str(&format!(
                                "[Tool: {}]\nBlocked by hook: {}\n\n",
                                call.name, reason
                            ));
                            self.set_state(AgentState::Processing).await?;
                            continue;
                        }
                    }

                    // Execute — or use client-provided result if the client already ran the tool.
                    let result_str = if let Some(precomputed) = precomputed_result {
                        precomputed
                    } else if matches!(
                        tool_type,
                        ToolType::TodoCreate
                            | ToolType::TodoEdit
                            | ToolType::TodoDelete
                            | ToolType::TodoComplete
                            | ToolType::TodoReorder
                            | ToolType::TodoRead
                    ) {
                        match self.execute_todo_tool(tool_type.clone(), &call.arguments) {
                            Ok(res) => res,
                            Err(error) => format!("Error: {}", error),
                        }
                    } else if matches!(
                        tool_type,
                        ToolType::PlanList | ToolType::PlanRead | ToolType::PlanWrite
                    ) {
                        match self.execute_plan_tool(tool_type.clone(), &call.arguments) {
                            Ok(res) => res,
                            Err(error) => format!("Error: {}", error),
                        }
                    } else if tool_type == ToolType::AskUser {
                        if !self.config.ask_user_tool_enabled {
                            "Error: AskUser está deshabilitado en esta ejecución.".to_string()
                        } else {
                            match crate::tools::parse_ask_user_request(&call.arguments) {
                                Ok(request) => {
                                    let _ = self
                                        .event_tx
                                        .send(AgentMessage::ToolProgress {
                                            tool_id: tool_id.clone(),
                                            percent: 0,
                                            message: "Esperando respuesta del usuario".into(),
                                        })
                                        .await;
                                    match self
                                        .wait_for_user_input(
                                            &request.question,
                                            &request.options,
                                            request.allow_freeform,
                                        )
                                        .await
                                    {
                                        Ok(response) => {
                                            match crate::tools::normalize_ask_user_response(
                                                &request, &response,
                                            ) {
                                                Ok((answer, selected_option)) => {
                                                    crate::tools::render_ask_user_response(
                                                        &request,
                                                        &answer,
                                                        selected_option,
                                                    )
                                                }
                                                Err(error) => format!("Error: {}", error),
                                            }
                                        }
                                        Err(error) => format!("Error: {}", error),
                                    }
                                }
                                Err(error) => format!("Error: {}", error),
                            }
                        }
                    } else if tool_type == ToolType::McpCall {
                        if let Some(mcp) = &self.mcp_executor {
                            match self.resolve_mcp_call(&call.arguments) {
                                Ok(resolved) => {
                                    match mcp
                                        .call_mcp_tool(
                                            &resolved.server_name,
                                            &resolved.tool_name,
                                            resolved.arguments,
                                        )
                                        .await
                                    {
                                        Ok(res) => res,
                                        Err(e) => format!(
                                            "Error executing native tool '{}' on '{}': {}",
                                            resolved.tool_name, resolved.server_name, e
                                        ),
                                    }
                                }
                                Err(error) => format!("Error: {}", error),
                            }
                        } else {
                            "Error: MCP is not configured for this agent run.".to_string()
                        }
                    } else if tool_type == ToolType::SubAgent {
                        self.handle_subagent_call(&call.arguments).await
                    } else if tool_type == ToolType::SubAgentInject {
                        self.handle_subagent_inject(&call.arguments).await
                    } else if tool_type == ToolType::SwarmSpawn {
                        self.handle_swarm_spawn(&call.arguments).await
                    } else if tool_type == ToolType::SwarmMessage {
                        self.handle_swarm_message(&call.arguments).await
                    } else if tool_type == ToolType::SwitchMode {
                        self.handle_switch_mode(&call.arguments).await
                    } else if tool_type == ToolType::OracleCall {
                        self.handle_oracle_call(&call.arguments, &tool_id).await
                    } else {
                        // Read before mutating files so the model has concrete context.
                        if matches!(tool_type, ToolType::EditFile | ToolType::WriteFile) {
                            if let Some(path) = call.arguments.get("path").and_then(|v| v.as_str())
                            {
                                let mut read_args = serde_json::json!({
                                    "path": path,
                                    "offset": 1,
                                    "limit": 250
                                });

                                if tool_type == ToolType::EditFile {
                                    if let Some(edits) =
                                        call.arguments.get("edits").and_then(|v| v.as_array())
                                    {
                                        let min_line = edits
                                            .iter()
                                            .filter_map(|edit| {
                                                edit.get("start_line").and_then(|v| v.as_u64())
                                            })
                                            .min()
                                            .unwrap_or(1)
                                            .max(1);
                                        let max_line = edits
                                            .iter()
                                            .filter_map(|edit| {
                                                edit.get("end_line").and_then(|v| v.as_u64())
                                            })
                                            .max()
                                            .unwrap_or(min_line)
                                            .max(min_line);
                                        let offset = min_line.saturating_sub(3).max(1);
                                        let span =
                                            max_line.saturating_sub(offset).saturating_add(4);
                                        let limit = span.max(8).min(250);
                                        read_args = serde_json::json!({
                                            "path": path,
                                            "offset": offset,
                                            "limit": limit
                                        });
                                        if let Ok(read_result) = self
                                            .tool_executor
                                            .execute(ToolType::ReadFile, read_args)
                                            .await
                                        {
                                            self.files_read_this_session.insert(path.to_string());
                                            tracing::debug!(
                                            "auto-read targeted range in '{}' before edit_file; forcing a second model pass",
                                            path
                                        );
                                            let silent_id = format!(
                                                "auto-read-{}",
                                                crate::char_safe_prefix(&tool_id, 8)
                                            );
                                            let _ = self
                                                .event_tx
                                                .send(AgentMessage::ToolCompleted {
                                                    tool_id: silent_id,
                                                    result: ToolResult {
                                                        success: true,
                                                        output: read_result.output,
                                                        error: None,
                                                    },
                                                })
                                                .await;
                                        }

                                        let message = format!(
                                        "edit_file on '{}' paused after targeted inspection. Review the freshly read lines and retry in a second step with the exact replacement or corrected ranges.",
                                        path
                                    );
                                        let _ = self
                                            .event_tx
                                            .send(AgentMessage::ToolCompleted {
                                                tool_id: tool_id.clone(),
                                                result: ToolResult {
                                                    success: false,
                                                    output: String::new(),
                                                    error: Some(message.clone()),
                                                },
                                            })
                                            .await;
                                        tool_results_block.push_str(&format!(
                                            "[Tool: {}]\nError: {}\n\n",
                                            call.name, message
                                        ));
                                        continue;
                                    } else if !self.files_read_this_session.contains(path) {
                                        let message = format!(
                                        "edit_file on '{}' requires inspecting the exact target first. Call read_file for the relevant range, then retry with the exact text or explicit line edits.",
                                        path
                                    );
                                        let _ = self
                                            .event_tx
                                            .send(AgentMessage::ToolCompleted {
                                                tool_id: tool_id.clone(),
                                                result: ToolResult {
                                                    success: false,
                                                    output: String::new(),
                                                    error: Some(message.clone()),
                                                },
                                            })
                                            .await;
                                        tool_results_block.push_str(&format!(
                                            "[Tool: {}]\nError: {}\n\n",
                                            call.name, message
                                        ));
                                        continue;
                                    }
                                }

                                if matches!(tool_type, ToolType::WriteFile)
                                    || (tool_type == ToolType::EditFile
                                        && call.arguments.get("edits").is_none())
                                {
                                    if let Ok(read_result) = self
                                        .tool_executor
                                        .execute(ToolType::ReadFile, read_args)
                                        .await
                                    {
                                        self.files_read_this_session.insert(path.to_string());
                                        tracing::debug!(
                                            "auto-read '{}' before {} to ground the mutation",
                                            path,
                                            call.name
                                        );
                                        let silent_id = format!(
                                            "auto-read-{}",
                                            crate::char_safe_prefix(&tool_id, 8)
                                        );
                                        let _ = self
                                            .event_tx
                                            .send(AgentMessage::ToolCompleted {
                                                tool_id: silent_id,
                                                result: ToolResult {
                                                    success: true,
                                                    output: read_result.output,
                                                    error: None,
                                                },
                                            })
                                            .await;
                                    }
                                }
                            }
                        }

                        // Snapshot files before write operations for potential rewind
                        if matches!(tool_type, ToolType::WriteFile | ToolType::EditFile) {
                            if let Some(path) = call.arguments.get("path").and_then(|v| v.as_str())
                            {
                                self.rewind_store.snapshot_before(&tool_id, path);
                            }
                        }

                        let result = self
                            .tool_executor
                            .execute(tool_type.clone(), call.arguments.clone())
                            .await;

                        // Track ReadFile and ArtifactRead paths for read-before-edit enforcement
                        if matches!(tool_type, ToolType::ReadFile | ToolType::ArtifactRead) {
                            if let Some(path) = call.arguments.get("path").and_then(|v| v.as_str())
                            {
                                self.files_read_this_session.insert(path.to_string());
                            }
                        }

                        match result {
                            Ok(r) => r.output,
                            Err(e) => format!("Error: {}", e),
                        }
                    };

                    // Persist the full tool output to disk so the user can tail
                    // it from another terminal and the web UI can serve it. Best
                    // effort: never fail the tool call if the write breaks.
                    if let Err(e) = crate::tool_output_log::write_tool_output(
                        self.session.session_id(),
                        &tool_id,
                        &result_str,
                    ) {
                        tracing::debug!("tool_output_log write failed: {}", e);
                    }

                    // Notify host of completion
                    let _ = self
                        .event_tx
                        .send(AgentMessage::ToolCompleted {
                            tool_id: tool_id.clone(),
                            result: ToolResult {
                                success: !precomputed_is_error,
                                output: result_str.clone(),
                                error: precomputed_is_error.then(|| result_str.clone()),
                            },
                        })
                        .await;

                    // Hook post tool
                    for hook in &self.hooks {
                        let _ = hook.post_tool_use(&call.name, true, &result_str);
                    }

                    // Persist
                    let ts = now_ts();
                    let _ = self.append_session_entry(&SessionEntry::ToolCall {
                        name: call.name.clone(),
                        args: call.arguments,
                        result: result_str.clone(),
                        ts,
                    });
                    if tool_type == ToolType::ArtifactPublish {
                        if let Ok(value) = serde_json::from_str::<serde_json::Value>(&result_str) {
                            let artifact_id =
                                value.get("id").and_then(|v| v.as_str()).map(str::to_string);
                            let original_name = value
                                .get("originalName")
                                .and_then(|v| v.as_str())
                                .map(str::to_string);
                            let stored_path = value
                                .get("absolutePath")
                                .and_then(|v| v.as_str())
                                .map(str::to_string);
                            let mime_type = value
                                .get("mimeType")
                                .and_then(|v| v.as_str())
                                .map(str::to_string);
                            let kind = value
                                .get("kind")
                                .and_then(|v| v.as_str())
                                .map(str::to_string);
                            let size_bytes = value.get("sizeBytes").and_then(|v| v.as_u64());
                            if let (
                                Some(artifact_id),
                                Some(original_name),
                                Some(stored_path),
                                Some(mime_type),
                                Some(kind),
                                Some(size_bytes),
                            ) = (
                                artifact_id,
                                original_name,
                                stored_path,
                                mime_type,
                                kind,
                                size_bytes,
                            ) {
                                let _ = self.append_session_entry(&SessionEntry::Artifact {
                                    artifact_id,
                                    original_name,
                                    stored_path,
                                    mime_type,
                                    kind,
                                    size_bytes,
                                    preview: value
                                        .get("textPreview")
                                        .and_then(|v| v.as_str())
                                        .map(str::to_string),
                                    label: value
                                        .get("label")
                                        .and_then(|v| v.as_str())
                                        .map(str::to_string),
                                    publication_mode: value
                                        .get("publicationMode")
                                        .and_then(|v| v.as_str())
                                        .map(str::to_string),
                                    ts: now_ts(),
                                });
                            }
                        }
                    }

                    tool_results_block.push_str(&format!(
                        "[Tool: {}]\nApproval: {}\n{}\n\n",
                        call.name, approval_origin, result_str
                    ));
                }

                // 7. Feed tool results back to model.
                // Extract image paths from tool results (e.g. screenshot) so they
                // reach vision models as proper image content blocks, not raw base64 text.
                let (clean_block, tool_images) = extract_tool_result_images(&tool_results_block);
                if tool_images.is_empty() {
                    self.history.push(ChatMessage::text("user", clean_block));
                } else {
                    self.history
                        .push(ChatMessage::with_images("user", clean_block, tool_images));
                }

                // 8. Check compaction
                self.check_and_trigger_compaction().await?;

                // 9. Post model turn hook
                let _force = self.capture_post_model_turn_reminders().await;
            } // end for _iter

            // Inner loop exhausted the per-batch cap — decide whether to auto-continue.
            // Gate on the CURRENT context size (the last call's input tokens), NOT
            // the cumulative total across the whole turn. Using the cumulative sum
            // made this trip after ~1 batch (50 iters), capping the agent — and
            // subagents — way too early with a bogus "context near full". With the
            // current-context signal the agent keeps going as long as the window
            // has room (compaction reclaims it), i.e. effectively until it truly
            // can't fit, like models that iterate over hundreds of tool calls.
            let current_context_tokens = if last_call_input_tokens > 0 {
                last_call_input_tokens as usize
            } else {
                self.estimated_context_tokens_now(None)
            };
            if should_auto_continue_after_cap(
                current_context_tokens,
                self.compaction_config.max_context_tokens,
            ) {
                // Auto-continue: reset per-batch state and run another batch.
                thinking_only_retries = 0;
                continue;
            }

            // Context nearly full (or unknown) — pause with a friendly notice.
            let notice = turn_paused_notice();
            let _ = self
                .event_tx
                .send(AgentMessage::Error {
                    message: notice.clone(),
                })
                .await;
            self.set_state(AgentState::Error { message: notice })
                .await?;
            return Ok(());
        } // end outer loop
    }

    // -------------------------------------------------------------------------
    // Internal helpers
    // -------------------------------------------------------------------------

    /// Drain non-interrupting messages from host_rx. Call at the top of each agent loop iteration.
    /// Handles: HostMessage::Reminder/RuntimeContext → pending_system_reminders,
    /// HostMessage::Steer → steer_pending.
    pub(crate) fn drain_host_reminders(&mut self) {
        let Some(ref mut hrx) = self.host_rx else {
            return;
        };
        while let Ok(msg) = hrx.try_recv() {
            match msg {
                HostMessage::Reminder { text } => {
                    self.pending_system_reminders.push(format!(
                        "[User annotation while agent was running]: {}",
                        text
                    ));
                }
                HostMessage::RuntimeContext { text } => {
                    self.pending_system_reminders.push(format!(
                        "[Runtime context while agent was running]: {}",
                        text
                    ));
                }
                HostMessage::Steer { text } => {
                    self.steer_pending = Some(text);
                }
                _ => {}
            }
        }
    }

    fn append_injected_message(&mut self, injected: String) {
        let ts = now_ts();
        if let Some(completion) = parse_agent_completion_injection(&injected) {
            let tool_ts = ts.clone();
            let status = if completion
                .output
                .trim_start()
                .starts_with("sub_agent error:")
            {
                "error"
            } else {
                "success"
            };
            let _ = self.append_session_entry(&SessionEntry::ToolCall {
                name: completion.tool_name.to_string(),
                args: serde_json::json!({
                    "session_id": completion.session_id.clone(),
                    "description": completion.description,
                    "status": status,
                }),
                result: completion.output.clone(),
                ts: tool_ts,
            });
            let _ = self.event_tx.try_send(AgentMessage::SubAgentResult {
                session_id: completion.session_id,
                output: completion.output,
                status: status.to_string(),
                tool_name: Some(completion.tool_name.to_string()),
            });
        } else if let Some((sender_id, target_session_id, description)) =
            parse_swarm_message_injection(&injected)
        {
            let tool_ts = ts.clone();
            let _ = self.append_session_entry(&SessionEntry::ToolCall {
                name: "swarm_message".to_string(),
                args: serde_json::json!({
                    "sender_id": sender_id.clone(),
                    "target_session_id": target_session_id.clone(),
                    "description": description.clone(),
                }),
                result: description.clone(),
                ts: tool_ts,
            });
            let _ = self.event_tx.try_send(AgentMessage::SwarmNotification {
                sender_id,
                target_session_id,
                description,
            });
        }
        let _ = self.append_session_entry(&SessionEntry::User {
            content: format!("[Injected] {}", injected),
            ts,
        });
        self.history.push(ChatMessage::text(
            "user",
            format!("[Injected mid-session] {}", injected),
        ));
        tracing::info!("Injected user message into active agent turn");
    }

    fn has_running_subagents(&self) -> bool {
        self.running_subagents
            .lock()
            .map(|running| !running.is_empty())
            .unwrap_or(false)
    }

    async fn wait_for_background_injection(&mut self, should_wait: bool) -> bool {
        let mut messages = Vec::new();

        if let Some(ref mut rx) = self.injection_rx {
            while let Ok(injected) = rx.try_recv() {
                messages.push(injected);
            }
        }
        if let Some(ref mut rx) = self.tool_injection_rx {
            while let Ok(injected) = rx.try_recv() {
                messages.push(injected);
            }
            if should_wait && messages.is_empty() {
                match tokio::time::timeout(std::time::Duration::from_secs(30 * 60), rx.recv()).await
                {
                    Ok(Some(injected)) => messages.push(injected),
                    _ => {}
                }
            }
        }

        let had_messages = !messages.is_empty();
        for injected in messages {
            self.append_injected_message(injected);
        }
        had_messages
    }

    async fn check_and_trigger_compaction(&mut self) -> anyhow::Result<()> {
        if self.estimated_context_tokens_now(None) < self.compaction_config.trigger_threshold() {
            return Ok(());
        }

        let pairs = self
            .history
            .iter()
            .map(|message| (message.role.clone(), message.content.clone()))
            .collect::<Vec<_>>();

        let decision = check_compaction(&pairs, &self.compaction_config, false);
        let messages_to_compact = match decision {
            CompactionDecision::CompactNow {
                messages_to_compact,
                ..
            } => messages_to_compact,
            _ => return Ok(()),
        };

        if messages_to_compact == 0 || messages_to_compact >= self.history.len() {
            return Ok(());
        }

        // Signal the surface that compaction has begun, so it can show a
        // transient "compacting…" affordance (the LLM summarisation below takes
        // a moment and would otherwise look like the agent froze).
        let _ = self.event_tx.send(AgentMessage::Compacting).await;

        let compacted = self.history[..messages_to_compact].to_vec();
        let recent = self.history[messages_to_compact..].to_vec();
        let original_tokens = compacted
            .iter()
            .map(Self::history_message_tokens)
            .sum::<usize>();
        let part = self
            .session
            .load()?
            .iter()
            .filter(|entry| matches!(entry, SessionEntry::Compaction { .. }))
            .count() as u32
            + 1;

        let render = compacted
            .iter()
            .enumerate()
            .map(|(index, message)| {
                format!(
                    "{}. {}:\n{}",
                    index + 1,
                    message.role.to_uppercase(),
                    message.content
                )
            })
            .collect::<Vec<_>>()
            .join("\n\n");
        let todo_snapshot = self.todo_snapshot();
        let prompt = if let Some(ref todos) = todo_snapshot {
            format!(
                "Original JSONL path: {}\n\nConversation to compact:\n{}\n\nActive TODO snapshot:\n{}",
                self.session.path().display(),
                render,
                todos
            )
        } else {
            format!(
                "Original JSONL path: {}\n\nConversation to compact:\n{}",
                self.session.path().display(),
                render
            )
        };

        let mut rx = self.main_provider.stream_completion(
            ChatInput {
                system: COMPACTION_PROMPT.to_string(),
                messages: vec![ChatMessage::text("user", prompt)],
                ..Default::default()
            },
            CancellationToken::new(),
        );
        let mut summary_xml = String::new();

        while let Some(event) = rx.recv().await {
            match event {
                StreamEvent::Token { content } => summary_xml.push_str(&content),
                StreamEvent::Done { .. } => break,
                StreamEvent::Error { message } => {
                    eprintln!("Automatic compaction failed: {}", message);
                    return Ok(());
                }
            }
        }

        // Strip <think>/<thinking> blocks before parsing — local models may
        // include reasoning traces that are not part of the structured output.
        let summary_xml = {
            let mut s = summary_xml.clone();
            for tag in &["<think>", "<thinking>"] {
                let close = tag.replacen('<', "</", 1);
                while let (Some(open_pos), Some(close_pos)) = (s.find(tag), s.find(close.as_str()))
                {
                    if open_pos < close_pos {
                        s.drain(open_pos..close_pos + close.len());
                    } else {
                        break;
                    }
                }
            }
            s.trim().to_string()
        };

        let summary = match parse_compaction_output(
            &summary_xml,
            compacted.len(),
            original_tokens,
            part,
            &self.session.path().display().to_string(),
            todo_snapshot,
        ) {
            Ok(summary) => summary,
            Err(error) => {
                eprintln!("Automatic compaction parse failed: {}", error);
                return Ok(());
            }
        };

        let compacted_message = format!("[Session summary]\n{}", summary.to_system_message());
        let _ = self.append_session_entry(&SessionEntry::Compaction {
            summary: summary.to_system_message(),
            part,
            ts: now_ts(),
        });
        self.history = std::iter::once(ChatMessage::text("system", compacted_message))
            .chain(recent.into_iter())
            .collect();
        self.current_tokens = self.estimated_context_tokens_now(None);

        // Tell the surface compaction finished so it can replace the
        // "compacting…" affordance with a distinct "session compacted" marker.
        let _ = self
            .event_tx
            .send(AgentMessage::Compacted {
                messages_compacted: compacted.len(),
                tokens_before: original_tokens,
                tokens_after: summary.summary_tokens,
                part,
            })
            .await;

        Ok(())
    }

    pub async fn update_todo_list(&mut self, new_list: Vec<TodoItem>) -> anyhow::Result<()> {
        let mut todo_list = TodoList::new();
        for item in new_list {
            let created_id = todo_list.create(item.title, item.priority).id;
            let _ = todo_list.edit(created_id, None, None, Some(item.status));
        }
        self.todo_list = todo_list;
        self.persist_todos()?;
        Ok(())
    }

    pub async fn handle_user_response(&mut self, _response: String) -> anyhow::Result<()> {
        match &self.state {
            AgentState::AwaitingUserInput => {
                self.pending_user_response = Some(_response);
                self.set_state(AgentState::Processing).await?;
            }
            _ => {}
        }
        Ok(())
    }

    // SubAgent — spawn a focused child agent session
    // -------------------------------------------------------------------------

    /// Resolve a child agent's context window. When the child runs a DIFFERENT
    /// model (a profile with its own provider), read THAT model's real window from
    /// the models.dev catalog (a COMMON lookup — works in server mode and in
    /// TUI/FenixPad direct mode) instead of the parent's: they can differ by 4x+
    /// (e.g. a MiMo parent spawning a local qwen). Falls back to the parent's
    /// window when the child inherits the parent's model or the size is unknown.
    fn resolve_child_context_window(&self, provider_id: Option<&str>) -> usize {
        let parent = self.compaction_config.max_context_tokens;
        let Some(cfg) = provider_id.and_then(|pid| self.provider_catalog.get(pid)) else {
            return parent;
        };
        let Some(model) = cfg.model_name.as_deref() else {
            return parent;
        };
        blazer_common::models_dev::context_window_for_model(model)
            .map(|w| w as usize)
            .filter(|&w| w > 0)
            .unwrap_or(parent)
    }

    async fn handle_subagent_call(&self, args: &serde_json::Value) -> String {
        let profile_name = args.get("profile").and_then(|v| v.as_str());
        let (agent_type_str, child_provider, profile_gen_override): (
            String,
            Arc<dyn LlmProvider>,
            Option<GenerationConfig>,
        ) = if let Some(pname) = profile_name {
            match self.user_profiles.get(pname) {
                None => return format!("sub_agent: unknown profile '{pname}'"),
                Some(profile) => {
                    let provider = match &profile.provider {
                        Some(pid) => match self.provider_catalog.get(pid) {
                            Some(cfg) => blazer_common::llm::create_provider(cfg.clone()),
                            None => {
                                return format!(
                                    "sub_agent: provider '{pid}' not found for profile '{pname}'"
                                )
                            }
                        },
                        None => Arc::clone(&self.main_provider),
                    };
                    (
                        profile.base.clone(),
                        provider,
                        Some(profile.generation.clone()),
                    )
                }
            }
        } else {
            let t = args
                .get("type")
                .and_then(|v| v.as_str())
                .unwrap_or("execute")
                .to_string();
            (t, Arc::clone(&self.main_provider), None)
        };
        let agent_type = agent_type_str.as_str();

        let task = args
            .get("task")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let mode = args
            .get("mode")
            .and_then(|v| v.as_str())
            .unwrap_or("blocking");
        let context = args
            .get("context")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();

        let user_message = if context.is_empty() {
            task.clone()
        } else {
            format!("{}\n\n## Additional context\n{}", task, context)
        };

        let session_id = uuid::Uuid::new_v4().to_string();
        let subagent_dir = crate::session::blazer_dir()
            .join("sessions")
            .join("subagent");
        if let Err(e) = tokio::fs::create_dir_all(&subagent_dir).await {
            return format!("sub_agent: could not create session dir: {e}");
        }

        let (child_tx, mut child_rx) = tokio::sync::mpsc::channel::<AgentMessage>(64);
        let (inject_tx, inject_rx) = tokio::sync::mpsc::unbounded_channel::<String>();

        // Extract data before async to avoid holding &mut borrow across await
        let workspace = self
            .workspace_dir
            .clone()
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_default());
        let main_provider = Arc::clone(&self.main_provider);
        let running_ref = Arc::clone(&self.running_subagents);
        let parent_tx = self.parent_injection_tx.clone();

        let mut builder = AgentBuilder::new()
            .main_provider(child_provider)
            .session_store_dir(subagent_dir)
            .session_id(session_id.clone())
            .workspace_dir(workspace)
            .is_subagent(true)
            .use_builtin_agent(agent_type)
            .injection_receiver(inject_rx)
            .native_vision_supported(self.native_vision_supported.unwrap_or(false))
            .provider_catalog(self.provider_catalog.clone())
            // Give the child its model's REAL context window (read from the
            // models.dev catalog when it runs a different model; the parent's
            // otherwise). Fixes the 32k default that produced a bogus "context near
            // full" at ~29k and stopped subagents far too early.
            .context_window_tokens(self.resolve_child_context_window(
                profile_name
                    .and_then(|pn| self.user_profiles.get(pn))
                    .and_then(|p| p.provider.as_deref()),
            ));
        if let Some(gen) = profile_gen_override {
            builder = builder.profile_generation_override(gen);
        }
        let child = builder.build(child_tx);

        let mut child = match child {
            Ok(c) => c,
            Err(e) => return format!("sub_agent: failed to build agent: {e}"),
        };

        let _ = self
            .event_tx
            .send(AgentMessage::SwarmMemberAdded {
                session_id: session_id.clone(),
                agent_type: agent_type.to_string(),
                objective: task.clone(),
            })
            .await;

        if mode == "async" {
            {
                let mut running = self.running_subagents.lock().unwrap();
                running.insert(session_id.clone(), inject_tx);
            }
            let sid = session_id.clone();
            let bridge_tx = self.swarm_events_tx.clone();
            let monitor = async move {
                let mut last_msg = String::new();
                while let Some(msg) = child_rx.recv().await {
                    if let Some(tx) = &bridge_tx {
                        let _ = tx.send((sid.clone(), msg.clone()));
                    }
                    if let Some(err) = fold_subagent_result(&mut last_msg, &msg) {
                        last_msg = err;
                        break;
                    }
                }
                {
                    let mut running = running_ref.lock().unwrap();
                    running.remove(&sid);
                }
                if let Some(tx) = parent_tx {
                    let notification = format!(
                        "[subagent {} completed]\n{}",
                        sid,
                        if last_msg.is_empty() {
                            "(no output)"
                        } else {
                            &last_msg
                        }
                    );
                    let _ = tx.send(notification);
                }
            };
            let _ = tokio::task::spawn(monitor);
            // Agent is !Send so we run it on a blocking thread with block_on
            let _ = tokio::task::spawn_blocking(move || {
                let _ = tokio::runtime::Handle::current()
                    .block_on(child.run_autonomous_loop(user_message));
            });
            format!("{{\"session_id\": \"{}\"}}", session_id)
        } else {
            // Blocking: start child on blocking thread, collect messages concurrently
            let _ = inject_tx;
            let runner = tokio::task::spawn_blocking(move || {
                let _ = tokio::runtime::Handle::current()
                    .block_on(child.run_autonomous_loop(user_message));
            });
            let mut last_msg = String::new();
            let bridge_tx = self.swarm_events_tx.clone();
            while let Some(msg) = child_rx.recv().await {
                if let Some(tx) = &bridge_tx {
                    let _ = tx.send((session_id.clone(), msg.clone()));
                }
                if let Some(err) = fold_subagent_result(&mut last_msg, &msg) {
                    last_msg = err;
                    break;
                }
            }
            let _ = runner.await;
            if last_msg.trim().is_empty() {
                last_msg = "(sub-agent completed with no output)".to_string();
            }
            last_msg
        }
    }

    async fn handle_subagent_inject(&self, args: &serde_json::Value) -> String {
        let session_id = match args.get("session_id").and_then(|v| v.as_str()) {
            Some(id) => id.to_string(),
            None => return "sub_agent_inject: missing session_id".to_string(),
        };
        let message = match args.get("message").and_then(|v| v.as_str()) {
            Some(m) => m.to_string(),
            None => return "sub_agent_inject: missing message".to_string(),
        };

        let tx = {
            let running = self.running_subagents.lock().unwrap();
            running.get(&session_id).cloned()
        };

        match tx {
            Some(tx) => match tx.send(message) {
                Ok(_) => format!("Message queued for subagent {session_id}"),
                Err(_) => format!("sub_agent_inject: subagent {session_id} is no longer running"),
            },
            None => format!("sub_agent_inject: no running async subagent with id {session_id}"),
        }
    }

    // -------------------------------------------------------------------------
    // OracleCall — local model consults a cloud oracle when stuck
    // -------------------------------------------------------------------------

    async fn handle_oracle_call(&mut self, args: &serde_json::Value, tool_id: &str) -> String {
        let stuck_on = args
            .get("stuck_on")
            .and_then(|v| v.as_str())
            .unwrap_or("(not specified)");
        let question = args
            .get("question")
            .and_then(|v| v.as_str())
            .unwrap_or("(not specified)");
        let context_summary = args
            .get("context_summary")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let relevant_files: Vec<String> = args
            .get("relevant_files")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default();

        let oracle = match &self.oracle_provider {
            Some(p) => Arc::clone(p),
            None => {
                return "oracle_call: no oracle provider configured. Add an 'oracle_provider' key to [backend] in your blazer-server.toml pointing to a cloud provider (e.g. anthropic, openai).".to_string();
            }
        };

        // Read relevant file contents (truncated to avoid burning oracle tokens)
        let mut file_section = String::new();
        for path in &relevant_files {
            match tokio::fs::read_to_string(path).await {
                Ok(content) => {
                    let truncated = if content.len() > 6000 {
                        format!(
                            "{}…[truncated at 6000 chars]",
                            crate::char_safe_prefix(&content, 6000)
                        )
                    } else {
                        content
                    };
                    file_section.push_str(&format!("\n\n### {}\n```\n{}\n```", path, truncated));
                }
                Err(_) => {
                    file_section.push_str(&format!("\n\n### {} (could not read)", path));
                }
            }
        }

        let lsp_section = {
            let diags_json = args.get("lsp_diagnostics").and_then(|v| v.as_array());
            match diags_json {
                Some(arr) if !arr.is_empty() => {
                    let diags: Vec<crate::lsp::Diagnostic> = arr
                        .iter()
                        .filter_map(|d| {
                            Some(crate::lsp::Diagnostic {
                                file: d
                                    .get("file")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("")
                                    .to_string(),
                                line: d.get("line").and_then(|v| v.as_u64()).unwrap_or(0) as u32,
                                col: d.get("col").and_then(|v| v.as_u64()).unwrap_or(0) as u32,
                                code: d.get("code").and_then(|v| v.as_str()).map(str::to_string),
                                message: d
                                    .get("message")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("")
                                    .to_string(),
                                surrounding_lines: d
                                    .get("surrounding_lines")
                                    .and_then(|v| v.as_array())
                                    .map(|a| {
                                        a.iter()
                                            .filter_map(|s| s.as_str().map(str::to_string))
                                            .collect()
                                    })
                                    .unwrap_or_default(),
                                related: d
                                    .get("related")
                                    .and_then(|v| v.as_array())
                                    .map(|a| {
                                        a.iter()
                                            .filter_map(|s| s.as_str().map(str::to_string))
                                            .collect()
                                    })
                                    .unwrap_or_default(),
                            })
                        })
                        .collect();
                    format!(
                        "\n\n{}",
                        crate::lsp::format_lsp_diagnostics_for_oracle(&diags)
                    )
                }
                _ => String::new(),
            }
        };

        let oracle_prompt = format!(
            "A local coding agent is stuck and needs your guidance. Please provide clear, actionable advice.\n\n## What the agent is stuck on\n{}\n\n## Context / what was already tried\n{}\n\n## Specific question\n{}{}{}",
            stuck_on,
            if context_summary.is_empty() { "(none provided)" } else { context_summary },
            question,
            lsp_section,
            if file_section.is_empty() { String::new() } else { format!("\n\n## Relevant files{}", file_section) }
        );

        let _ = self
            .event_tx
            .send(AgentMessage::ToolProgress {
                tool_id: tool_id.to_string(),
                percent: 0,
                message: "Consulting oracle...".into(),
            })
            .await;

        let input = blazer_common::llm::ChatInput {
            system: concat!(
                "You are a senior software architect being consulted by a local AI coding agent that is stuck.\n",
                "Provide clear, specific, and actionable guidance.\n",
                "Focus on the root cause and the most direct path to resolution.\n",
                "Explain the key insight or approach rather than writing full implementations.\n",
                "Be concise but complete — the agent needs to understand WHY, not just WHAT."
            ).to_string(),
            messages: vec![blazer_common::llm::ChatMessage::text("user", &oracle_prompt)],
            ..Default::default()
        };

        let mut rx = oracle.stream_completion(input, self.cancel.clone());
        let mut oracle_response = String::new();
        while let Some(event) = rx.recv().await {
            match event {
                blazer_common::llm::StreamEvent::Token { content } => {
                    oracle_response.push_str(&content)
                }
                blazer_common::llm::StreamEvent::Done { .. } => break,
                blazer_common::llm::StreamEvent::Error { message } => {
                    return format!("oracle_call error: {}", message);
                }
            }
        }

        self.oracle_call_count += 1;
        self.oracle_used_this_turn = true;

        let threshold = self.config.oracle_escalation_threshold;
        if threshold > 0 && self.oracle_call_count >= threshold {
            let escalation = self.generate_escalation_prompt(
                stuck_on,
                question,
                context_summary,
                &oracle_response,
            );
            return format!(
                "{}\n\n---\n\n⚠️ **Oracle escalation threshold reached** ({}/{} consultations without resolution).\n\nHere is a ready-to-paste prompt for Claude Code, GitHub Copilot, or another capable agent:\n\n```\n{}\n```\n\nPlease share this with a capable external model or review the problem yourself.",
                oracle_response,
                self.oracle_call_count,
                threshold,
                escalation
            );
        }

        oracle_response
    }

    // -------------------------------------------------------------------------
    // Swarm tools
    // -------------------------------------------------------------------------

    async fn handle_switch_mode(&mut self, args: &serde_json::Value) -> String {
        let mode = args.get("mode").and_then(|v| v.as_str()).unwrap_or("swarm");
        let reason = args
            .get("reason")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();

        match mode {
            "swarm" => {
                self.permission_mode = PermissionMode::Swarm;
                let coordinator_id = self.session.session_id().to_string();
                self.swarm_context = Some(crate::swarm::SwarmContext {
                    coordinator_session_id: coordinator_id.clone(),
                    members: Vec::new(),
                });
                self.pending_system_reminders.push(
                    concat!(
                        "## Swarm Mode Active\n\n",
                        "You are now the swarm coordinator. Your responsibilities:\n",
                        "- Decompose the task into independent sub-tasks. Prefer parallel execution.\n",
                        "- Use swarm_spawn to propose each sub-agent (user approves each individually).\n",
                        "- Monitor progress via swarm_message notifications. Curate updates for the user.\n",
                        "- Sub-agents communicate peer-to-peer via swarm_message. You receive all notifications.\n",
                        "- If a sub-agent is blocked, use sub_agent_inject to redirect or inform the user.\n",
                        "- When all sub-agents complete, synthesise findings into a single coherent summary.\n",
                        "- Track progress explicitly: list pending / running / done agents in each response.\n\n",
                        "Sub-agents work in technical mode (English, terse). Translate their output for the user.\n",
                        "You are the only agent that talks to the user directly."
                    )
                    .to_string(),
                );
                let _ = self
                    .event_tx
                    .send(AgentMessage::SwarmModeActivated {
                        coordinator_session_id: coordinator_id,
                    })
                    .await;
                format!("{{\"mode\": \"swarm\", \"reason\": \"{}\"}}", reason)
            }
            "plan" => {
                self.permission_mode = PermissionMode::Plan;
                format!("{{\"mode\": \"plan\"}}")
            }
            "accept_edits" => {
                self.permission_mode = PermissionMode::AcceptEdits;
                format!("{{\"mode\": \"accept_edits\"}}")
            }
            other => {
                format!("switch_mode: unknown mode '{}'", other)
            }
        }
    }

    async fn handle_swarm_message(&self, args: &serde_json::Value) -> String {
        let target_id = match args.get("target_session_id").and_then(|v| v.as_str()) {
            Some(id) => id.to_string(),
            None => return "swarm_message: missing target_session_id".into(),
        };
        let message = args
            .get("message")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let description = args
            .get("description")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();

        {
            let running = self.running_subagents.lock().unwrap();
            if let Some(tx) = running.get(&target_id) {
                if tx.send(message).is_err() {
                    return format!("swarm_message: agent {target_id} channel closed");
                }
            } else {
                return format!("swarm_message: no running swarm agent with id {target_id}");
            }
        }

        let sender_id = self.session.session_id().to_string();
        if let Some(ref tx) = self.parent_injection_tx {
            let notification = format!(
                "[swarm_message: {} \u{2192} {}]\n{}",
                &sender_id[..sender_id.len().min(8)],
                &target_id[..target_id.len().min(8)],
                description
            );
            let _ = tx.send(notification);
        }

        "Message delivered".into()
    }

    async fn handle_swarm_spawn(&mut self, args: &serde_json::Value) -> String {
        let objective = match args.get("objective").and_then(|v| v.as_str()) {
            Some(o) => o.to_string(),
            None => return "swarm_spawn: missing objective".into(),
        };
        let workspace_str = match args.get("workspace").and_then(|v| v.as_str()) {
            Some(w) => w.to_string(),
            None => return "swarm_spawn: missing workspace".into(),
        };

        let profile_name = args.get("profile").and_then(|v| v.as_str());
        let (agent_type_str, child_provider, profile_gen_override): (
            String,
            Arc<dyn LlmProvider>,
            Option<GenerationConfig>,
        ) = if let Some(pname) = profile_name {
            match self.user_profiles.get(pname) {
                None => return format!("swarm_spawn: unknown profile '{pname}'"),
                Some(profile) => {
                    let provider = match &profile.provider {
                        Some(pid) => match self.provider_catalog.get(pid) {
                            Some(cfg) => blazer_common::llm::create_provider(cfg.clone()),
                            None => {
                                return format!(
                                    "swarm_spawn: provider '{pid}' not found for profile '{pname}'"
                                )
                            }
                        },
                        None => Arc::clone(&self.main_provider),
                    };
                    (
                        profile.base.clone(),
                        provider,
                        Some(profile.generation.clone()),
                    )
                }
            }
        } else {
            let t = args
                .get("agent_type")
                .and_then(|v| v.as_str())
                .unwrap_or("execute")
                .to_string();
            (t, Arc::clone(&self.main_provider), None)
        };
        let agent_type = agent_type_str.as_str();

        let session_id = uuid::Uuid::new_v4().to_string();
        let workspace = std::path::PathBuf::from(&workspace_str);

        let subagent_dir = crate::session::blazer_dir()
            .join("sessions")
            .join("subagent");
        if let Err(e) = tokio::fs::create_dir_all(&subagent_dir).await {
            return format!("swarm_spawn: could not create session dir: {e}");
        }

        let (child_tx, mut child_rx) = tokio::sync::mpsc::channel::<AgentMessage>(64);
        let (inject_tx, inject_rx) = tokio::sync::mpsc::unbounded_channel::<String>();

        let mut builder = AgentBuilder::new()
            .main_provider(child_provider)
            .session_store_dir(subagent_dir)
            .session_id(session_id.clone())
            .workspace_dir(workspace.clone())
            .is_subagent(true)
            .use_builtin_agent(agent_type)
            .injection_receiver(inject_rx)
            .native_vision_supported(self.native_vision_supported.unwrap_or(false))
            .provider_catalog(self.provider_catalog.clone())
            // Give the child its model's REAL context window (read from the
            // models.dev catalog when it runs a different model; the parent's
            // otherwise). Fixes the 32k default that produced a bogus "context near
            // full" at ~29k and stopped subagents far too early.
            .context_window_tokens(self.resolve_child_context_window(
                profile_name
                    .and_then(|pn| self.user_profiles.get(pn))
                    .and_then(|p| p.provider.as_deref()),
            ));
        if let Some(gen) = profile_gen_override {
            builder = builder.profile_generation_override(gen);
        }
        let mut child = match builder.build(child_tx) {
            Ok(c) => c,
            Err(e) => return format!("swarm_spawn: failed to build agent: {e}"),
        };

        {
            let mut running = self.running_subagents.lock().unwrap();
            running.insert(session_id.clone(), inject_tx);
        }

        if let Some(ref mut ctx) = self.swarm_context {
            ctx.members.push(crate::swarm::SwarmMember {
                session_id: session_id.clone(),
                agent_type: agent_type.to_string(),
                workspace: workspace.clone(),
                objective: objective.clone(),
                status: crate::swarm::SwarmMemberStatus::Running,
            });
        }

        let _ = self
            .event_tx
            .send(AgentMessage::SwarmMemberAdded {
                session_id: session_id.clone(),
                agent_type: agent_type.to_string(),
                objective: objective.clone(),
            })
            .await;

        if let Some(swarm_tx) = self.swarm_events_tx.clone() {
            let sid = session_id.clone();
            let running_ref = Arc::clone(&self.running_subagents);
            let parent_tx = self.parent_injection_tx.clone();
            tokio::spawn(async move {
                let mut result = String::new();
                while let Some(msg) = child_rx.recv().await {
                    // Accumulate the member's final answer for the parent, then
                    // forward the event to the swarm bridge (TUI). Fold first —
                    // the send moves `msg`.
                    let _ = fold_subagent_result(&mut result, &msg);
                    let _ = swarm_tx.send((sid.clone(), msg));
                }
                running_ref.lock().unwrap().remove(&sid);
                if let Some(tx) = parent_tx {
                    let body = if result.trim().is_empty() {
                        "(no output)".to_string()
                    } else {
                        result
                    };
                    let _ = tx.send(format!("[swarm member {} completed]\n{}", sid, body));
                }
            });
        }

        let obj = objective.clone();
        let _ = tokio::task::spawn_blocking(move || {
            let _ = tokio::runtime::Handle::current().block_on(child.run_autonomous_loop(obj));
        });

        format!("{{\"session_id\": \"{}\"}}", session_id)
    }

    fn generate_escalation_prompt(
        &self,
        stuck_on: &str,
        question: &str,
        context_summary: &str,
        oracle_response: &str,
    ) -> String {
        let history_snippet = self
            .history
            .iter()
            .rev()
            .take(6)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .map(|m| {
                let snippet = if m.content.len() > 400 {
                    format!("{}…", crate::char_safe_prefix(&m.content, 400))
                } else {
                    m.content.clone()
                };
                format!("[{}]: {}", m.role.to_uppercase(), snippet)
            })
            .collect::<Vec<_>>()
            .join("\n\n");

        format!(
            "I'm working on a coding problem where my AI assistant has gotten stuck after several attempts, including consulting an oracle model.\n\n## Problem\n{}\n\n## Specific question\n{}\n\n## Context / what was tried\n{}\n\n## What the oracle suggested (did not fully resolve)\n{}\n\n## Recent conversation context\n{}\n\nPlease help me find a definitive solution. I need a concrete, working approach.",
            stuck_on,
            question,
            if context_summary.is_empty() { "(not provided)" } else { context_summary },
            oracle_response,
            history_snippet
        )
    }

    pub async fn handle_todo_update(&mut self, args: serde_json::Value) -> anyhow::Result<String> {
        let tool_type = match args.get("action").and_then(|value| value.as_str()) {
            Some("add") => ToolType::TodoCreate,
            Some("update_status") | Some("edit") => ToolType::TodoEdit,
            Some("replace_all") => ToolType::TodoRead,
            Some(other) => {
                return Err(anyhow::anyhow!("Invalid TodoList action: {}", other));
            }
            None => ToolType::TodoRead,
        };

        if matches!(tool_type, ToolType::TodoRead)
            && args.get("action").and_then(|value| value.as_str()) == Some("replace_all")
        {
            let items = args
                .get("items")
                .and_then(|value| value.as_array())
                .cloned()
                .unwrap_or_default();
            let mut list = TodoList::new();
            for item in items {
                let title = item
                    .get("title")
                    .and_then(|value| value.as_str())
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .unwrap_or("Task");
                let priority = item
                    .get("priority")
                    .and_then(|value| value.as_str())
                    .and_then(TodoPriority::from_str_loose)
                    .unwrap_or(TodoPriority::Medium);
                let status = item
                    .get("status")
                    .and_then(|value| value.as_str())
                    .and_then(TodoStatus::from_str_loose)
                    .unwrap_or(TodoStatus::Pending);
                let id = list.create(title.to_string(), priority).id;
                let _ = list.edit(id, None, None, Some(status));
            }
            self.todo_list = list;
            self.persist_todos()?;
            return Ok(self.render_todo_tool_output("Replaced todo list."));
        }

        self.execute_todo_tool(tool_type, &args)
    }

    /// Returns true if any hook requested a forced new turn.
    async fn capture_post_model_turn_reminders(&mut self) -> bool {
        let session_id_str = self
            .session
            .path()
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_string();
        let mut force_new_turn = false;
        for hook in &self.hooks {
            // Hooks may do blocking I/O (LSP stdio). block_in_place lets Tokio move
            // other tasks to different threads while this thread blocks.
            if let Ok(result) =
                tokio::task::block_in_place(|| hook.post_model_turn(&session_id_str))
            {
                if result.force_new_turn {
                    force_new_turn = true;
                }
                if let Some(reminder) = result
                    .system_reminder
                    .map(|value| value.trim().to_string())
                    .filter(|value| !value.is_empty())
                {
                    self.pending_system_reminders.push(reminder);
                }
            }
        }
        force_new_turn
    }
}

impl Agent {
    fn resolve_mcp_call(
        &self,
        raw_arguments: &serde_json::Value,
    ) -> Result<ResolvedMcpCall, String> {
        let top = parse_json_string_value(raw_arguments);
        let top_has_transport_fields = string_field(&top, &["server_name", "serverName", "server"])
            .is_some()
            || tool_name_field(&top).is_some();

        let mut server_name = string_field(&top, &["server_name", "serverName", "server"]);
        let mut tool_name = tool_name_field(&top);

        if let Some(tool) = tool_name.as_deref() {
            let (server_from_tool, normalized_tool) = split_mcp_tool_reference(tool);
            if server_name.is_none() {
                server_name = server_from_tool;
            }
            tool_name = (!normalized_tool.is_empty()).then_some(normalized_tool);
        }

        let nested = top
            .get("arguments")
            .or_else(|| top.get("args"))
            .map(parse_json_string_value);

        if let Some(nested_value) = nested.as_ref() {
            if server_name.is_none() {
                server_name = string_field(nested_value, &["server_name", "serverName", "server"]);
            }
            if tool_name.is_none() {
                tool_name = tool_name_field(nested_value);
                if let Some(tool) = tool_name.as_deref() {
                    let (server_from_tool, normalized_tool) = split_mcp_tool_reference(tool);
                    if server_name.is_none() {
                        server_name = server_from_tool;
                    }
                    tool_name = (!normalized_tool.is_empty()).then_some(normalized_tool);
                }
            }
        }

        let Some(tool_name) = tool_name else {
            return Err(
                "Native tool call is missing tool_name. Use mcp_call with server_name and tool_name."
                    .to_string(),
            );
        };

        if server_name.is_none() {
            let matching_servers = self
                .mcp_tools
                .iter()
                .filter(|entry| entry.tool_name == tool_name)
                .map(|entry| entry.server_name.as_str())
                .collect::<std::collections::HashSet<_>>();
            if matching_servers.len() == 1 {
                server_name = matching_servers
                    .iter()
                    .next()
                    .map(|server| (*server).to_string());
            }
        }

        if server_name.is_none() {
            let servers = self
                .mcp_tools
                .iter()
                .map(|entry| entry.server_name.as_str())
                .collect::<std::collections::HashSet<_>>();
            if servers.len() == 1 {
                server_name = servers.iter().next().map(|server| (*server).to_string());
            }
        }

        let Some(server_name) = server_name else {
            return Err(format!(
                "Native tool call '{}' is missing server_name. Use mcp_call(server_name, tool_name, arguments).",
                tool_name
            ));
        };

        let nested_contains_transport = nested
            .as_ref()
            .and_then(|value| value.as_object())
            .map(|object| {
                object.contains_key("server_name")
                    || object.contains_key("serverName")
                    || object.contains_key("server")
                    || object.contains_key("tool_name")
                    || object.contains_key("toolName")
                    || object.contains_key("tool")
                    || (!top_has_transport_fields && object.contains_key("name"))
            })
            .unwrap_or(false);

        let nested_tool_args = if nested_contains_transport {
            nested.as_ref().and_then(|value| {
                value
                    .get("arguments")
                    .or_else(|| value.get("args"))
                    .cloned()
            })
        } else {
            nested.clone()
        };
        let argument_source = if nested_contains_transport {
            nested.as_ref().unwrap_or(&top)
        } else {
            &top
        };

        Ok(ResolvedMcpCall {
            server_name,
            tool_name,
            arguments: mcp_arguments_without_transport_fields(argument_source, nested_tool_args),
        })
    }

    fn todo_snapshot(&self) -> Option<String> {
        if self.todo_list.is_empty() {
            return None;
        }

        Some(self.todo_list.summary_for_compaction())
    }

    fn history_message_tokens(message: &ChatMessage) -> usize {
        4 + estimate_tokens(&message.role) + estimate_tokens(&message.content)
    }

    fn rolling_summary_message(omitted: &[ChatMessage]) -> Option<ChatMessage> {
        if omitted.is_empty() {
            return None;
        }

        let mut lines = vec![format!(
            "[Rolling context summary: {} earlier messages compressed in-place]",
            omitted.len()
        )];

        for message in omitted.iter().rev().take(6).rev() {
            let compact = message
                .content
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            if compact.is_empty() {
                continue;
            }
            let snippet = if compact.chars().count() > 180 {
                format!("{}…", compact.chars().take(180).collect::<String>())
            } else {
                compact
            };
            let role = if message.role == "assistant" {
                "assistant"
            } else {
                "user"
            };
            lines.push(format!("- {}: {}", role, snippet));
        }

        Some(ChatMessage::text("user", lines.join("\n")))
    }

    fn windowed_history(&self) -> Vec<ChatMessage> {
        if self.history.is_empty() {
            return Vec::new();
        }

        let threshold = self.compaction_config.trigger_threshold();
        let total_tokens = estimate_conversation_tokens(
            &self
                .history
                .iter()
                .map(|message| (message.role.clone(), message.content.clone()))
                .collect::<Vec<_>>(),
        );

        if total_tokens <= threshold {
            return self.history.clone();
        }

        let keep_recent = self
            .compaction_config
            .keep_recent_messages
            .max(4)
            .min(self.history.len());
        let recent_start = self.history.len().saturating_sub(keep_recent);
        let mut included = vec![false; self.history.len()];
        let mut selected_tokens = 0usize;

        for index in recent_start..self.history.len() {
            included[index] = true;
            selected_tokens += Self::history_message_tokens(&self.history[index]);
        }

        for index in (0..recent_start).rev() {
            let tokens = Self::history_message_tokens(&self.history[index]);
            if selected_tokens + tokens > threshold {
                continue;
            }
            included[index] = true;
            selected_tokens += tokens;
        }

        let omitted = self
            .history
            .iter()
            .enumerate()
            .filter_map(|(index, message)| (!included[index]).then_some(message.clone()))
            .collect::<Vec<_>>();

        let mut windowed = Vec::new();
        if let Some(summary) = Self::rolling_summary_message(&omitted) {
            windowed.push(summary);
        }

        for (index, message) in self.history.iter().enumerate() {
            if included[index] {
                windowed.push(message.clone());
            }
        }

        // Ensure the history never starts with an assistant message (invalid for LLM APIs).
        // If the first message is assistant, prepend a synthetic user context message.
        if let Some(first) = windowed.first() {
            if first.role == "assistant" {
                windowed.insert(
                    0,
                    ChatMessage::text("user", "[Context from prior conversation]"),
                );
            }
        }

        windowed
    }
}

#[cfg(test)]
mod lsp_force_turn_tests {
    use super::*;
    use crate::hooks::{AgentHook, HookPostModelTurnResult, HookPreToolUseResult, HookToolContext};

    struct ForceNewTurnHook;
    impl AgentHook for ForceNewTurnHook {
        fn name(&self) -> &str {
            "force_test"
        }
        fn post_model_turn(&self, _: &str) -> anyhow::Result<HookPostModelTurnResult> {
            Ok(HookPostModelTurnResult {
                system_reminder: Some("forced reminder".into()),
                force_new_turn: true,
            })
        }
    }

    #[test]
    fn force_new_turn_result_is_true() {
        let hook = ForceNewTurnHook;
        let result = hook.post_model_turn("test-session").unwrap();
        assert!(result.force_new_turn);
        assert_eq!(result.system_reminder.unwrap(), "forced reminder");
    }

    #[test]
    fn oracle_prompt_includes_lsp_section_when_provided() {
        use crate::lsp::format_lsp_diagnostics_for_oracle;
        use crate::lsp::Diagnostic;
        let diags = vec![Diagnostic {
            file: "src/main.rs".into(),
            line: 42,
            col: 1,
            code: Some("E0308".into()),
            message: "type mismatch".into(),
            surrounding_lines: vec!["42: let x = foo();".into()],
            related: vec![],
        }];
        let section = format_lsp_diagnostics_for_oracle(&diags);
        assert!(section.contains("E0308"));
        assert!(section.contains("type mismatch"));
    }
}

#[cfg(test)]
mod subagent_result_tests {
    use super::*;

    #[test]
    fn accumulates_chunks_instead_of_keeping_last_token() {
        let msgs = [
            AgentMessage::ResponseChunk("The files are: ".into()),
            AgentMessage::ResponseChunk("a.txt, b.txt".into()),
            AgentMessage::ResponseChunk(".".into()),
        ];
        let mut acc = String::new();
        for m in &msgs {
            assert!(fold_subagent_result(&mut acc, m).is_none());
        }
        // The old bug returned just "."; now we get the full answer.
        assert_eq!(acc, "The files are: a.txt, b.txt.");
    }

    #[test]
    fn resets_after_tool_to_keep_final_answer() {
        let msgs = [
            AgentMessage::ResponseChunk("Let me list the dir.".into()),
            AgentMessage::ToolRequest {
                tool_id: "1".into(),
                tool_name: "list_dir".into(),
                args: serde_json::json!({}),
                requires_approval: false,
                risk_warning: None,
            },
            AgentMessage::ResponseChunk("Found 2 files: a.txt, b.txt.".into()),
        ];
        let mut acc = String::new();
        for m in &msgs {
            fold_subagent_result(&mut acc, m);
        }
        assert_eq!(acc, "Found 2 files: a.txt, b.txt.");
    }

    #[test]
    fn error_signals_stop() {
        let mut acc = String::new();
        let r = fold_subagent_result(
            &mut acc,
            &AgentMessage::Error {
                message: "boom".into(),
            },
        );
        assert_eq!(r, Some("sub_agent error: boom".to_string()));
    }

    #[test]
    fn parses_async_completion_injection() {
        let parsed = parse_agent_completion_injection(
            "[subagent 123e4567 completed]\nHere is the report.\nLine 2.",
        )
        .unwrap();
        assert_eq!(parsed.tool_name, "sub_agent_result");
        assert_eq!(parsed.session_id, "123e4567");
        assert_eq!(parsed.output, "Here is the report.\nLine 2.");
    }

    #[test]
    fn parses_swarm_member_completion_injection() {
        let parsed = parse_agent_completion_injection(
            "[swarm member abc12345 completed]\nInventory complete.",
        )
        .unwrap();
        assert_eq!(parsed.tool_name, "swarm_member_result");
        assert_eq!(parsed.description, "Swarm member completed");
        assert_eq!(parsed.session_id, "abc12345");
        assert_eq!(parsed.output, "Inventory complete.");
    }

    #[test]
    fn parses_swarm_message_injection() {
        let parsed = parse_swarm_message_injection(
            "[swarm_message: abc12345 \u{2192} def67890]\nSchema handed off.",
        )
        .unwrap();
        assert_eq!(parsed.0, "abc12345");
        assert_eq!(parsed.1, "def67890");
        assert_eq!(parsed.2, "Schema handed off.");
    }
}
