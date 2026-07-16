use super::skill_reflection::{
    run_skill_reflection, skill_reflection_should_run, SkillReflectionInput,
};
use super::*;

impl Agent {
    pub(crate) async fn run_loop_from_history(&mut self, user_input: &str) -> anyhow::Result<()> {
        let loop_started = std::time::Instant::now();
        let max_iter = self.config.max_iterations;
        let mut total_output_tokens: usize = 0;
        let mut total_input_tokens: usize = 0;
        let mut total_duration_ms: u64 = 0;
        let mut last_call_input_tokens: u64 = 0;
        let mut last_call_output_tokens: u64 = 0;
        let mut last_finish_reason: Option<String> = None;
        let mut thinking_only_retries: usize = 0;
        let mut overflow_retries: u32 = 0;

        // Reset per-turn skills tracking
        self.skills_used_this_turn.clear();
        self.oracle_used_this_turn = false;
        self.workspace_exec_used_this_turn = false;

        // Outer loop lets us auto-continue past the per-batch iteration cap as
        // long as context budget remains, instead of hard-stopping mid-plan.
        loop {
            'turn: for _iter in 0..max_iter {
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

                // User reminders (Ctrl+Enter / !reminder / RuntimeContext) are injected as a
                // strong USER-role message wrapped in <system_reminder>, NOT appended to the
                // system prompt. A mid-turn system-prompt append was one-shot and too easy for
                // local models (ornith) to ignore; a user message the model must read is
                // reliable. It is pushed to model history ONLY — no UI event, no SessionEntry —
                // so the user's transcript stays clean (same display-decouple as attachments).
                let user_reminders = std::mem::take(&mut self.pending_system_reminders);
                if !user_reminders.is_empty() {
                    tracing::info!(
                        target: "blazer::reminders",
                        count = user_reminders.len(),
                        "injecting user reminders as a <system_reminder> user message"
                    );
                    let mut block = String::from("<system_reminder>\n");
                    for rem in &user_reminders {
                        block.push_str(rem);
                        block.push('\n');
                    }
                    block.push_str("</system_reminder>");
                    self.history.push(ChatMessage::text("user", &block));
                }

                // Run pre-turn hooks (LSP/workspace notices) — these stay system-level.
                let mut hook_reminders: Vec<String> = Vec::new();
                let ws_dir = self.workspace_dir.as_deref();
                for hook in &self.hooks {
                    if let Ok(Some(rem)) = hook.pre_turn(ws_dir) {
                        hook_reminders.push(rem);
                    }
                }

                // 2. Build ChatInput
                let mut system = self.combined_system_prompt();
                if !hook_reminders.is_empty() {
                    system.push_str("\n\n<system_reminders>\n");
                    for rem in hook_reminders {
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
                            finish_reason,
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
                                // Snap the compaction accumulator to the provider's
                                // real prompt-token count (OpenCode parity): the
                                // trigger now decides on ground truth, not the
                                // undercounting estimate.
                                self.cached_context_token_estimate =
                                    crate::compaction::reconcile_context_estimate(
                                        tokens_evaluated as usize,
                                        self.cached_context_token_estimate,
                                    );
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
                            last_finish_reason = finish_reason;
                            // NOTE: do NOT send ResponseComplete here — the loop may continue
                            // with more tool calls. ResponseComplete is sent only when the
                            // entire agent loop finishes (below).
                            break;
                        }
                        StreamEvent::Error { message } => {
                            let kind = blazer_common::provider_error::classify(None, &message);
                            if crate::agent::should_compact_and_retry(
                                kind,
                                overflow_retries,
                                self.history.len(),
                                self.compaction_config.keep_recent_messages,
                            ) {
                                overflow_retries += 1;
                                self.host_rx = host_rx;
                                if self.force_compaction().await.unwrap_or(false) {
                                    continue 'turn;
                                }
                                // Nothing compacted — fall through to a hard error.
                                let _ = self
                                    .event_tx
                                    .send(AgentMessage::Error {
                                        message: message.clone(),
                                    })
                                    .await;
                                let _ = self.set_state(AgentState::Error { message }).await;
                                return Ok(());
                            }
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
                    // Clear any active goal on cancel (Esc stops the Goal Mode loop).
                    self.clear_active_goal();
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
                            finish_reason: last_finish_reason.clone(),
                        })
                        .await;
                    let _ = self.set_state(AgentState::Idle).await;
                    return Ok(());
                }

                let tool_calls = parse_tool_calls(&full_response, &self.prompt_tools);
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

                    if let Some(goal) = self.active_goal.clone() {
                        let workspace_dir = self
                            .workspace_dir
                            .clone()
                            .unwrap_or_else(|| std::env::current_dir().unwrap_or_default());
                        let result = super::goal::check_goal_completion(
                            &goal,
                            &workspace_dir,
                            self.oracle_provider.as_ref(),
                            &visible_response,
                            self.cancel.clone(),
                        )
                        .await;
                        if !result.passed {
                            let feedback = format!(
                                "[Goal check] Not yet complete:\n\n{}\n\nKeep working — this is not a new instruction from the user, it's the automated goal check.",
                                result.feedback
                            );
                            self.append_injected_message(feedback);
                            continue;
                        }
                        // Goal met — clear it so the next natural stop
                        // doesn't re-run the check against a completed goal.
                        self.active_goal = None;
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
                            finish_reason: last_finish_reason.clone(),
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

                    // TEMP DIAGNOSTIC: the agent builder's "Instrucciones" field
                    // sometimes stays empty though the model claims it set it.
                    // Log which keys actually arrived server-side + the parsed
                    // instructions length so we can tell if the parser dropped it
                    // (→ server) or the client fails to apply it (→ web). Logged
                    // at warn so it shows regardless of RUST_LOG level. Remove
                    // once the root cause is pinned.
                    if call.name == "update_agent_draft" {
                        let keys: Vec<String> = tool_request_args
                            .as_object()
                            .map(|o| o.keys().cloned().collect())
                            .unwrap_or_default();
                        let instructions_len = tool_request_args
                            .get("instructions")
                            .and_then(|v| v.as_str())
                            .map(|s| s.len());
                        // target = "blazer_server" so it shows under the log
                        // filter that's actually enabled on the deployment
                        // (blazer_core is filtered out by RUST_LOG).
                        tracing::warn!(
                            target: "blazer_server",
                            keys = ?keys,
                            instructions_len = ?instructions_len,
                            "update_agent_draft args received (diagnostic)"
                        );
                    }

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
                    } else if tool_type == ToolType::ActivateGoal {
                        self.handle_activate_goal(&call.arguments).await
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

                if self.active_goal.is_some() {
                    let workspace_dir = self
                        .workspace_dir
                        .clone()
                        .unwrap_or_else(|| std::env::current_dir().unwrap_or_default());
                    let diff = super::goal::current_git_diff(&workspace_dir).await;
                    push_signature(&mut self.recent_goal_diffs, diff);
                    // A naive substring check is enough here since this only
                    // feeds a stop condition, not a hard gate; false
                    // negatives just mean one more iteration before the
                    // loop notices — no need for structured error parsing.
                    if tool_results_block.to_lowercase().contains("error") {
                        push_signature(&mut self.recent_goal_errors, tool_results_block.clone());
                    }

                    if let Some(reason) = super::goal::is_stagnating(
                        &self.recent_toolcall_signatures,
                        &self.recent_goal_diffs,
                        &self.recent_goal_errors,
                    ) {
                        let message = format!(
                            "Goal Mode stopped: stagnation detected ({:?}). The agent appears stuck — \
                            same action/diff/error repeating without progress. Review and decide how to continue.",
                            reason
                        );
                        let _ = self
                            .event_tx
                            .send(AgentMessage::Error { message: message.clone() })
                            .await;
                        self.set_state(AgentState::Error { message }).await?;
                        return Ok(());
                    }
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
}
