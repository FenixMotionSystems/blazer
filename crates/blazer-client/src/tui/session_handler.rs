use super::*;

fn http_status_from_provider_error(message: &str) -> Option<u16> {
    let upper = message.to_ascii_uppercase();
    let tail = upper.split_once("HTTP ")?.1;
    let digits: String = tail.chars().take_while(|ch| ch.is_ascii_digit()).collect();
    (digits.len() == 3).then(|| digits.parse().ok()).flatten()
}

impl App {
    pub(crate) fn handle_session_agent_message(&mut self, session_id: &str, msg: AgentMessage) {
        let Some(session_key) = self.session_key_for_runtime_id(session_id) else {
            tracing::warn!(session_id = %session_id, "received agent event for unknown session, dropping");
            return;
        };
        let session_id = session_key.as_str();
        let is_active = self.active_session_id.as_deref() == Some(session_id);
        // Per chunk, not per turn: a streaming answer fires this for every
        // delta, which buried the useful lines in a 1 MB log. Trace level, so
        // it is still there when someone asks for it by name.
        tracing::trace!(session_id = %session_id, is_active, msg_type = agent_message_kind(&msg), "agent event received");

        // Panel-visibility activity hook (swarm panel redesign): ANY mid-turn
        // event from a sub-agent session means its turn is (back) in flight —
        // including a live-idle swarm member woken by an injection, whose first
        // event may be a ToolRequest (native FC) rather than a text chunk.
        // ResponseComplete/Error below clear the flag again. This is what makes
        // a re-woken member's panel REAPPEAR in the grid.
        if matches!(
            msg,
            AgentMessage::ThinkingChunk(_)
                | AgentMessage::ResponseChunk(_)
                | AgentMessage::ToolRequest { .. }
                | AgentMessage::ToolProgress { .. }
                | AgentMessage::ToolCompleted { .. }
                | AgentMessage::LlmCallUsage { .. }
                | AgentMessage::AskUserQuestion { .. }
                | AgentMessage::ToolCallPending { .. }
        ) {
            if let Some(s) = self.sessions.get_mut(session_id) {
                if s.is_subagent {
                    s.sub_agent_turn_active = true;
                    s.swarm_lifecycle = Some(blazer_core::AgentLifecycleStatus::Running);
                }
            }
        }

        match msg {
            // What the provider says is left. Kept on the App rather than on
            // the session: the allowance belongs to the account, so two
            // sessions on the same subscription report the same figure and the
            // newest answer is the true one.
            AgentMessage::UsageWindows(windows) => {
                // Whose windows these are: the provider the session that spent
                // them is on. Kept beside them, because the bar is describing
                // whatever session is on screen by then.
                //
                // A child's panel carries no provider of its own, and falling
                // back to the pair on screen stamped a ChatGPT child's windows
                // with the coordinator's provider: on 13-12 `5h 67%` was
                // painted beside Muse Ember on OpenRouter, from a sub-agent
                // that was talking to another account (lote 226). A child that
                // cannot say whose account it spent does not speak for the pair
                // on screen at all.
                let own_provider = self
                    .sessions
                    .get(session_id)
                    .and_then(|session| session.provider_id.clone());
                let from_a_child = self
                    .sessions
                    .get(session_id)
                    .is_some_and(|session| session.is_subagent);
                if from_a_child && own_provider.is_none() {
                    tracing::debug!(
                        session_id = %session_id,
                        "usage windows from a child with no provider of its own: not the pair on screen"
                    );
                    return;
                }
                self.usage_windows_provider =
                    own_provider.or_else(|| self.active_turn_model_pair().1);
                self.usage_windows = windows;
            }
            AgentMessage::LlmCallUsage {
                input_tokens,
                output_tokens,
                // The split rides `ResponseComplete` below: the bill sums turn
                // totals, and this per-call message only feeds the context
                // meter while tools are still running.
                ..
            } => {
                if let Some(s) = self.sessions.get_mut(session_id) {
                    if input_tokens > 0 {
                        s.last_input_tokens = input_tokens;
                        s.last_output_tokens = output_tokens;
                        // A real count replaces the post-compaction estimate.
                        s.context_counts_are_estimate = false;
                    }
                    if let Some(stream) = s.streaming_response.as_mut() {
                        stream.last_input_tokens = input_tokens;
                        stream.last_output_tokens = output_tokens;
                    }
                }
                if is_active && input_tokens > 0 {
                    self.last_input_tokens = input_tokens;
                    self.last_output_tokens = output_tokens;
                    self.context_counts_are_estimate = false;
                }
            }
            // The TUI has no canvas; the live preview is for the web.
            AgentMessage::CanvasPreview { .. } => {}
            AgentMessage::ThinkingChunk(content) => {
                // Text is landing on screen: the frame budget goes back to
                // 25 fps for as long as it keeps coming.
                self.note_stream_text();
                let should_roll = self
                    .sessions
                    .get(session_id)
                    .and_then(|s| s.streaming_response.as_ref())
                    .is_some_and(|stream| {
                        !stream.tool_results.is_empty()
                            && stream.thinking.trim().is_empty()
                            && stream.content.trim().is_empty()
                    });
                if should_roll {
                    self.seal_streaming_message(session_id, is_active);
                }
                if let Some(s) = self.sessions.get_mut(session_id) {
                    if s.streaming_response.is_none() {
                        s.streaming_response = Some(StreamingResponse::new());
                    }
                    if let Some(ref mut stream) = s.streaming_response {
                        stream.thinking.push_str(&content);
                        stream.thinking_chunks += 1;
                    }
                }
            }
            // A generation of the model starts here. Whatever is on screen is
            // the one before it and is closed first, so two generations never
            // share a message or a reasoning block. Most of the time the stream
            // is already empty (a tool request rolled it) and this does nothing.
            AgentMessage::NewGeneration {
                estimated_prompt_tokens,
                ..
            } => {
                let carries_words = self
                    .sessions
                    .get(session_id)
                    .and_then(|s| s.streaming_response.as_ref())
                    .is_some_and(|stream| {
                        !stream.content.trim().is_empty()
                            || !stream.thinking.trim().is_empty()
                            || !stream.tool_results.is_empty()
                    });
                if carries_words {
                    self.seal_streaming_message(session_id, is_active);
                    self.begin_streaming_segment();
                }
                // The loop measured what the call about to leave costs, from
                // the exact request it hands the provider: system prompt,
                // messages and the native tool schemas when they travel on the
                // wire. Until the provider's real count arrives, the header
                // shows THIS — marked «~» — instead of a prompt-and-history
                // figure that never counted the schemas (encargo 278: the bar
                // read 12k next to a real 33.3k first call). Zero means the
                // frame opens no call (a held-back reaction's text) or the
                // request carries images: keep whatever is on screen. So does a
                // count the provider already reported: every step of a turn
                // opens a generation, and the bar would jump between the real
                // figure and a guess.
                if estimated_prompt_tokens > 0 {
                    if let Some(s) = self.sessions.get_mut(session_id) {
                        if s.last_input_tokens == 0 || s.context_counts_are_estimate {
                            s.last_input_tokens = estimated_prompt_tokens;
                            s.last_output_tokens = 0;
                            s.context_counts_are_estimate = true;
                        }
                    }
                    if is_active
                        && (self.last_input_tokens == 0 || self.context_counts_are_estimate)
                    {
                        self.last_input_tokens = estimated_prompt_tokens;
                        self.last_output_tokens = 0;
                        self.context_counts_are_estimate = true;
                    }
                }
            }
            AgentMessage::ResponseChunk(content) => {
                // Same as thinking: the answer being written is what needs the
                // fast frame budget.
                self.note_stream_text();
                let should_roll = self
                    .sessions
                    .get(session_id)
                    .and_then(|s| s.streaming_response.as_ref())
                    .is_some_and(|stream| {
                        !stream.tool_results.is_empty()
                            && stream.thinking.trim().is_empty()
                            && stream.content.trim().is_empty()
                    });
                if should_roll {
                    if is_active {
                        self.finalize_streaming_message();
                    } else {
                        let stream = self
                            .sessions
                            .get_mut(session_id)
                            .and_then(|s| s.streaming_response.take());
                        if let Some(stream) = stream {
                            if let Some(s) = self.sessions.get_mut(session_id) {
                                let id = uuid::Uuid::new_v4().to_string();
                                s.collapsed_thinking.insert(id.clone());
                                for tool in &stream.tool_results {
                                    if !matches!(tool.status, ToolStatus::AwaitingApproval) {
                                        s.collapsed_tools.insert(tool.id.clone());
                                    }
                                }
                                s.messages.push(ChatMessage {
                                    id,
                                    role: MessageRole::Assistant,
                                    content: stream.content,
                                    thinking: if stream.thinking.is_empty() {
                                        None
                                    } else {
                                        Some(stream.thinking)
                                    },
                                    tools: stream.tool_results,
                                    attachments: vec![],
                                    kind: None,
                                    timestamp: chrono::Local::now().into(),
                                });
                                s.active_tool_catalog.clear();
                                s.tool_start_times.clear();
                            }
                        }
                    }
                }
                if let Some(s) = self.sessions.get_mut(session_id) {
                    if s.streaming_response.is_none() {
                        s.streaming_response = Some(StreamingResponse::new());
                    }
                    if let Some(ref mut stream) = s.streaming_response {
                        stream.content.push_str(&content);
                        stream.content_chunks += 1;
                    }
                }
            }
            AgentMessage::ToolRequest {
                tool_id,
                tool_name,
                args,
                requires_approval,
                risk_warning,
                preview,
                review_note,
            } => {
                // P11 — clear the early "preparando X…" label as soon
                // as the real ToolRequest lands. The status bar will
                // now show the actual tool name (with a running
                // spinner) instead.
                if let Some(s) = self.sessions.get_mut(session_id) {
                    if let Some(ref mut stream) = s.streaming_response {
                        stream.partial_tool = None;
                    }
                }
                if let Some(s) = self.sessions.get_mut(session_id) {
                    if s.is_subagent {
                        let verb = tool_verb(&tool_name);
                        let hint = args
                            .get("description")
                            .and_then(|v| v.as_str())
                            .or_else(|| args.get("path").and_then(|v| v.as_str()))
                            .or_else(|| args.get("command").and_then(|v| v.as_str()))
                            .unwrap_or("")
                            .lines()
                            .next()
                            .unwrap_or("")
                            .chars()
                            .take(50)
                            .collect::<String>();
                        let activity = if hint.is_empty() {
                            verb.to_string()
                        } else {
                            format!("{} {}", verb, hint)
                        };
                        // The card says WHO is doing it: three agents in the
                        // same grid all «reading session-registry.ts» told the
                        // person nothing.
                        s.current_tool_activity = Some(match s.member_title() {
                            Some(title) if !title.is_empty() => format!("{} · {}", title, activity),
                            _ => activity,
                        });
                    }
                }

                let (mode, session_approved_contains) = {
                    let s = match self.sessions.get(session_id) {
                        Some(s) => s,
                        None => return,
                    };
                    (
                        Self::normalize_mode_value(&s.mode),
                        s.session_approved.contains(&tool_name),
                    )
                };
                tracing::debug!(
                    tool = %tool_name,
                    id = %tool_id,
                    requires_approval,
                    mode = %mode,
                    "ToolRequest received"
                );
                let tt = ToolType::from_name(&tool_name).unwrap_or(ToolType::Bash);
                let is_chat_mode = matches!(mode.as_str(), "chat" | "question");
                // What the agent asks a human for in every mode — money (a
                // generation, an oracle) and the skills that steer every
                // future session — asks here too, "auto" and a remembered
                // "always allow" included. The list is the agent's own: a
                // copy here held only the generations, and skill_write ran
                // unasked in auto (2026-10-26).
                let always_asks = blazer_core::agent::always_requires_approval(&tt);
                let is_generation = matches!(tt, ToolType::GenerateImage | ToolType::GenerateVideo);
                // The person's own rules (`/permisos`): `ask` asks in every
                // mode, `allow` never asks. For bash the agent already counted
                // them (and kept critical commands asking) in `requires_approval`.
                let rule_verdict =
                    blazer_common::permission_rules::PermissionRules::load_effective(Some(
                        &Self::current_workspace_dir(),
                    ))
                    .evaluate(
                        &tt,
                        &args,
                        &blazer_common::permission_rules::RuleContext {
                            workspace_root: Some(Self::current_workspace_dir()),
                        },
                    );
                let rule_asks = matches!(
                    rule_verdict,
                    blazer_common::permission_rules::RuleVerdict::Ask(_)
                );
                let rule_allows = matches!(
                    rule_verdict,
                    blazer_common::permission_rules::RuleVerdict::Allow(_)
                );
                let needs_approval = match mode.as_str() {
                    _ if always_asks => true,
                    _ if rule_asks => true,
                    _ if matches!(tt, ToolType::Bash) => requires_approval,
                    _ if rule_allows => false,
                    "ask" => !matches!(tt, ToolType::AskUser),
                    // `auto` runs what nobody had to be asked about, and asks
                    // about what the agent held back for a person: a `High` the
                    // reviewer stopped (lote 168's card), an escalation after
                    // too many blocks, a `Critical` or a loop. Its answer used
                    // to be «nothing to ask» for every tool but `bash`, so the
                    // same destination was the person's question by `Copy-Item`
                    // and no question at all by `copy_file` — and the host
                    // approved it silently (lote 170).
                    // `auto` runs what nobody had to be asked about, and asks
                    // about what the agent held back for a person: a `High` the
                    // reviewer stopped (lote 168's card), an escalation after
                    // too many blocks, a `Critical` or a loop. Its answer used
                    // to be «nothing to ask» for every tool but `bash`, so the
                    // same destination was the person's question by `Copy-Item`
                    // and no question at all by `copy_file` — and the host
                    // approved it silently (lote 170).
                    "auto" => requires_approval && !session_approved_contains,
                    "edit" => {
                        if session_approved_contains {
                            false
                        } else {
                            // A write outside the folder is `High` in `edit`,
                            // which is a question there: honouring the agent's
                            // answer is what keeps the four file tools from
                            // being let through past it (lote 170).
                            requires_approval
                                || !matches!(
                                    tt,
                                    ToolType::ReadFile
                                        | ToolType::ListDir
                                        | ToolType::Grep
                                        | ToolType::Glob
                                        | ToolType::Search
                                        | ToolType::Lsp
                                        | ToolType::ToolSearch
                                        | ToolType::HostCapabilities
                                        | ToolType::ArtifactList
                                        | ToolType::ArtifactRead
                                        | ToolType::TodoRead
                                        | ToolType::WriteFile
                                        | ToolType::EditFile
                                        | ToolType::NotebookEdit
                                        | ToolType::MoveFile
                                        | ToolType::CopyFile
                                )
                        }
                    }
                    "plan" => !matches!(
                        tt,
                        ToolType::ReadFile
                            | ToolType::ListDir
                            | ToolType::Grep
                            | ToolType::Glob
                            | ToolType::Search
                            | ToolType::Lsp
                            | ToolType::ToolSearch
                            | ToolType::HostCapabilities
                            | ToolType::ArtifactList
                            | ToolType::ArtifactRead
                            | ToolType::TodoRead
                            | ToolType::AskUser
                    ),
                    _ if session_approved_contains => false,
                    _ if is_chat_mode => !tt.is_read_only() && requires_approval,
                    _ => requires_approval,
                };

                if needs_approval {
                    // The agent is parked until someone answers: say so to a
                    // person who is not looking (rule of 15-11).
                    let what = ["command", "path", "file_path", "url"]
                        .iter()
                        .find_map(|key| args.get(*key).and_then(|value| value.as_str()))
                        .map(|target| {
                            format!(": {}", super::desktop_notice::summary_line(target, 100))
                        })
                        .unwrap_or_default();
                    let notice = tr!(
                        self,
                        "notice-needs-permission",
                        tool = tool_name,
                        what = what
                    )
                    .into_owned();
                    self.queue_desktop_notice(
                        session_id,
                        super::desktop_notice::NoticeKind::Permission {
                            tool_name: tool_name.clone(),
                        },
                        notice,
                        true,
                        true,
                    );
                }

                let should_roll = self
                    .sessions
                    .get(session_id)
                    .and_then(|s| s.streaming_response.as_ref())
                    .is_some_and(|stream| {
                        !stream.thinking.trim().is_empty() || !stream.content.trim().is_empty()
                    });
                if should_roll {
                    if is_active {
                        self.finalize_streaming_message();
                        self.begin_streaming_segment();
                    } else {
                        let stream = self
                            .sessions
                            .get_mut(session_id)
                            .and_then(|s| s.streaming_response.take());
                        if let Some(stream) = stream {
                            if let Some(s) = self.sessions.get_mut(session_id) {
                                let id = uuid::Uuid::new_v4().to_string();
                                s.collapsed_thinking.insert(id.clone());
                                for tool in &stream.tool_results {
                                    if !matches!(tool.status, ToolStatus::AwaitingApproval) {
                                        s.collapsed_tools.insert(tool.id.clone());
                                    }
                                }
                                s.messages.push(ChatMessage {
                                    id,
                                    role: MessageRole::Assistant,
                                    content: stream.content,
                                    thinking: if stream.thinking.is_empty() {
                                        None
                                    } else {
                                        Some(stream.thinking)
                                    },
                                    tools: stream.tool_results,
                                    attachments: vec![],
                                    kind: None,
                                    timestamp: chrono::Local::now().into(),
                                });
                                s.active_tool_catalog.clear();
                                s.tool_start_times.clear();
                                s.streaming_response = Some(StreamingResponse::new());
                            }
                        }
                    }
                }

                // A paid generation is deferred out of this borrow: its card
                // is queued below, once the session borrow ends.
                let mut generation_card: Option<(String, String, serde_json::Value)> = None;
                if let Some(s) = self.sessions.get_mut(session_id) {
                    s.active_tool_catalog.insert(
                        tool_id.clone(),
                        ToolStub {
                            tool_name: tool_name.clone(),
                            args: args.clone(),
                        },
                    );
                    s.tool_start_times.insert(tool_id.clone(), Instant::now());

                    if let Some(ref mut stream) = s.streaming_response {
                        let tool =
                            Self::ensure_tool_entry(stream, &tool_id, &tool_name, args.clone());
                        tool.status = if needs_approval {
                            ToolStatus::AwaitingApproval
                        } else {
                            ToolStatus::Running {
                                percent: 0,
                                elapsed_ms: 0,
                            }
                        };
                    }

                    tracing::debug!(
                        tool = %tool_name,
                        needs_approval,
                        is_chat_mode,
                        "ToolRequest needs_approval decision"
                    );
                    if needs_approval {
                        if is_active {
                            s.scroll_offset = usize::MAX;
                        }
                        if is_generation {
                            // A paid generation never waits in the plain queue:
                            // its card is built and queued below, and the pump
                            // shows it when this session is in front and no
                            // other window is open. A call that cannot build
                            // its card is rejected there with the reason.
                            generation_card =
                                Some((tool_id.clone(), tool_name.clone(), args.clone()));
                        } else if tool_name == "swarm_spawn" || tool_name == "swarm_add" {
                            // Batch modal: parse the members array (the shared
                            // parser also maps the legacy single-member shape to
                            // a batch of one). Fall back to one spec built from
                            // the top-level fields if the args are malformed, so
                            // the user can still approve/reject instead of the
                            // approval hanging forever.
                            let specs: Vec<SwarmSpawnMemberSpec> =
                                blazer_common::tools::parse_swarm_spawn_members(&args)
                                    .map(|members| {
                                        members
                                            .into_iter()
                                            .map(|m| SwarmSpawnMemberSpec {
                                                agent_type: m
                                                    .agent_type
                                                    .unwrap_or_else(|| "execute".into()),
                                                objective: m.objective,
                                                workspace: m.workspace.unwrap_or_default(),
                                                description: m.description,
                                            })
                                            .collect()
                                    })
                                    .unwrap_or_else(|_| {
                                        vec![SwarmSpawnMemberSpec {
                                            agent_type: args
                                                .get("agent_type")
                                                .and_then(|v| v.as_str())
                                                .unwrap_or("execute")
                                                .to_string(),
                                            objective: args
                                                .get("objective")
                                                .and_then(|v| v.as_str())
                                                .unwrap_or("")
                                                .to_string(),
                                            workspace: args
                                                .get("workspace")
                                                .and_then(|v| v.as_str())
                                                .unwrap_or("")
                                                .to_string(),
                                            description: args
                                                .get("description")
                                                .and_then(|v| v.as_str())
                                                .unwrap_or("")
                                                .to_string(),
                                        }]
                                    });
                            self.modal =
                                Some(AppModal::SwarmSpawnApproval(SwarmSpawnApprovalModal::new(
                                    tool_id.clone(),
                                    session_id.to_string(),
                                    specs,
                                )));
                            return;
                        } else {
                            s.pending_approvals.push(PendingApproval {
                                id: tool_id,
                                tool_name,
                                args,
                                risk_warning,
                                preview,
                                review_note,
                            });
                        }
                    } else {
                        let tool_id2 = tool_id.clone();
                        let tool_name2 = tool_name.clone();
                        let args2 = args.clone();
                        self.auto_execute_or_approve_tool(
                            session_id,
                            tool_id2,
                            tool_name2,
                            args2,
                            requires_approval,
                        );
                    }
                }
                if let Some((tool_id, tool_name, args)) = generation_card {
                    self.enqueue_generation_request(tool_id, session_id, &tool_name, &args);
                    return;
                }
                if is_active {
                    self.status = if needs_approval {
                        AppStatus::WaitingApproval
                    } else {
                        AppStatus::Generating
                    };
                }
                // This selector belongs to the focused session. Background
                // sub-agent ToolRequest events are activity, not a new prompt
                // for the permission dialog currently shown to the user.
                if needs_approval && is_active {
                    self.approval_selected = 0;
                    self.deny_input = None;
                    self.deny_input_cursor = 0;
                }
            }
            // P11 — early tool-name announcement. The core parser
            // fires this as soon as the streaming block is far
            // enough along to show the tool name — typically
            // hundreds of milliseconds before the matching
            // `ToolRequest` arrives. The status bar uses it to show
            // "Preparando X…" so the user knows the agent isn't
            // stuck reasoning.
            AgentMessage::ToolCallPending { name } => {
                if let Some(s) = self.sessions.get_mut(session_id) {
                    if s.streaming_response.is_none() {
                        // Some models announce the tool before
                        // streaming any visible content; create a
                        // streaming bucket so the status bar has
                        // something to read from.
                        s.streaming_response = Some(StreamingResponse::new());
                    }
                    if let Some(ref mut stream) = s.streaming_response {
                        stream.partial_tool = Some(name);
                    }
                }
            }
            AgentMessage::ToolProgress {
                tool_id, percent, ..
            } => {
                if let Some(s) = self.sessions.get_mut(session_id) {
                    if let Some(ref mut stream) = s.streaming_response {
                        let fallback = s.active_tool_catalog.get(&tool_id).cloned();
                        let tool = Self::ensure_tool_entry_from_stub(stream, &tool_id, fallback);
                        let elapsed = match &tool.status {
                            ToolStatus::Running { elapsed_ms, .. } => *elapsed_ms,
                            _ => 0,
                        };
                        tool.status = ToolStatus::Running {
                            percent,
                            elapsed_ms: elapsed,
                        };
                    }
                }
            }
            AgentMessage::ToolCompleted { tool_id, result, .. } => {
                if tool_id.starts_with("auto-read-") {
                    return;
                }
                // A call that finished leaves no generation card waiting.
                self.purge_generation_tool(&tool_id);
                // A completed swarm_close drops the target member from core's
                // registry — hide its panel too (the TuiSessionState stays in
                // memory, transcript intact; it just leaves the live set).
                let mut closed_member_id: Option<String> = None;
                if let Some(s) = self.sessions.get_mut(session_id) {
                    if s.denied_tool_ids.contains(&tool_id) {
                        s.active_tool_catalog.remove(&tool_id);
                        s.tool_start_times.remove(&tool_id);
                        return;
                    }
                    let duration_ms = s
                        .tool_start_times
                        .remove(&tool_id)
                        .map(|t| {
                            let elapsed = t.elapsed();
                            let millis = elapsed.as_millis() as u64;
                            if millis == 0 && elapsed.as_nanos() > 0 {
                                1
                            } else {
                                millis
                            }
                        })
                        .unwrap_or(0);
                    let status = if result.success {
                        ToolStatus::Success { duration_ms }
                    } else {
                        ToolStatus::Error {
                            message: result.error.clone().unwrap_or_default(),
                        }
                    };
                    // Success flash: the ✓ icon renders bright green for a
                    // brief moment (see render/chat.rs tool_status_display).
                    if result.success {
                        s.tool_completed_at
                            .retain(|_, t| t.elapsed() < std::time::Duration::from_secs(1));
                        s.tool_completed_at
                            .insert(tool_id.clone(), std::time::Instant::now());
                    }
                    if let Some(ref mut stream) = s.streaming_response {
                        let fallback = s.active_tool_catalog.get(&tool_id).cloned();
                        let tool = Self::ensure_tool_entry_from_stub(stream, &tool_id, fallback);
                        tool.status = status;
                        tool.result = Some(ToolExecutionResult {
                            success: result.success,
                            output: result.output,
                            error: result.error,
                            metadata: ToolMetadata {
                                duration_ms,
                                bytes_read: None,
                                bytes_written: None,
                                files_affected: vec![],
                            },
                        });
                    }
                    if let Some(stub) = s.active_tool_catalog.get(&tool_id) {
                        if stub.tool_name == "swarm_close" {
                            closed_member_id = stub
                                .args
                                .get("session_id")
                                .and_then(|v| v.as_str())
                                .map(str::to_string);
                        }
                    }
                    s.active_tool_catalog.remove(&tool_id);
                }
                if let Some(member_id) = closed_member_id {
                    if let Some(m) = self.sessions.get_mut(&member_id) {
                        m.sub_agent_turn_active = false;
                    }
                }
                self.schedule_mailbox_follow_up(session_id);
            }
            AgentMessage::SubAgentResult {
                session_id: child_session_id,
                output,
                status,
                tool_name,
            } => {
                // The notice wakes the parent: what it writes next is another
                // reply, not more of the one it had finished. Closed here, the
                // woken turn's reasoning and text stop landing inside the
                // previous message (17:18→17:19, Qwen swarm).
                let open = self
                    .sessions
                    .get(session_id)
                    .and_then(|s| s.streaming_response.as_ref())
                    .is_some_and(|stream| {
                        !stream.thinking.trim().is_empty()
                            || !stream.content.trim().is_empty()
                            || !stream.tool_results.is_empty()
                    });
                if open {
                    self.seal_streaming_message(session_id, is_active);
                }

                let success = status != "error";
                let tool_name = tool_name.unwrap_or_else(|| "sub_agent_result".to_string());
                // A member that finished with only prose and never asked for a
                // tool: the card says so, as a fact, so nobody reads a bare
                // «Success» over two sentences of intention and assumes the
                // task happened. It is not called a failure: prose alone can
                // be a real report (an opinion on a design), and that cannot
                // be told apart from the outside (review 14-11).
                let child_used_tools = self.sessions.get(&child_session_id).is_some_and(|child| {
                    child.messages.iter().any(|message| !message.tools.is_empty())
                        || child
                            .streaming_response
                            .as_ref()
                            .is_some_and(|stream| !stream.tool_results.is_empty())
                });
                let used_no_tool =
                    success && self.sessions.contains_key(&child_session_id) && !child_used_tools;
                let failure_message = i18n::t_simple(&self.lang, "subagent-failed").to_string();
                let mut description = if tool_name == "swarm_member_result" {
                    i18n::t_simple(&self.lang, "subagent-swarm-member-result").to_string()
                } else {
                    i18n::t_simple(&self.lang, "subagent-async-result").to_string()
                };
                if used_no_tool {
                    description = format!(
                        "{} · {}",
                        description,
                        i18n::t_simple(&self.lang, "subagent-finished-without-tools")
                    );
                }
                let effective_success = success;
                let tool_id = format!("{}-{}", tool_name.replace('_', "-"), child_session_id);
                // El nombre y, cuando el encargo traía etiqueta, la etiqueta al
                // lado: la tarjeta dice de quién es el trabajo (lote 226).
                let agent_name = self
                    .sessions
                    .get(&child_session_id)
                    .and_then(|child| child.member_title());
                if let Some(s) = self.sessions.get_mut(session_id) {
                    let tool = ToolExecution {
                        id: tool_id.clone(),
                        tool_name,
                        args: serde_json::json!({
                            "session_id": child_session_id,
                            "description": description,
                            "status": status,
                            "agent_name": agent_name,
                        }),
                        status: if effective_success {
                            ToolStatus::Success { duration_ms: 0 }
                        } else {
                            ToolStatus::Error {
                                message: failure_message.clone(),
                            }
                        },
                        result: Some(ToolExecutionResult {
                            success: effective_success,
                            output,
                            error: if effective_success {
                                None
                            } else {
                                Some(failure_message.clone())
                            },
                            metadata: ToolMetadata {
                                duration_ms: 0,
                                bytes_read: None,
                                bytes_written: None,
                                files_affected: vec![],
                            },
                        }),
                    };
                    s.collapsed_tools.insert(tool_id);
                    s.messages.push(ChatMessage {
                        id: uuid::Uuid::new_v4().to_string(),
                        role: MessageRole::Assistant,
                        content: String::new(),
                        thinking: None,
                        tools: vec![tool],
                        attachments: vec![],
                        kind: None,
                        timestamp: chrono::Local::now().into(),
                    });
                }
                self.pin_session_to_bottom_unless_reading(session_id);
                if let Some(target) = self.canonical_session_id_for_key(session_id) {
                    self.targeted_wakes.schedule_session(target);
                }
            }
            AgentMessage::SwarmEvent { event, status } => {
                let addressed_to_panel = self
                    .canonical_session_id_for_key(session_id)
                    .is_some_and(|panel_id| panel_id == event.to_session_id);
                // A close is news about the panel: what it was writing is
                // finished, so its cards settle into a message that comes
                // BEFORE the notice. Left open, the live tail (no timestamp)
                // painted them under the notice, hours out of order.
                let closing_notice = matches!(
                    &status,
                    blazer_core::AgentLifecycleStatus::Closing
                        | blazer_core::AgentLifecycleStatus::Closed
                        | blazer_core::AgentLifecycleStatus::ForceClosed
                );
                let closes_member = matches!(
                    &status,
                    blazer_core::AgentLifecycleStatus::Closed
                        | blazer_core::AgentLifecycleStatus::ForceClosed
                        | blazer_core::AgentLifecycleStatus::Crashed
                        | blazer_core::AgentLifecycleStatus::Failed
                );
                if closing_notice {
                    let open = self
                        .sessions
                        .get(session_id)
                        .and_then(|s| s.streaming_response.as_ref())
                        .is_some_and(|stream| {
                            !stream.thinking.trim().is_empty()
                                || !stream.content.trim().is_empty()
                                || !stream.tool_results.is_empty()
                        });
                    if open {
                        self.seal_streaming_message(session_id, is_active);
                    }
                }
                let role = match &event.from.kind {
                    blazer_core::EndpointKind::User => MessageRole::User,
                    blazer_core::EndpointKind::Runtime => MessageRole::System,
                    blazer_core::EndpointKind::Agent | blazer_core::EndpointKind::Unknown(_) => {
                        MessageRole::Assistant
                    }
                };
                // A user message that reaches a member's panel is the
                // person's own text, with its time — not `[running]` and an
                // XML envelope. If this panel painted it on send (same
                // correlation id), it is already there: the read notice only
                // marks it delivered, and repainting would show it twice.
                if event.kind == blazer_core::AgentEventKind::UserMessage {
                    let is_member_panel = self
                        .sessions
                        .get(session_id)
                        .is_some_and(|state| state.is_subagent);
                    if addressed_to_panel && is_member_panel {
                        let already_painted = self.sessions.get(session_id).is_some_and(|state| {
                            event.correlation_id.as_deref().is_some_and(|id| {
                                state.messages.iter().any(|message| message.id == id)
                            })
                        });
                        if !already_painted {
                            let content = blazer_core::sanitize_user_content(&event.body);
                            if !content.trim().is_empty()
                                && !blazer_core::is_hidden_injected_user_content(&content)
                            {
                                if let Some(state) = self.sessions.get_mut(session_id) {
                                    state.messages.push(ChatMessage {
                                        id: event
                                            .correlation_id
                                            .clone()
                                            .unwrap_or_else(|| event.event_id.to_string()),
                                        role: MessageRole::User,
                                        content,
                                        thinking: None,
                                        tools: vec![],
                                        attachments: vec![],
                                        kind: None,
                                        timestamp: event.created_at,
                                    });
                                }
                                self.pin_session_to_bottom_unless_reading(session_id);
                            }
                        }
                    }
                    return;
                }
                // A message between agents is not lifecycle news: it is drawn
                // as the card of the message, and the member's state is left
                // alone.
                if event.kind == blazer_core::AgentEventKind::Message {
                    if let Some(card) =
                        super::swarm_message_card::delivered_message(&self.lang, &event)
                    {
                        if addressed_to_panel {
                            if let Some(s) = self.sessions.get_mut(session_id) {
                                s.messages.push(card);
                            }
                            self.pin_session_to_bottom_unless_reading(session_id);
                        }
                    }
                    return;
                }
                if let Some(s) = self.sessions.get_mut(session_id) {
                    s.swarm_lifecycle = Some(status.clone());
                    s.swarm_lifecycle_reason = event.reason.as_ref().map(|reason| {
                        reason
                            .detail
                            .clone()
                            .unwrap_or_else(|| reason.code.as_str().to_string())
                    });
                    s.sub_agent_turn_active = matches!(
                        status,
                        blazer_core::AgentLifecycleStatus::Spawning
                            | blazer_core::AgentLifecycleStatus::Running
                            | blazer_core::AgentLifecycleStatus::WaitingCoordinator
                            | blazer_core::AgentLifecycleStatus::Closing
                    );
                    if closes_member {
                        // The close is terminal for this live generation. The
                        // stream is already sealed above; without clearing the
                        // rest, the panel's liveness predicate kept it on
                        // screen — «explore · mote 322m» five hours later —
                        // because no turn-end event ever followed.
                        s.is_agent_running = false;
                        s.sub_agent_turn_active = false;
                        s.agent_host_tx = None;
                        s.current_tool_activity = None;
                        s.pending_approvals.clear();
                        s.pending_user_question = None;
                    }
                    if addressed_to_panel {
                        let content = if closing_notice {
                            let key = match status {
                                blazer_core::AgentLifecycleStatus::Closing => {
                                    "agent-status-closing"
                                }
                                blazer_core::AgentLifecycleStatus::ForceClosed => {
                                    "agent-status-force-closed"
                                }
                                _ => "agent-status-closed",
                            };
                            i18n::t_simple(&self.lang, key).to_string()
                        } else {
                            format!("[{}]\n{}", status, event.project_for_model())
                        };
                        s.messages.push(ChatMessage {
                            id: event.event_id.to_string(),
                            role: if closing_notice {
                                MessageRole::System
                            } else {
                                role
                            },
                            content,
                            thinking: None,
                            tools: vec![],
                            attachments: vec![],
                            kind: None,
                            timestamp: event.created_at,
                        });
                    }
                }
                if addressed_to_panel {
                    self.pin_session_to_bottom_unless_reading(session_id);
                }
            }
            AgentMessage::AskUserQuestion {
                question,
                options,
                allow_freeform,
                rich,
                position,
            } => {
                let asked = super::desktop_notice::summary_line(&question, 160);
                let notice = tr!(self, "notice-question", question = asked).into_owned();
                self.queue_desktop_notice(
                    session_id,
                    super::desktop_notice::NoticeKind::Question,
                    notice,
                    true,
                    true,
                );
                if let Some(s) = self.sessions.get_mut(session_id) {
                    // The rich question already caps its options at the four a
                    // person reads standing (decision 10.3); the legacy list
                    // keeps the cap it always had.
                    let options: Vec<String> = match &rich {
                        Some(ask) => ask.labels(),
                        None => {
                            let max_pred = if allow_freeform { 7 } else { 8 };
                            options.into_iter().take(max_pred).collect()
                        }
                    };
                    let initial_selected = Some(0);
                    s.pending_user_question = Some(PendingUserQuestion {
                        question,
                        selected_option: initial_selected,
                        options,
                        allow_freeform,
                        rich,
                        position,
                        toggled: vec![],
                        freeform_active: false,
                        freeform_answer: String::new(),
                        freeform_answer_cursor: 0,
                        freeform_answer_images: vec![],
                        parked_input: None,
                        parked_input_cursor: 0,
                        parked_images: vec![],
                    });
                    // The composer is NOT cleared here: a half-written message
                    // belongs to the person. «Otra respuesta» parks it when it
                    // borrows the box (2026-11-11).
                }
                self.clear_input_selection();
                self.command_menu_selected = None;
                self.mention_popup_selected = None;
                if is_active {
                    self.status = AppStatus::WaitingUserInput;
                }
            }
            AgentMessage::ResponseComplete {
                tokens_used,
                duration_ms,
                last_input_tokens,
                last_output_tokens,
                estimated_prompt_tokens,
                turn_input_tokens,
                turn_output_tokens,
                turn_cached_input_tokens,
                turn_cache_write_input_tokens,
                finish_reason,
                compaction_trigger_tokens,
                ..
            } => {
                // The person's own conversation finished a turn while they
                // were away. A swarm member's turn end is the coordinator's
                // news, not theirs; a manual compaction (no call, no time)
                // is not a turn at all.
                let is_member = self
                    .sessions
                    .get(session_id)
                    .is_some_and(|session| session.is_subagent);
                if !is_member && (tokens_used > 0 || duration_ms > 0) {
                    let answer = self.sessions.get(session_id).and_then(|session| {
                        session
                            .streaming_response
                            .as_ref()
                            .map(|stream| stream.content.clone())
                            .filter(|content| !content.trim().is_empty())
                            .or_else(|| {
                                session
                                    .messages
                                    .iter()
                                    .rev()
                                    .find(|message| matches!(message.role, MessageRole::Assistant))
                                    .map(|message| message.content.clone())
                            })
                    });
                    let body = match answer
                        .map(|answer| super::desktop_notice::summary_line(&answer, 160))
                        .filter(|line| !line.is_empty())
                    {
                        Some(line) => tr!(self, "notice-turn-done", answer = line).into_owned(),
                        None => tr!(self, "notice-turn-done-bare").into_owned(),
                    };
                    // A finished turn is news only when it took long enough
                    // (decision 6.4): the frame says how long it was.
                    let long_enough = self
                        .notify_switches()
                        .is_long(std::time::Duration::from_millis(duration_ms));
                    self.queue_desktop_notice(
                        session_id,
                        super::desktop_notice::NoticeKind::TurnDone,
                        body,
                        false,
                        long_enough,
                    );
                }
                // Same source as the core's own decision — never recomputed
                // locally (compaction redesign point 3, 2026-09-28).
                if is_active {
                    self.compaction_trigger_tokens = Some(compaction_trigger_tokens);
                }
                // Every session keeps its OWN real counts, viewed or not. The
                // App-global twins below are reset on each session switch, so
                // storing only those threw a member's numbers away the instant
                // they arrived for a pane the user wasn't looking at — and the
                // member's header was left with nothing but an estimate.
                if let Some(s) = self.sessions.get_mut(session_id) {
                    s.last_response_tokens_used = tokens_used;
                    if last_input_tokens > 0 {
                        s.last_input_tokens = last_input_tokens;
                        s.last_output_tokens = last_output_tokens;
                        // A real count replaces the post-compaction estimate.
                        s.context_counts_are_estimate = false;
                    }
                }
                // These counters are App-global (header display only), so only a
                // response for the CURRENTLY VIEWED session should update them —
                // otherwise a background swarm member finishing overwrites the
                // header with its own tokens while the user is looking at a
                // different session/pane entirely.
                if is_active {
                    self.last_response_tokens_used = tokens_used;
                    if last_input_tokens > 0 {
                        self.last_input_tokens = last_input_tokens;
                        self.last_output_tokens = last_output_tokens;
                        self.context_counts_are_estimate = false;
                    }
                    // The one pair of figures that can teach this model's bias:
                    // what the estimator said the request would cost, and what
                    // the provider counted for it. Both are per-call, both are
                    // for the same call, and `estimated_prompt_tokens` is zero
                    // when they are not comparable (pictures).
                    if last_input_tokens > 0 && estimated_prompt_tokens > 0 {
                        self.learn_token_factor(last_input_tokens, estimated_prompt_tokens);
                    }
                    // Easter egg (subtle): a long answer earns a one-shot
                    // brightness sweep across the top-bar badge.
                    if tokens_used >= 1200 {
                        self.badge_sweep_started = Some(std::time::Instant::now());
                    }
                }
                // Accumulated for EVERY session, not only the visible one: a
                // swarm member spends the same account, and a bill that
                // ignores the work done in another pane is not the bill.
                self.spent_tokens.input += turn_input_tokens;
                self.spent_tokens.output += turn_output_tokens;
                // Fold this turn's cache split into the session's. A turn that
                // says nothing about one side does not contribute zero to it:
                // it makes the total unknown, because `cost.rs` bills a `Some`
                // as exact — and a sum of only the turns that answered would
                // be billed as exact too, cheaper than reality.
                match turn_cached_input_tokens {
                    Some(read) if self.spent_cache_read_complete => {
                        self.spent_tokens.cached_input =
                            Some(self.spent_tokens.cached_input.unwrap_or(0) + read);
                    }
                    Some(_) => {}
                    None => {
                        self.spent_cache_read_complete = false;
                        self.spent_tokens.cached_input = None;
                    }
                }
                match turn_cache_write_input_tokens {
                    Some(written) if self.spent_cache_write_complete => {
                        self.spent_tokens.cache_write_input =
                            Some(self.spent_tokens.cache_write_input.unwrap_or(0) + written);
                    }
                    Some(_) => {}
                    None => {
                        self.spent_cache_write_complete = false;
                        self.spent_tokens.cache_write_input = None;
                    }
                }
                if let Some(s) = self.sessions.get_mut(session_id) {
                    if let Some(stream) = s.streaming_response.as_mut() {
                        stream.duration_ms = Some(duration_ms);
                        stream.last_input_tokens = last_input_tokens;
                        stream.last_output_tokens = last_output_tokens;
                        stream.finish_reason = finish_reason.clone();
                    }
                    s.agent_host_tx = None;
                    s.pending_user_question = None;
                    s.is_agent_running = false;
                    s.sub_agent_turn_active = false;
                    if s.is_subagent {
                        s.swarm_lifecycle = Some(blazer_core::AgentLifecycleStatus::Idle);
                    }
                    s.current_tool_activity = None;
                    s.completed_at = Some(std::time::Instant::now());
                }
                let parent_id = self.sub_agent_parent_session_id();
                let all_done = self
                    .sessions
                    .values()
                    .filter(|s| {
                        s.is_subagent && s.parent_session_id.as_deref() == parent_id.as_deref()
                    })
                    .all(|s| {
                        !s.is_agent_running
                            && !s.sub_agent_turn_active
                            && s.streaming_response.is_none()
                    });
                // Only auto-return from the general grid (SubAgents) — a user parked
                // on one member's own pane (SubAgentFull) wants to keep reading it,
                // not get yanked away the instant the last sibling finishes.
                if all_done && matches!(self.sub_agent_view, SubAgentView::SubAgents) {
                    self.return_to_sub_agent_parent();
                    self.sub_agent_view = SubAgentView::Coordinator;
                }
                if is_active {
                    self.finalize_streaming_message();
                    self.status = AppStatus::Ready;
                } else {
                    let stream = self
                        .sessions
                        .get_mut(session_id)
                        .and_then(|s| s.streaming_response.take());
                    if let Some(stream) = stream {
                        // A turn that only ran tools wrote no prose, and none
                        // is invented for it here: the tool rows say what
                        // happened, in this window and in every surface
                        // reading the wire.
                        let has_visible_payload = !stream.content.trim().is_empty()
                            || stream.thinking.chars().any(|ch| !ch.is_whitespace())
                            || !stream.tool_results.is_empty();
                        if has_visible_payload {
                            if let Some(s) = self.sessions.get_mut(session_id) {
                                let id = uuid::Uuid::new_v4().to_string();
                                s.collapsed_thinking.insert(id.clone());
                                for tool in &stream.tool_results {
                                    if !matches!(tool.status, ToolStatus::AwaitingApproval) {
                                        s.collapsed_tools.insert(tool.id.clone());
                                    }
                                }
                                s.messages.push(ChatMessage {
                                    id,
                                    role: MessageRole::Assistant,
                                    content: stream.content,
                                    thinking: if stream.thinking.is_empty() {
                                        None
                                    } else {
                                        Some(stream.thinking)
                                    },
                                    tools: stream.tool_results,
                                    attachments: vec![],
                                    kind: None,
                                    timestamp: chrono::Local::now().into(),
                                });
                                s.active_tool_catalog.clear();
                                s.tool_start_times.clear();
                            }
                        }
                    }
                    // A turn that ends while another session is in front still
                    // gets its naming attempt: without this the session kept
                    // no title until the person sent another message there
                    // (lote 261).
                    self.maybe_generate_session_metadata_for(session_id);
                }
                self.schedule_mailbox_follow_up(session_id);
                if !is_active
                    && matches!(self.status, AppStatus::Generating)
                    && self
                        .active_session()
                        .is_none_or(|state| !state.is_agent_running && !state.sub_agent_turn_active)
                {
                    self.status = AppStatus::Ready;
                }
            }
            AgentMessage::Error { message } => {
                if !self
                    .sessions
                    .get(session_id)
                    .is_some_and(|session| session.is_subagent)
                {
                    let notice = tr!(
                        self,
                        "notice-error",
                        error = super::desktop_notice::summary_line(&message, 160)
                    )
                    .into_owned();
                    // A turn that dies is news when it had been going long
                    // enough: the stream it was writing knows since when.
                    let long_enough = self
                        .sessions
                        .get(session_id)
                        .and_then(|session| session.streaming_response.as_ref())
                        .map(|stream| stream.started_at.elapsed())
                        .is_some_and(|took| self.notify_switches().is_long(took));
                    self.queue_desktop_notice(
                        session_id,
                        super::desktop_notice::NoticeKind::Error,
                        notice,
                        true,
                        long_enough,
                    );
                }
                let missing_credentials_provider = if Self::resolved_connection_mode() != "server" {
                    let status = http_status_from_provider_error(&message).unwrap_or(200);
                    blazer_common::looks_like_missing_credentials(status, &message)
                        .then(Self::current_client_direct_provider_id)
                        .flatten()
                } else {
                    None
                };
                if let Some(s) = self.sessions.get_mut(session_id) {
                    if let Some(stream) = s.streaming_response.as_mut() {
                        stream.last_error = Some(message.clone());
                    }
                    s.agent_host_tx = None;
                    s.pending_user_question = None;
                    s.is_agent_running = false;
                    s.sub_agent_turn_active = false;
                    s.current_tool_activity = None;
                    s.completed_at = Some(std::time::Instant::now());
                    if s.is_subagent {
                        s.agent_errored = true;
                        s.swarm_lifecycle = Some(blazer_core::AgentLifecycleStatus::Failed);
                    }
                }
                let parent_id = self.sub_agent_parent_session_id();
                let all_done = self
                    .sessions
                    .values()
                    .filter(|s| {
                        s.is_subagent && s.parent_session_id.as_deref() == parent_id.as_deref()
                    })
                    .all(|s| {
                        !s.is_agent_running
                            && !s.sub_agent_turn_active
                            && s.streaming_response.is_none()
                    });
                // Only auto-return from the general grid (SubAgents) — a user parked
                // on one member's own pane (SubAgentFull) wants to keep reading it,
                // not get yanked away the instant the last sibling finishes.
                if all_done && matches!(self.sub_agent_view, SubAgentView::SubAgents) {
                    self.return_to_sub_agent_parent();
                    self.sub_agent_view = SubAgentView::Coordinator;
                }
                if is_active {
                    self.finalize_streaming_message();
                    if let Some(provider) = missing_credentials_provider {
                        // A ChatGPT subscription whose bearer is dead is not a
                        // missing key: the sentence the web shows says what to
                        // do about it, and the key notice would send the person
                        // looking for a key no subscription has (decision of
                        // 11-12, 16.4). The sentence is the shared one, so both
                        // surfaces say exactly the same thing.
                        let hint = if provider == "chatgpt" && Self::chatgpt_session_expired() {
                            blazer_common::chatgpt_oauth::SESSION_EXPIRED_NOTICE.to_string()
                        } else {
                            i18n::t(
                                &self.lang,
                                "provider-needs-api-key",
                                &[("provider", &provider)],
                            )
                            .to_string()
                        };
                        self.push_system_message(hint.clone());
                        self.toasts
                            .push(crate::tui::toast::ToastKind::Warning, provider, hint);
                    }
                    self.status = AppStatus::Error(message);
                } else {
                    if let Some(s) = self.sessions.get_mut(session_id) {
                        s.streaming_response = None;
                        s.active_tool_catalog.clear();
                        s.tool_start_times.clear();
                    }
                }
                self.schedule_mailbox_follow_up(session_id);
                if !is_active
                    && matches!(self.status, AppStatus::Generating)
                    && self
                        .active_session()
                        .is_none_or(|state| !state.is_agent_running && !state.sub_agent_turn_active)
                {
                    self.status = AppStatus::Ready;
                }
            }
            AgentMessage::SessionMetadataFailed {
                session_id: meta_session_id,
                reason,
                preview,
            } => {
                self.on_session_title_failed(&meta_session_id, &reason, preview);
            }
            AgentMessage::SessionMetadataUpdated {
                session_id: meta_session_id,
                name,
                preview,
            } => {
                self.session_metadata_inflight.remove(&meta_session_id);
                if self.apply_session_metadata(&meta_session_id, Some(name), preview)
                    && self
                        .active_session()
                        .and_then(|s| s.session.as_ref())
                        .map_or(false, |sess| sess.id == meta_session_id)
                {
                    self.save_history();
                }
            }
            // The TUI keeps its own queue (`command_queue`) and paints a
            // queued message when it sends it; the web is who needs this.
            // A message of the person's (a reminder, a queued message) has just
            // reached the model: what it writes next is a new reply. Left open,
            // the next call's thinking and text were glued onto the reply
            // before it ("Keep it tight.The user says…", 2026-11-03), the
            // same bug the web fixed on 2026-10-22.
            AgentMessage::PeerMessageRead { kind, content } => {
                self.close_the_open_reply(session_id, is_active);
                if let Some(session) = self.sessions.get_mut(session_id) {
                    session.messages.push(ChatMessage {
                        id: uuid::Uuid::new_v4().to_string(),
                        role: MessageRole::User,
                        content,
                        thinking: None,
                        tools: vec![],
                        attachments: vec![],
                        kind: Some(kind),
                        timestamp: chrono::Local::now().into(),
                    });
                }
            }
            AgentMessage::UserMessageDelivered { id } => {
                self.close_the_open_reply(session_id, is_active);
                if let Some(id) = id.as_deref() {
                    self.deliver_queued_reminder(session_id, id, is_active);
                }
            }
            AgentMessage::SkillNotice { text } => {
                self.push_system_message_to(session_id, text);
            }
            // Lote 260: the core sends the facts of a compaction notice and
            // THIS client words them, in the language of the screen — the old
            // text arrived as one "español / English" string.
            AgentMessage::CompactionNotice { kind } => {
                let text = match kind {
                    blazer_core::protocol::CompactionNoticeKind::TailCondensed {
                        stubbed_results,
                        ..
                    } => i18n::t(
                        &self.lang,
                        "compact-notice-tail",
                        &[("count", &stubbed_results)],
                    )
                    .to_string(),
                    blazer_core::protocol::CompactionNoticeKind::SummaryCut { finish_reason } => {
                        i18n::t(
                            &self.lang,
                            "compact-notice-summary-cut",
                            &[("reason", &finish_reason)],
                        )
                        .to_string()
                    }
                };
                self.push_system_message_to(session_id, text);
            }
            // The turn is waiting out a provider's `Retry-After`. The bar
            // counts it down (`provider-wait`), so a quiet agent does not read
            // as a hung one.
            AgentMessage::ProviderWait { waited_secs } => {
                let until = std::time::Instant::now()
                    + std::time::Duration::from_secs(waited_secs);
                if let Some(session) = self.sessions.get_mut(session_id) {
                    session.provider_wait_until = Some(until);
                }
            }
            // The provider took the request and never began answering, so the
            // turn is asking again by itself. Said out loud, in the person's
            // language: an agent that goes quiet for another five minutes
            // looks hung (18-11).
            AgentMessage::ProviderStallRetry {
                waited_secs,
                attempt,
                of,
            } => {
                let waited = waited_secs.map(|secs| {
                    blazer_common::stream_guard::describe_duration(std::time::Duration::from_secs(
                        secs,
                    ))
                });
                let text = match waited.as_deref() {
                    Some(waited) => i18n::t(
                        &self.lang,
                        "provider-stall-retry",
                        &[("waited", &waited), ("attempt", &attempt), ("of", &of)],
                    )
                    .to_string(),
                    None => i18n::t(
                        &self.lang,
                        "provider-stall-retry-untimed",
                        &[("attempt", &attempt), ("of", &of)],
                    )
                    .to_string(),
                };
                self.push_system_message_to(session_id, text);
            }
            // The brake ended the turn. The reply and its not-run rows are still
            // streaming, so close them first: the notice explains them and must
            // land after them. Only this notice does that; an ordinary notice
            // (a skill proposal, say) can arrive mid-reply and must not split it.
            AgentMessage::TurnStopped { text } => {
                let reply_in_progress = self
                    .sessions
                    .get(session_id)
                    .and_then(|s| s.streaming_response.as_ref())
                    .is_some_and(|stream| {
                        !stream.content.trim().is_empty()
                            || !stream.thinking.trim().is_empty()
                            || !stream.tool_results.is_empty()
                    });
                if reply_in_progress {
                    self.seal_streaming_message(session_id, is_active);
                }
                self.push_system_message_to(session_id, text);
            }
            // The person stopped the turn while a call waited for their
            // permission (21.2). It used to arrive as an English error —
            // «Tool execution cancelled via token», «Steered by user» — which
            // reads as a fault when nothing failed. Close the reply in flight
            // first, like any stop, and say it in the reader's language.
            AgentMessage::StoppedWhileAwaitingApproval { tool_name } => {
                // The turn stopped with its calls unanswered: their queued
                // generation cards are dead with it.
                self.purge_generation_session(session_id);
                let reply_in_progress = self
                    .sessions
                    .get(session_id)
                    .and_then(|s| s.streaming_response.as_ref())
                    .is_some_and(|stream| {
                        !stream.content.trim().is_empty()
                            || !stream.thinking.trim().is_empty()
                            || !stream.tool_results.is_empty()
                    });
                if reply_in_progress {
                    self.seal_streaming_message(session_id, is_active);
                }
                let text = i18n::t(
                    &self.lang,
                    "stopped-while-awaiting-approval",
                    &[("tool", &tool_name)],
                )
                .to_string();
                self.push_system_message_to(session_id, text);
            }
            // A call the turn decided not to run. It is shown as a finished row
            // that failed with the reason. It is never a request: nothing here
            // asks for approval or runs the tool.
            AgentMessage::ToolNotRun {
                tool_id,
                tool_name,
                args,
                reason,
            } => {
                // A call the turn decided not to run leaves no card waiting.
                self.purge_generation_tool(&tool_id);
                let reply_in_progress = self
                    .sessions
                    .get(session_id)
                    .and_then(|s| s.streaming_response.as_ref())
                    .is_some_and(|stream| {
                        !stream.content.trim().is_empty() || !stream.thinking.trim().is_empty()
                    });
                if reply_in_progress {
                    self.seal_streaming_message(session_id, is_active);
                }
                if let Some(s) = self.sessions.get_mut(session_id) {
                    if s.streaming_response.is_none() {
                        s.streaming_response = Some(StreamingResponse::new());
                    }
                    if let Some(ref mut stream) = s.streaming_response {
                        let tool = Self::ensure_tool_entry(stream, &tool_id, &tool_name, args);
                        tool.status = ToolStatus::Error {
                            message: reason.clone(),
                        };
                        tool.result = Some(ToolExecutionResult {
                            success: false,
                            output: String::new(),
                            error: Some(reason),
                            metadata: ToolMetadata::default(),
                        });
                    }
                }
            }
            AgentMessage::SkillProposal {
                id,
                name,
                description,
            } => {
                let text = i18n::t(
                    &self.lang,
                    "skill-proposal-notice",
                    &[("id", &id), ("name", &name), ("description", &description)],
                )
                .into_owned();
                self.offer_skill_proposal_in(session_id, &id, text);
            }
            AgentMessage::TodoUpdated { items } => {
                if let Some(s) = self.sessions.get_mut(session_id) {
                    s.todos = items;
                }
            }
            AgentMessage::Compacting => {
                if let Some(s) = self.sessions.get_mut(session_id) {
                    s.compacting_since = Some(std::time::Instant::now());
                }
            }
            AgentMessage::Compacted {
                session_id: _,
                part,
                summary,
                tokens_after,
                report,
                ..
            } => {
                // The header must reflect the POST-compaction size, not a
                // stale pre-compaction number and not a misleading zero: a
                // compaction that just ran knows what the NEXT call will read
                // (`tokens_after`, the whole request estimated — system prompt,
                // tool schemas, summary and kept tail, lote 260), so that is
                // what the header shows until the next real LLM turn produces
                // a fresh real count. It is an ESTIMATE, and the bar says so
                // with a «~» until then.
                if let Some(s) = self.sessions.get_mut(session_id) {
                    s.last_input_tokens = tokens_after as u64;
                    s.last_output_tokens = 0;
                    s.last_response_tokens_used = tokens_after;
                    s.context_counts_are_estimate = true;
                }
                if is_active {
                    self.last_input_tokens = tokens_after as u64;
                    self.last_output_tokens = 0;
                    self.last_response_tokens_used = tokens_after;
                    self.context_counts_are_estimate = true;
                }
                let marker_content =
                    Self::compaction_marker_content(&self.lang, &summary, report.as_ref());
                if let Some(s) = self.sessions.get_mut(session_id) {
                    s.compacting_since = None;
                    // Exactly one marker entry appended — never a clear,
                    // truncate or replace of `s.messages` (point 2): the
                    // user's visible chat must survive compaction untouched.
                    let marker_id = format!("compact-part-{part}");
                    // Lote 257: the marker starts folded — the person sees the
                    // one-line rung/token summary, not the full summary text,
                    // and expands it on demand (same mechanism as reasoning
                    // blocks and tool cards). Lote 260: `[ui]
                    // compaction_expanded = true` starts it unfolded instead.
                    if !Self::compaction_expanded() {
                        s.collapsed_compaction.insert(marker_id.clone());
                    }
                    s.messages.push(ChatMessage {
                        id: marker_id,
                        role: MessageRole::System,
                        content: marker_content,
                        thinking: None,
                        tools: vec![],
                        attachments: vec![],
                        kind: None,
                        timestamp: chrono::Utc::now(),
                    });
                }
            }
            AgentMessage::SwarmModeActivated {
                coordinator_session_id,
            } => {
                self.swarm_mode = true;
                self.swarm_coordinator_id = Some(coordinator_session_id);
            }
            AgentMessage::PermissionModeChanged { mode, previous: _ } => {
                // switch_mode speaks permission-mode names; the TUI indicator
                // uses its own vocabulary (ask/edit/auto/plan/chat).
                let tui_mode = match mode.as_str() {
                    "plan" => "plan",
                    "accept_edits" => "edit",
                    "ask" => "ask",
                    "bypass_permissions" => "auto",
                    "swarm" => {
                        self.swarm_mode = true;
                        "swarm"
                    }
                    _ => "chat",
                };
                if tui_mode != "swarm" {
                    // The transcript on disk is named by the session's own id
                    // (`TuiSessionState.session`), not by this TUI key.
                    let mut stored_id = None;
                    if let Some(s) = self.sessions.get_mut(session_id) {
                        s.mode = tui_mode.to_string();
                        stored_id = s.session.as_ref().map(|entry| entry.id.clone());
                    }
                    if let Some(id) = stored_id {
                        // The session's own folder: this mode change is the
                        // conversation's, and a session opened from another
                        // project does not live here. That session's, not the
                        // focused one's: the event may come from the background.
                        let sessions_dir = self.session_store_dir_of(session_id);
                        super::session_mode::persist_session_mode(&sessions_dir, &id, tui_mode);
                    }
                }
                let msg = tr!(self, "mode-changed-to", mode = tui_mode).into_owned();
                self.push_system_message_to(session_id, msg);
            }
            AgentMessage::GoalActivated { objective } => {
                self.active_goal_objective = Some(objective.clone());
                let msg = tr!(self, "goal-activated", objective = objective).into_owned();
                self.push_system_message_to(session_id, msg);
            }
            AgentMessage::GoalFinished {
                objective,
                achieved,
                reason,
            } => {
                self.active_goal_objective = None;
                let msg = if achieved {
                    tr!(
                        self,
                        "goal-finished-met",
                        objective = objective,
                        reason = reason
                    )
                } else {
                    tr!(
                        self,
                        "goal-finished-impossible",
                        objective = objective,
                        reason = reason
                    )
                }
                .into_owned();
                self.push_system_message_to(session_id, msg);
            }
            AgentMessage::SwarmMemberAdded {
                session_id: child_session_id,
                agent_type,
                objective,
                name,
                label,
            } => {
                if !self.sessions.contains_key(&child_session_id) {
                    let launched_in = self.sessions.get(session_id).and_then(|parent| {
                        parent
                            .launched_in_conversation
                            .clone()
                            .or_else(|| parent.session.as_ref().map(|s| s.id.clone()))
                    });
                    let mut child_state =
                        session_state::TuiSessionState::new(child_session_id.clone());
                    child_state.launched_in_conversation = launched_in;
                    child_state.mode = agent_type.clone();
                    child_state.is_subagent = true;
                    child_state.parent_session_id = Some(session_id.to_string());
                    // The name was chosen at birth in the core and persisted
                    // in the member's agent.json. The TUI only reads it: an
                    // old sender that omits it leaves the sidecar, and the id
                    // is the last resort rather than a made-up third name.
                    let subagent_dir = blazer_core::session::blazer_dir()
                        .join("sessions")
                        .join("subagent");
                    let name = name
                        .filter(|name| !name.trim().is_empty())
                        .or_else(|| {
                            blazer_core::subagent_name::read_name(
                                &subagent_dir,
                                &child_session_id,
                            )
                        })
                        .unwrap_or_else(|| {
                            format!("agente-{}", child_session_id.chars().take(8).collect::<String>())
                        });
                    child_state.sub_agent_name = Some(name.clone());
                    // La etiqueta del encargo viaja en el aviso; una superficie
                    // vieja la deja en el sidecar, que es de donde se lee al
                    // reabrir la sesión (lote 226).
                    child_state.sub_agent_label = label
                        .filter(|label| !label.trim().is_empty())
                        .or_else(|| {
                            blazer_core::subagent_name::read_label(
                                &subagent_dir,
                                &child_session_id,
                            )
                        });
                    child_state.spawned_at = Some(std::time::Instant::now());
                    child_state.agent_type_name = Some(agent_type.clone());
                    // A freshly spawned member is starting its first turn right
                    // now — mark it live immediately so its panel shows up in
                    // the grid before the first chunk/tool event arrives.
                    child_state.sub_agent_turn_active = true;
                    child_state.swarm_lifecycle = Some(blazer_core::AgentLifecycleStatus::Spawning);
                    let now = chrono::Utc::now().to_rfc3339();
                    let obj_short: String = objective.chars().take(40).collect();
                    // El nombre y, si el encargo traía etiqueta, la etiqueta al
                    // lado: «Vega · persistencia — persistencia del índice».
                    let title_name = blazer_core::subagent_name::member_title(
                        &name,
                        child_state.sub_agent_label.as_deref(),
                    );
                    child_state.session = Some(SessionIndexEntry {
                        id: child_session_id.clone(),
                        title: Some(format!("{title_name} — {obj_short}")),
                        preview: None,
                        project_dir: None,
                        agent_slug: None,
                        model: None,
                        provider_id: None,
                        parent_session_id: None,
                        origin: None,
                        created_at: now.clone(),
                        last_updated: now,
                    });
                    // Open the child transcript with the parent's prompt so the
                    // panel reads like a normal conversation from the start
                    // (ROADMAP 2026-07-05 idea) instead of beginning abruptly
                    // with the child's own output.
                    child_state.messages.push(ChatMessage {
                        id: uuid::Uuid::new_v4().to_string(),
                        role: MessageRole::User,
                        content: objective.clone(),
                        thinking: None,
                        tools: vec![],
                        attachments: vec![],
                        kind: None,
                        timestamp: chrono::Local::now().into(),
                    });
                    self.sessions.insert(child_session_id.clone(), child_state);
                } else if let Some(existing) = self.sessions.get_mut(&child_session_id) {
                    // Same id re-announced (defensive: a re-spawned member starts
                    // a new turn) — mark it live so its panel comes back.
                    existing.sub_agent_turn_active = true;
                }
            }
            AgentMessage::SwarmModeDeactivated => {
                self.swarm_mode = false;
                self.swarm_coordinator_id = None;
            }
        }
    }
}

#[cfg(test)]
mod provider_stall_notice_tests {
    use super::*;

    fn notice(lang: &str, waited_secs: Option<u64>) -> String {
        let mut app = App::default();
        app.lang = if lang == "en" {
            crate::tui::i18n::lang_en()
        } else {
            crate::tui::i18n::lang_es()
        };
        let sid = app.active_session_id.clone().expect("default session");
        app.handle_session_agent_message(
            &sid,
            AgentMessage::ProviderStallRetry {
                waited_secs,
                attempt: 1,
                of: 2,
            },
        );
        app.sessions[&sid]
            .messages
            .last()
            .expect("a notice")
            .content
            .clone()
    }

    /// 18-11: a first-byte stall is retried by itself, and the person is told
    /// so — in the language they are reading, with the wait that tripped and
    /// which try this is.
    #[test]
    fn a_first_byte_retry_is_shown_in_the_persons_language() {
        let es = notice("es", Some(300));
        assert!(es.contains("no respondió"), "{es}");
        assert!(es.contains("5 min"), "{es}");
        assert!(es.contains("reintento 1 de 2"), "{es}");

        let en = notice("en", Some(300));
        assert!(en.contains("did not answer"), "{en}");
        assert!(en.contains("5 min"), "{en}");
        assert!(en.contains("retry 1 of 2"), "{en}");
    }

    /// A provider that cannot report its own deadlines still says the retry
    /// happened; it names no figure rather than inventing one.
    #[test]
    fn the_notice_names_no_wait_when_the_provider_does_not_know_it() {
        let es = notice("es", None);
        assert!(es.contains("reintento 1 de 2"), "{es}");
        assert!(!es.contains("None"), "{es}");
        assert!(!es.contains("en ;"), "no dangling preposition: {es}");
    }
}

#[cfg(test)]
mod llm_call_usage_tests {
    use super::*;

    #[test]
    fn real_usage_updates_context_before_the_tool_turn_finishes() {
        let mut app = App::default();
        let sid = app.active_session_id.clone().expect("default session");
        app.sessions.get_mut(&sid).unwrap().streaming_response = Some(StreamingResponse::new());

        app.handle_session_agent_message(
            &sid,
            AgentMessage::LlmCallUsage {
                input_tokens: 485_782,
                output_tokens: 2_116,
                // A provider that said nothing about its cache — which is what
                // every provider said before this field existed.
                cached_input_tokens: None,
                cache_write_input_tokens: None,
            },
        );

        let session = &app.sessions[&sid];
        assert_eq!(session.last_input_tokens, 485_782);
        assert_eq!(session.last_output_tokens, 2_116);
        let stream = session.streaming_response.as_ref().unwrap();
        assert_eq!(stream.last_input_tokens, 485_782);
        assert_eq!(app.displayed_token_counts().0, 485_782);
        assert!(!app.context_usage_text().contains("ctx est"));
    }

    fn complete_turn(
        turn_input: u64,
        turn_output: u64,
        cached: Option<u64>,
        written: Option<u64>,
    ) -> AgentMessage {
        AgentMessage::ResponseComplete {
            estimated_prompt_tokens: 0,
            tokens_used: (turn_input + turn_output) as usize,
            duration_ms: 5,
            estimated_context_tokens: 100,
            max_context_tokens: 1_048_576,
            compaction_trigger_tokens: 943_718,
            last_input_tokens: turn_input,
            last_output_tokens: turn_output,
            turn_input_tokens: turn_input,
            turn_output_tokens: turn_output,
            turn_cached_input_tokens: cached,
            turn_cache_write_input_tokens: written,
            finish_reason: None,
        }
    }

    /// `/usage` prices `spent_tokens`, and a `cached_input` of `None` makes
    /// `cost.rs` bill the whole prompt at the fresh rate. Measured on
    /// 2026-10-02 against PrimaLabs: a turn that was 97 % cached came out at
    /// ~$0,011 when the provider charged $0,00085 — thirteen times over. The
    /// split has to accumulate here or the bill stays fiction.
    #[test]
    fn response_complete_accumulates_the_cache_split_into_the_bill() {
        let mut app = App::default();
        let sid = app.active_session_id.clone().expect("default session");

        app.handle_session_agent_message(&sid, complete_turn(27_391, 200, Some(26_816), Some(512)));
        assert_eq!(app.spent_tokens.input, 27_391);
        assert_eq!(app.spent_tokens.cached_input, Some(26_816));
        assert_eq!(app.spent_tokens.cache_write_input, Some(512));

        // A second turn adds to the first one's figures.
        app.handle_session_agent_message(&sid, complete_turn(3_000, 50, Some(2_000), Some(0)));
        assert_eq!(app.spent_tokens.input, 30_391);
        assert_eq!(app.spent_tokens.cached_input, Some(28_816));
        assert_eq!(app.spent_tokens.cache_write_input, Some(512));

        // A turn that says nothing about its cache does not contribute a zero:
        // the total becomes unknown, and `cost.rs` then says out loud that the
        // figure is a maximum rather than the bill.
        app.handle_session_agent_message(&sid, complete_turn(500, 10, None, None));
        assert_eq!(app.spent_tokens.input, 30_891);
        assert_eq!(app.spent_tokens.cached_input, None);
        assert_eq!(app.spent_tokens.cache_write_input, None);
    }
}

#[cfg(test)]
mod provider_auth_error_tests {
    use super::http_status_from_provider_error;

    #[test]
    fn status_is_read_from_normalized_provider_errors() {
        assert_eq!(
            http_status_from_provider_error("HTTP 401 (authentication): missing API key"),
            Some(401)
        );
        assert_eq!(
            http_status_from_provider_error("responses http 403: unauthorized"),
            Some(403)
        );
        assert_eq!(http_status_from_provider_error("connection refused"), None);
    }
}

/// Lote 205 (decision 16.4): a ChatGPT session that expired and could not be
/// renewed says what to do — the sentence the web shows — instead of the
/// generic «this provider needs a key» notice, which sends the person looking
/// for a key no subscription has.
#[cfg(test)]
mod chatgpt_expired_tests {
    use super::*;
    use blazer_common::auth::AuthStore;
    use blazer_common::chatgpt_oauth::{SignInMethod, StoredTokens};

    /// A `client.toml` whose direct connection is the ChatGPT account, and a
    /// stored credential that expired `minutes_from_now` minutes from now.
    fn a_linked_account(minutes_from_now: i64) -> (
        crate::tui::test_env::HomeGuard,
        crate::tui::test_env::AuthFileGuard,
    ) {
        let home = crate::tui::test_env::HomeGuard::new();
        // The store of this test's own: `HOME` alone is not enough while another
        // module of this binary moves it, and a test must never write into the
        // person's real credentials.
        let auth = crate::tui::test_env::AuthFileGuard::empty();
        let mut store = AuthStore::load().expect("a credential store");
        store.set_oauth_token(
            "tui",
            "chatgpt",
            StoredTokens {
                access_token: "a-token".into(),
                refresh_token: Some("a-refresh".into()),
                expires_at: Some(chrono::Utc::now().timestamp() + minutes_from_now * 60),
                account_id: None,
                signin: Some(SignInMethod::Official),
                client_id: None,
                host_id: None,
            }
            .to_credential(),
        );
        store.save().expect("the store is written");
        let (path, mut config) = App::load_client_toml_for_write().expect("a config path");
        let mut connection = config.connection.take().unwrap_or_default();
        connection.mode = Some("direct".into());
        connection.provider = Some("chatgpt".into());
        config.connection = Some(connection);
        App::save_client_toml(&path, &config).expect("the config is written");
        (home, auth)
    }

    fn toasts(app: &App) -> Vec<String> {
        app.toasts.iter().map(|toast| toast.body.clone()).collect()
    }

    #[test]
    fn an_expired_session_says_how_to_link_it_again() {
        let _files = a_linked_account(-2);
        let mut app = App::default();
        app.connection_snapshot.mode = Some("direct".into());
        app.connection_snapshot.provider = Some("chatgpt".into());
        let session = app.active_session_id.clone().expect("a default session");

        app.handle_session_agent_message(
            &session,
            AgentMessage::Error {
                message: "HTTP 401 (authentication failed): missing bearer".into(),
            },
        );

        let said = toasts(&app);
        assert!(
            said.iter().any(|body| body.contains("vuelve a vincularla")),
            "the web's own sentence, as a toast: {said:?}"
        );
        assert!(
            !said.iter().any(|body| body.contains("API key")),
            "and not the generic key notice: {said:?}"
        );
    }

    /// The other side of the same coin: an account whose bearer is alive that
    /// gets a 401 is a key problem, and the key notice is the useful answer.
    #[test]
    fn a_live_account_that_is_refused_keeps_the_key_notice() {
        let _files = a_linked_account(60);
        let mut app = App::default();
        app.connection_snapshot.mode = Some("direct".into());
        app.connection_snapshot.provider = Some("chatgpt".into());
        let session = app.active_session_id.clone().expect("a default session");

        app.handle_session_agent_message(
            &session,
            AgentMessage::Error {
                message: "HTTP 401 (authentication failed): missing bearer".into(),
            },
        );

        let said = toasts(&app);
        assert!(
            said.iter().any(|body| body.contains("API key")),
            "the key notice still has its case: {said:?}"
        );
    }
}

#[cfg(test)]
mod tool_call_pending_tests {
    use super::*;

    // P11 — ToolCallPending sets partial_tool on the active
    // session's streaming_response so the status bar can show
    // "Preparando X…" before the real ToolRequest arrives.
    #[test]
    fn tool_call_pending_sets_partial_tool() {
        let mut app = App::default();
        let sid = app.active_session_id.clone().expect("default session");
        app.handle_session_agent_message(
            &sid,
            AgentMessage::ToolCallPending {
                name: "swarm_spawn".into(),
            },
        );
        let s = app.sessions.get(&sid).unwrap();
        let stream = s.streaming_response.as_ref().expect("stream created");
        assert_eq!(stream.partial_tool.as_deref(), Some("swarm_spawn"));
    }

    // 2026-10-26: in auto, skill_write ran unasked. The agent marks it
    // "ask in every mode" (skills steer every future session) and the TUI
    // only honoured that for image/video generation.
    #[test]
    fn a_tool_that_always_asks_waits_for_approval_in_auto() {
        let mut app = App::default();
        let sid = app.active_session_id.clone().expect("default session");
        app.sessions.get_mut(&sid).unwrap().mode = "auto".into();
        app.handle_session_agent_message(
            &sid,
            AgentMessage::ToolCallPending {
                name: "skill_write".into(),
            },
        );
        app.handle_session_agent_message(
            &sid,
            AgentMessage::ToolRequest {
                tool_id: "t-skill".into(),
                tool_name: "skill_write".into(),
                args: serde_json::json!({}),
                requires_approval: true,
                risk_warning: None,
                preview: None,
                review_note: None,
            },
        );
        let s = app.sessions.get(&sid).unwrap();
        let stream = s.streaming_response.as_ref().expect("stream alive");
        let tool = stream
            .tool_results
            .iter()
            .find(|t| t.id == "t-skill")
            .expect("card");
        assert!(
            matches!(tool.status, ToolStatus::AwaitingApproval),
            "{:?}",
            tool.status
        );
    }

    // Lote 170 — «el mismo destino, la misma vara». The gate grades a copy to
    // a place outside the folder `High` by either channel, and in `auto` a
    // `High` the reviewer stopped (or an escalation after too many blocks) is
    // a question for the person. The TUI answered that question itself — and
    // in `auto` its answer was «nothing to ask» for everything but `bash` — so
    // the same destination was a card when it travelled by `Copy-Item` and no
    // card at all when it travelled by `copy_file` (the incident of 10-12).
    // `edit` had the same hole for the four file tools: a write outside the
    // folder asks there too, and the TUI let it through.
    #[test]
    fn a_call_the_gate_held_back_for_a_person_is_never_run_unasked() {
        let outside = [
            (
                "copy_file",
                serde_json::json!({ "from": "bin/larp.exe", "to": r"E:\Larp\bin\larp.exe" }),
            ),
            (
                "move_file",
                serde_json::json!({ "from": "bin/larp.exe", "to": r"E:\Larp\bin\larp.exe" }),
            ),
            (
                "write_file",
                serde_json::json!({ "path": r"E:\Larp\bin\launch.ps1" }),
            ),
            (
                "edit_file",
                serde_json::json!({ "path": r"E:\Larp\bin\launch.ps1" }),
            ),
        ];
        for mode in ["auto", "edit"] {
            for (tool, args) in &outside {
                let mut app = App::default();
                let sid = app.active_session_id.clone().expect("default session");
                app.sessions.get_mut(&sid).unwrap().mode = mode.into();
                app.handle_session_agent_message(
                    &sid,
                    AgentMessage::ToolRequest {
                        tool_id: "t-outside".into(),
                        tool_name: (*tool).into(),
                        args: args.clone(),
                        requires_approval: true,
                        risk_warning: None,
                        preview: None,
                        review_note: Some(
                            "El revisor lo pararía: puede estropear algo de la persona o sacar \
                             datos fuera (probabilidad 0.71)."
                                .into(),
                        ),
                    },
                );
                let s = app.sessions.get(&sid).unwrap();
                let approval = s
                    .pending_approvals
                    .iter()
                    .find(|a| a.tool_name == *tool)
                    .unwrap_or_else(|| {
                        panic!("{mode}: {tool} went ahead without asking; the gate said no")
                    });
                assert!(
                    approval
                        .review_note
                        .as_deref()
                        .is_some_and(|note| note.contains("puede estropear algo de la persona")),
                    "{mode}: {tool} must carry the reviewer's sentence"
                );
            }
        }
    }

    // The other half: `auto` keeps running an ordinary call without a card.
    // Honouring the agent's answer adds the question the gate asked for and
    // nothing else.
    #[test]
    fn an_ordinary_write_still_runs_unasked_in_auto() {
        let mut app = App::default();
        let sid = app.active_session_id.clone().expect("default session");
        app.sessions.get_mut(&sid).unwrap().mode = "auto".into();
        app.handle_session_agent_message(
            &sid,
            AgentMessage::ToolRequest {
                tool_id: "t-inside".into(),
                tool_name: "copy_file".into(),
                args: serde_json::json!({ "from": "bin/larp.exe", "to": "dist/larp.exe" }),
                requires_approval: false,
                risk_warning: None,
                preview: None,
                review_note: None,
            },
        );
        let s = app.sessions.get(&sid).unwrap();
        assert!(
            s.pending_approvals.is_empty(),
            "a copy inside the folder is not a question: {:?}",
            s.pending_approvals.iter().map(|a| &a.tool_name).collect::<Vec<_>>()
        );
    }

    // And «sí, siempre» keeps its meaning: the person already answered for this
    // tool in this session.
    #[test]
    fn a_remembered_allow_still_silences_the_question_in_auto() {
        let mut app = App::default();
        let sid = app.active_session_id.clone().expect("default session");
        {
            let s = app.sessions.get_mut(&sid).unwrap();
            s.mode = "auto".into();
            s.session_approved.insert("copy_file".into());
        }
        app.handle_session_agent_message(
            &sid,
            AgentMessage::ToolRequest {
                tool_id: "t-again".into(),
                tool_name: "copy_file".into(),
                args: serde_json::json!({ "from": "bin/larp.exe", "to": r"E:\Larp\bin\larp.exe" }),
                requires_approval: true,
                risk_warning: None,
                preview: None,
                review_note: None,
            },
        );
        let s = app.sessions.get(&sid).unwrap();
        assert!(
            s.pending_approvals.is_empty(),
            "the person said «always» for this tool: {:?}",
            s.pending_approvals.iter().map(|a| &a.tool_name).collect::<Vec<_>>()
        );
    }

    // P11 — the matching ToolRequest clears partial_tool so the
    // status bar shows the real running tool instead of the
    // "preparando" label.
    #[test]
    fn tool_request_clears_partial_tool() {
        let mut app = App::default();
        let sid = app.active_session_id.clone().expect("default session");
        app.handle_session_agent_message(
            &sid,
            AgentMessage::ToolCallPending {
                name: "swarm_spawn".into(),
            },
        );
        app.handle_session_agent_message(
            &sid,
            AgentMessage::ToolRequest {
                tool_id: "t-1".into(),
                tool_name: "swarm_spawn".into(),
                args: serde_json::json!({}),
                requires_approval: false,
                risk_warning: None,
                preview: None,
                review_note: None,
            },
        );
        let s = app.sessions.get(&sid).unwrap();
        let stream = s.streaming_response.as_ref().expect("stream alive");
        assert!(
            stream.partial_tool.is_none(),
            "ToolRequest must clear the preparing label"
        );
    }
}

#[cfg(test)]
mod routing_id_tests {
    use super::*;

    // Regression for the "session never gets an auto-title" bug (a year-plus
    // old, confirmed live via ~/.blazer/tui.log: a session stuck in "skip:
    // already inflight" for 6 minutes straight). handle_session_agent_message
    // gates delivery on `self.sessions.contains_key(session_id)` — the OUTER
    // map key (TuiSessionState.id) — same convention the regular agent-event
    // forwarder uses (mod.rs tags with `active_session_id`). The naming
    // pipeline (app_session_meta.rs) instead tagged its event with the INNER
    // SessionIndexEntry.id (`ensure_session` mints it independently of the map
    // key — T4), so contains_key() failed whenever the two ids differ (routine
    // for "main" sessions) and the event was silently dropped before
    // apply_session_metadata ever ran.
    #[test]
    fn routing_by_outer_map_key_is_delivered_even_when_inner_session_id_differs() {
        let mut app = App::default();
        let outer_key = "outer-map-key".to_string();
        let mut state = session_state::TuiSessionState::new(outer_key.clone());
        state.session = Some(blazer_core::SessionIndexEntry {
            id: "inner-session-index-id".to_string(), // deliberately different
            title: None,
            preview: None,
            project_dir: None,
            agent_slug: None,
            model: None,
            provider_id: None,
            parent_session_id: None,
            origin: None,
            created_at: "2026-01-01T00:00:00Z".into(),
            last_updated: "2026-01-01T00:00:00Z".into(),
        });
        app.sessions.insert(outer_key.clone(), state);
        app.active_session_id = Some(outer_key.clone());

        // Routed by the outer map key (the fix): delivered.
        app.handle_session_agent_message(
            &outer_key,
            AgentMessage::SkillNotice { text: "hi".into() },
        );
        let delivered = app
            .active_session()
            .is_some_and(|s| s.messages.iter().any(|m| m.content == "hi"));
        assert!(
            delivered,
            "routing by the outer map key must be delivered, not dropped"
        );
    }

    #[test]
    fn routing_by_inner_session_id_reaches_the_outer_panel() {
        // Runtime/mailbox addressing uses the canonical session id stored in
        // SessionIndexEntry, while the TUI map may still use an outer panel key.
        let mut app = App::default();
        let outer_key = "outer-map-key-2".to_string();
        let mut state = session_state::TuiSessionState::new(outer_key.clone());
        state.session = Some(blazer_core::SessionIndexEntry {
            id: "inner-session-index-id-2".to_string(),
            title: None,
            preview: None,
            project_dir: None,
            agent_slug: None,
            model: None,
            provider_id: None,
            parent_session_id: None,
            origin: None,
            created_at: "2026-01-01T00:00:00Z".into(),
            last_updated: "2026-01-01T00:00:00Z".into(),
        });
        app.sessions.insert(outer_key.clone(), state);
        app.active_session_id = Some(outer_key);

        app.handle_session_agent_message(
            "inner-session-index-id-2",
            AgentMessage::SkillNotice { text: "hi".into() },
        );
        let delivered = app
            .active_session()
            .is_some_and(|s| s.messages.iter().any(|m| m.content == "hi"));
        assert!(
            delivered,
            "canonical session ids must route to their TUI panel"
        );
    }
}

#[cfg(test)]
mod repetition_stop_display_tests {
    use super::*;

    /// A turn the repetition brake ended: the reply streamed, its batch was
    /// refused and reported as not run, then the notice came. The notice must
    /// follow the sealed reply, and the refused call must not read as a success.
    #[test]
    fn a_stop_notice_lands_after_the_reply_and_the_refused_call_is_not_ok() {
        let mut app = App::default();
        let sid = app.active_session_id.clone().expect("default session");
        app.sessions.get_mut(&sid).unwrap().mode = "yolo".into();
        let notice = "Turno detenido: prueba".to_string();

        app.handle_session_agent_message(
            &sid,
            AgentMessage::ResponseChunk("Voy a editar.".into()),
        );
        app.handle_session_agent_message(
            &sid,
            AgentMessage::ToolNotRun {
                tool_id: "edit-1".into(),
                tool_name: "edit_file".into(),
                args: serde_json::json!({"path": "a.txt", "old_string": "x", "new_string": "y"}),
                reason: "Not run: this turn ended".into(),
            },
        );
        app.handle_session_agent_message(
            &sid,
            AgentMessage::TurnStopped {
                text: notice.clone(),
            },
        );

        let session = &app.sessions[&sid];
        assert!(
            session.streaming_response.is_none(),
            "the streamed reply is sealed by the notice"
        );
        let reply_at = session
            .messages
            .iter()
            .position(|m| matches!(m.role, MessageRole::Assistant) && m.content == "Voy a editar.")
            .expect("the reply is kept as its own message");
        let notice_at = session
            .messages
            .iter()
            .position(|m| m.content == notice)
            .expect("the notice is shown");
        assert!(
            reply_at < notice_at,
            "the notice follows the reply it closes: reply at {reply_at}, notice at {notice_at}"
        );
        // A tool request seals the text streamed before it, so the call sits in
        // the message that follows the reply, still ahead of the notice.
        let (tool_at, tool) = session
            .messages
            .iter()
            .enumerate()
            .find_map(|(i, m)| m.tools.iter().find(|t| t.id == "edit-1").map(|t| (i, t)))
            .expect("the refused call is shown in the transcript");
        assert!(
            reply_at < tool_at && tool_at < notice_at,
            "the call sits between the reply and the notice: {reply_at} {tool_at} {notice_at}"
        );
        assert!(
            !matches!(tool.status, ToolStatus::Success { .. }),
            "a call that did not run is not shown as ok: {:?}",
            tool.status
        );
        assert!(
            session.pending_approvals.is_empty(),
            "a call that did not run is never offered for approval"
        );
    }

    /// A notice that is not the end of a turn (a skill proposal, say) arrives
    /// mid-reply. It must not close the reply: the text that follows still
    /// belongs to it.
    #[test]
    fn an_ordinary_notice_mid_reply_does_not_split_the_reply() {
        let mut app = App::default();
        let sid = app.active_session_id.clone().expect("default session");
        app.handle_session_agent_message(&sid, AgentMessage::ResponseChunk("Sigo".into()));
        app.handle_session_agent_message(
            &sid,
            AgentMessage::SkillNotice {
                text: "aviso".into(),
            },
        );
        app.handle_session_agent_message(&sid, AgentMessage::ResponseChunk(" pensando".into()));

        let session = &app.sessions[&sid];
        let stream = session
            .streaming_response
            .as_ref()
            .expect("the reply is still streaming");
        assert_eq!(stream.content, "Sigo pensando");
        assert!(
            session.messages.iter().all(|m| m.content != "Sigo"),
            "the reply was not sealed early"
        );
    }
}

#[cfg(test)]
mod swarm_member_transcript_tests {
    use super::*;

    // ROADMAP 2026-07-05 idea: a session born from a subagent spawn should
    // open with the parent's prompt as its first message, so reading the
    // panel feels like a normal conversation from the start (previously the
    // transcript began abruptly with the child's own output).
    #[test]
    fn swarm_member_transcript_opens_with_the_parents_objective() {
        let mut app = App::default();
        let parent_id = app.active_session_id.clone().unwrap();

        app.handle_session_agent_message(
            &parent_id,
            AgentMessage::SwarmMemberAdded {
                session_id: "child-1".into(),
                agent_type: "explore".into(),
                objective: "Investiga el módulo de scroll y reporta hallazgos".into(),
                name: None,
                label: None,
            },
        );

        let child = app.sessions.get("child-1").expect("child session created");
        let first = child
            .messages
            .first()
            .expect("transcript must not start empty");
        assert!(matches!(first.role, MessageRole::User));
        assert_eq!(
            first.content,
            "Investiga el módulo de scroll y reporta hallazgos"
        );
    }
}

#[cfg(test)]
mod swarm_panel_lifecycle_tests {
    use super::*;

    fn spawn_member(app: &mut App, parent_id: &str, child_id: &str) {
        app.handle_session_agent_message(
            parent_id,
            AgentMessage::SwarmMemberAdded {
                session_id: child_id.into(),
                agent_type: "explore".into(),
                objective: "do the thing".into(),
                name: None,
                label: None,
            },
        );
    }

    /// Give a member a finished tool card, so it counts as having done work.
    fn note_tool_use(app: &mut App, child_id: &str) {
        if let Some(child) = app.sessions.get_mut(child_id) {
            child.messages.push(blazer_common::ChatMessage {
                id: "tool-card".into(),
                role: MessageRole::Assistant,
                content: String::new(),
                thinking: None,
                tools: vec![blazer_common::ToolExecution {
                    id: "read-1".into(),
                    tool_name: "read_file".into(),
                    args: serde_json::json!({"path": "a"}),
                    status: ToolStatus::Success { duration_ms: 1 },
                    result: Some(blazer_common::ToolExecutionResult {
                        success: true,
                        output: "contenido".into(),
                        error: None,
                        metadata: Default::default(),
                    }),
                }],
                attachments: vec![],
                kind: None,
                timestamp: chrono::Utc::now(),
            });
        }
    }

    fn complete_turn(app: &mut App, child_id: &str) {
        app.handle_session_agent_message(
            child_id,
            AgentMessage::ResponseComplete {
                estimated_prompt_tokens: 0,
                tokens_used: 10,
                duration_ms: 5,
                estimated_context_tokens: 100,
                max_context_tokens: 1000,
                compaction_trigger_tokens: 900,
                last_input_tokens: 10,
                last_output_tokens: 5,
                turn_input_tokens: 10,
                turn_output_tokens: 5,
                turn_cached_input_tokens: None,
                turn_cache_write_input_tokens: None,
                finish_reason: None,
            },
        );
    }

    /// A turn woken by a background notice is a turn: the reply the
    /// coordinator had written is closed, and what it writes on waking gets a
    /// message of its own. Left open, the second turn's reasoning and text
    /// were painted inside the previous message (17:18→17:19, Qwen swarm).
    #[test]
    fn a_turn_woken_by_a_sub_agent_result_opens_its_own_message() {
        let mut app = App::default();
        let coord = app.active_session_id.clone().expect("default session");
        spawn_member(&mut app, &coord, "child-1");
        complete_turn(&mut app, "child-1");

        // The answer the person read before the member finished.
        app.handle_session_agent_message(
            &coord,
            AgentMessage::ThinkingChunk("Primero lo pienso.".into()),
        );
        app.handle_session_agent_message(
            &coord,
            AgentMessage::ResponseChunk("Primera respuesta.".into()),
        );

        // The member's result arrives and wakes the coordinator.
        app.handle_session_agent_message(
            &coord,
            AgentMessage::SubAgentResult {
                session_id: "child-1".into(),
                output: "encontré la causa".into(),
                status: "success".into(),
                tool_name: Some("sub_agent_result".into()),
            },
        );

        // The woken turn.
        app.handle_session_agent_message(
            &coord,
            AgentMessage::ThinkingChunk("Ahora lo segundo.".into()),
        );
        app.handle_session_agent_message(
            &coord,
            AgentMessage::ResponseChunk("Segunda respuesta.".into()),
        );

        let session = &app.sessions[&coord];
        let first = session
            .messages
            .iter()
            .find(|message| message.content.contains("Primera respuesta."))
            .expect("the first reply was closed into its own message");
        assert!(
            first
                .thinking
                .as_deref()
                .is_some_and(|thinking| thinking.contains("Primero lo pienso.")),
            "the first reply keeps its own reasoning: {first:?}"
        );
        let stream = session
            .streaming_response
            .as_ref()
            .expect("the woken turn is still streaming");
        assert!(stream.content.contains("Segunda respuesta."));
        assert!(
            !stream.content.contains("Primera respuesta."),
            "the woken turn wrote inside the previous message: {:?}",
            stream.content
        );
        assert_eq!(
            session
                .messages
                .iter()
                .filter(|message| {
                    matches!(message.role, MessageRole::Assistant)
                        && !message.content.trim().is_empty()
                })
                .count(),
            1,
            "one settled answer; the second is still being written"
        );
    }

    /// A member that finished without calling a single tool: the card says
    /// so, as a fact. It used to say a bare «Success» over two sentences of
    /// intent. It is NOT painted as a failure: whether prose alone is a real
    /// report (a design opinion) or empty intent cannot be told from the
    /// outside, and a red card on a good answer would be a lie of its own
    /// (review 14-11).
    #[test]
    fn a_member_that_used_no_tool_says_so_without_being_called_a_failure() {
        let mut app = App::default();
        let coord = app.active_session_id.clone().expect("default session");
        spawn_member(&mut app, &coord, "child-1");
        // What the member wrote: intention only, no tool was ever requested.
        app.handle_session_agent_message(
            "child-1",
            AgentMessage::ResponseChunk(
                "Voy a revisar el encargo. Estado concreto: todavía nada.".into(),
            ),
        );
        complete_turn(&mut app, "child-1");

        app.handle_session_agent_message(
            &coord,
            AgentMessage::SubAgentResult {
                session_id: "child-1".into(),
                output: "Voy a revisar el encargo. Estado concreto: todavía nada.".into(),
                status: "success".into(),
                tool_name: Some("sub_agent_result".into()),
            },
        );

        let card = app.sessions[&coord]
            .messages
            .last()
            .and_then(|message| message.tools.first())
            .expect("the result card")
            .clone();
        assert!(
            matches!(card.status, ToolStatus::Success { .. }),
            "prose without tools is not proof of failure: {:?}",
            card.status
        );
        let summary = crate::tui::render::utils::tool_card_summary(&card.tool_name, &card.args);
        assert!(
            summary.contains("sin usar herramientas"),
            "the card must say the member used no tool: {summary}"
        );
    }

    /// A member that did work still reads as a success.
    #[test]
    fn a_member_that_used_a_tool_is_still_success() {
        let mut app = App::default();
        let coord = app.active_session_id.clone().expect("default session");
        spawn_member(&mut app, &coord, "child-2");
        note_tool_use(&mut app, "child-2");
        app.handle_session_agent_message(
            &coord,
            AgentMessage::SubAgentResult {
                session_id: "child-2".into(),
                output: "leí el fichero".into(),
                status: "success".into(),
                tool_name: Some("sub_agent_result".into()),
            },
        );

        let card = app.sessions[&coord]
            .messages
            .last()
            .and_then(|message| message.tools.first())
            .expect("the result card");
        assert!(
            matches!(card.status, ToolStatus::Success { .. }),
            "a member that used tools reported: {:?}",
            card.status
        );
    }

    /// The core chooses the name at birth and says it in the spawn message;
    /// the TUI keeps that name, and it is the same one the list/title show.
    #[test]
    fn the_core_chosen_name_reaches_the_panel() {
        let mut app = App::default();
        let parent = app.active_session_id.clone().expect("default session");
        app.handle_session_agent_message(
            &parent,
            AgentMessage::SwarmMemberAdded {
                session_id: "child-named".into(),
                agent_type: "explore".into(),
                objective: "Revisa el gestor de correo y reporta".into(),
                name: Some("mote".into()),
                label: Some("persistencia".into()),
            },
        );

        let child = &app.sessions["child-named"];
        assert_eq!(
            child.sub_agent_name.as_deref(),
            Some("mote"),
            "the identifier stays lowercase: it is also an address"
        );
        assert_eq!(
            child.session.as_ref().and_then(|s| s.title.as_deref()),
            Some("Mote · persistencia — Revisa el gestor de correo y reporta"),
            "el nombre y la etiqueta del encargo, al lado y en ese orden"
        );
        assert_eq!(
            child.agent_type_name.as_deref(),
            Some("explore"),
            "y el tipo de agente no se pierde por enseñar la etiqueta"
        );
    }

    // PARTE 1 spec: a member's panel shows while it runs, disappears when the
    // turn ends, and the session state is preserved in memory (never deleted).
    #[test]
    fn member_is_live_from_spawn_until_turn_end_and_state_is_preserved() {
        let mut app = App::default();
        let parent_id = app.active_session_id.clone().unwrap();
        spawn_member(&mut app, &parent_id, "child-1");

        // Live from birth (before the first chunk/tool event arrives).
        assert_eq!(app.live_sub_agents_ordered(), vec!["child-1".to_string()]);

        complete_turn(&mut app, "child-1");

        assert!(
            app.live_sub_agents_ordered().is_empty(),
            "an idle member must drop out of the visible panel set"
        );
        let child = app
            .sessions
            .get("child-1")
            .expect("state must be preserved");
        assert!(!child.messages.is_empty(), "transcript must be kept");
        assert!(!child.sub_agent_turn_active);
    }

    // PARTE 1 spec: a live-idle member woken by an injection gets its panel
    // back, context intact — the re-wake is detected from ANY bridge activity,
    // including a tool-first turn (native FC) that emits no text chunk.
    #[test]
    fn idle_member_reappears_on_new_activity_chunk_or_tool_request() {
        let mut app = App::default();
        let parent_id = app.active_session_id.clone().unwrap();
        spawn_member(&mut app, &parent_id, "child-1");
        spawn_member(&mut app, &parent_id, "child-2");
        complete_turn(&mut app, "child-1");
        complete_turn(&mut app, "child-2");
        assert!(app.live_sub_agents_ordered().is_empty());

        // Re-wake with a text chunk.
        app.handle_session_agent_message("child-1", AgentMessage::ResponseChunk("hi".into()));
        assert_eq!(app.live_sub_agents_ordered(), vec!["child-1".to_string()]);

        // Re-wake tool-first: ToolRequest arrives before any chunk (native FC).
        app.handle_session_agent_message(
            "child-2",
            AgentMessage::ToolRequest {
                tool_id: "t-1".into(),
                tool_name: "bash".into(),
                args: serde_json::json!({"command": "ls"}),
                requires_approval: true,
                risk_warning: None,
                preview: None,
                review_note: None,
            },
        );
        assert!(
            app.sessions
                .get("child-2")
                .is_some_and(|s| s.sub_agent_turn_active),
            "a ToolRequest must also mark the member live (tool-first turn)"
        );
    }

    fn lifecycle_event(
        from: &blazer_core::AgentSessionId,
        to: &blazer_core::AgentSessionId,
        kind: blazer_core::AgentEventKind,
    ) -> blazer_core::AgentEventEnvelope {
        blazer_core::AgentEventEnvelope {
            version: 1,
            event_id: blazer_core::AgentEventId::new(),
            swarm_id: None,
            from: blazer_core::AgentEndpoint {
                kind: blazer_core::EndpointKind::Agent,
                session_id: Some(from.clone()),
                display_name: Some("mote".into()),
                role: Some("explore".into()),
            },
            to_session_id: to.clone(),
            kind,
            body: String::new(),
            description: None,
            correlation_id: None,
            reason: None,
            wake_policy: blazer_core::WakePolicy::NeverWake,
            created_at: chrono::Utc::now(),
            sequence: 1,
        }
    }

    /// `swarm_close` on a member with a tool in flight: the panel used to keep
    /// saying «explore · mote 322m» for hours, because the two lifecycle
    /// events never cleared the live flags and no turn-end event followed.
    #[test]
    fn a_closed_member_with_a_tool_in_flight_leaves_the_panel() {
        let mut app = App::default();
        let parent = app.active_session_id.clone().expect("default session");
        let child = blazer_core::AgentSessionId::new();
        spawn_member(&mut app, &parent, child.as_str());
        app.sessions.get_mut(child.as_str()).unwrap().streaming_response =
            Some(StreamingResponse::new());
        app.handle_session_agent_message(
            child.as_str(),
            AgentMessage::ToolRequest {
                tool_id: "read-1".into(),
                tool_name: "read_file".into(),
                args: serde_json::json!({"path": "session-registry.ts"}),
                requires_approval: false,
                risk_warning: None,
                preview: None,
                review_note: None,
            },
        );
        assert_eq!(app.live_sub_agents_ordered(), vec![child.to_string()]);

        let parent_id: blazer_core::AgentSessionId = parent.parse().unwrap();
        app.handle_session_agent_message(
            child.as_str(),
            AgentMessage::SwarmEvent {
                event: lifecycle_event(&child, &parent_id, blazer_core::AgentEventKind::Closed),
                status: blazer_core::AgentLifecycleStatus::Closing,
            },
        );
        app.handle_session_agent_message(
            child.as_str(),
            AgentMessage::SwarmEvent {
                event: lifecycle_event(&child, &parent_id, blazer_core::AgentEventKind::Closed),
                status: blazer_core::AgentLifecycleStatus::Closed,
            },
        );

        assert!(
            app.live_sub_agents_ordered().is_empty(),
            "a closed member must leave the panel"
        );
        let state = &app.sessions[child.as_str()];
        assert!(
            state.streaming_response.is_none(),
            "the tool card must have settled into its message"
        );
        assert!(
            state
                .messages
                .iter()
                .any(|message| message.tools.iter().any(|tool| tool.id == "read-1")),
            "the in-flight tool is preserved, not thrown away with the stream"
        );
    }

    /// The close notices reached the coordinator panel as raw
    /// `[closing]\n<agent_event …>` and landed ABOVE tool cards that had
    /// finished a second earlier, in a message with no timestamp. They are a
    /// readable status line, and the open reply is closed before them.
    #[test]
    fn close_notices_are_readable_and_come_after_the_tool_cards() {
        let mut app = App::default();
        let parent = app.active_session_id.clone().expect("default session");
        let parent_id: blazer_core::AgentSessionId = parent.parse().unwrap();
        let child = blazer_core::AgentSessionId::new();

        // The coordinator has a tool card streaming.
        app.sessions.get_mut(&parent).unwrap().streaming_response = Some(StreamingResponse::new());
        app.handle_session_agent_message(
            &parent,
            AgentMessage::ToolRequest {
                tool_id: "read-coord".into(),
                tool_name: "read_file".into(),
                args: serde_json::json!({"path": "a"}),
                requires_approval: false,
                risk_warning: None,
                preview: None,
                review_note: None,
            },
        );

        app.handle_session_agent_message(
            &parent,
            AgentMessage::SwarmEvent {
                event: lifecycle_event(&child, &parent_id, blazer_core::AgentEventKind::Closed),
                status: blazer_core::AgentLifecycleStatus::Closing,
            },
        );

        let session = &app.sessions[&parent];
        assert!(
            session.streaming_response.is_none(),
            "the reply must settle before the notice"
        );
        let cards_at = session
            .messages
            .iter()
            .position(|message| message.tools.iter().any(|tool| tool.id == "read-coord"))
            .expect("tool card in its message");
        let notice_at = session
            .messages
            .iter()
            .position(|message| message.content.contains("Cerrando este agente"))
            .expect("readable closing notice");
        assert!(
            cards_at < notice_at,
            "the cards came before the close: {cards_at} vs {notice_at}"
        );
        assert!(
            !session.messages[notice_at].content.contains("<agent_event"),
            "the notice must not be raw XML: {}",
            session.messages[notice_at].content
        );

        app.handle_session_agent_message(
            &parent,
            AgentMessage::SwarmEvent {
                event: lifecycle_event(&child, &parent_id, blazer_core::AgentEventKind::Closed),
                status: blazer_core::AgentLifecycleStatus::Closed,
            },
        );
        let last = app.sessions[&parent].messages.last().unwrap();
        assert_eq!(last.content, "El coordinador cerró este agente");
        assert!(!last.content.contains("<agent_event"));
    }

    #[test]
    fn background_subagent_tool_request_does_not_reset_active_approval_choice() {
        let mut app = App::default();
        let parent_id = app.active_session_id.clone().unwrap();
        spawn_member(&mut app, &parent_id, "child-1");
        app.approval_selected = 2;

        app.handle_session_agent_message(
            "child-1",
            AgentMessage::ToolRequest {
                tool_id: "child-tool-1".into(),
                tool_name: "bash".into(),
                args: serde_json::json!({"command": "ls"}),
                requires_approval: false,
                risk_warning: None,
                preview: None,
                review_note: None,
            },
        );

        assert_eq!(app.approval_selected, 2);
    }

    #[test]
    fn active_tool_request_resets_selection_for_its_new_approval() {
        let mut app = App::default();
        let parent_id = app.active_session_id.clone().unwrap();
        app.approval_selected = 2;

        app.handle_session_agent_message(
            &parent_id,
            AgentMessage::ToolRequest {
                tool_id: "active-tool-1".into(),
                tool_name: "bash".into(),
                args: serde_json::json!({"command": "ls"}),
                requires_approval: true,
                risk_warning: None,
                preview: None,
                review_note: None,
            },
        );

        assert_eq!(app.approval_selected, 0);
    }

    // PARTE 1 spec: a crashed member's panel disappears too.
    #[test]
    fn errored_member_drops_out_of_the_visible_set() {
        let mut app = App::default();
        let parent_id = app.active_session_id.clone().unwrap();
        spawn_member(&mut app, &parent_id, "child-1");
        assert_eq!(app.live_sub_agents_ordered().len(), 1);

        app.handle_session_agent_message(
            "child-1",
            AgentMessage::Error {
                message: "boom".into(),
            },
        );

        assert!(app.live_sub_agents_ordered().is_empty());
        let child = app.sessions.get("child-1").expect("state preserved");
        assert!(child.agent_errored);
        assert!(!child.sub_agent_turn_active);
    }

    // PARTE 1 spec: swarm_close hides the member's panel (its transcript
    // stays in memory; the member just leaves the live set).
    #[test]
    fn completed_swarm_close_hides_the_target_member() {
        let mut app = App::default();
        let parent_id = app.active_session_id.clone().unwrap();
        spawn_member(&mut app, &parent_id, "child-1");
        assert_eq!(app.live_sub_agents_ordered().len(), 1);

        // The coordinator ran swarm_close(session_id=child-1); the completion
        // arrives tagged with the COORDINATOR's session id.
        if let Some(coord) = app.sessions.get_mut(&parent_id) {
            coord.active_tool_catalog.insert(
                "tc-close".to_string(),
                ToolStub {
                    tool_name: "swarm_close".to_string(),
                    args: serde_json::json!({"session_id": "child-1"}),
                },
            );
        }
        app.handle_session_agent_message(
            &parent_id,
            AgentMessage::ToolCompleted {
                tool_id: "tc-close".into(),
                result: blazer_core::protocol::ToolResult {
                    success: true,
                    output: "closed".into(),
                    error: None,
                },
                parent_tool_id: None,
            },
        );

        assert!(
            app.live_sub_agents_ordered().is_empty(),
            "a closed member must leave the visible panel set"
        );
        assert!(
            app.sessions.contains_key("child-1"),
            "the closed member's state must stay in memory"
        );
    }

    /// A normal async sub-agent may fall back to a `SubAgentResult` bridge event
    /// after its parent turn has gone away. That result still wakes the parent;
    /// swarm completions use the durable typed mailbox instead.
    #[test]
    fn member_result_wakes_an_idle_coordinator() {
        let mut app = App::default();
        let coord = app.active_session_id.clone().expect("default session");
        spawn_member(&mut app, &coord, "child-1");
        complete_turn(&mut app, "child-1");

        // Coordinator must look idle for the wake path to apply.
        let s = app.sessions.get(&coord).expect("coordinator session");
        assert!(
            !s.is_agent_running && s.agent_host_tx.is_none(),
            "precondition: coordinator is idle"
        );

        let q_before = app.targeted_wakes.len();
        app.handle_session_agent_message(
            &coord,
            AgentMessage::SubAgentResult {
                session_id: "child-1".into(),
                output: "found the root cause".into(),
                status: "success".into(),
                tool_name: Some("sub_agent_result".into()),
            },
        );

        assert!(
            app.targeted_wakes.len() > q_before,
            "an idle coordinator must receive a session-targeted wake when a member result arrives"
        );
    }

    // The row for a finished sub-agent said "Async sub-agent result · <id> ·
    // Async sub-agent result", in English, and never who had answered.
    #[test]
    fn a_sub_agent_result_row_is_in_spanish_names_the_agent_and_repeats_nothing() {
        let mut app = App::default();
        let coord = app.active_session_id.clone().expect("default session");
        spawn_member(&mut app, &coord, "child-1");
        note_tool_use(&mut app, "child-1");
        app.sessions.get_mut("child-1").unwrap().sub_agent_name = Some("Fenix".into());

        app.handle_session_agent_message(
            &coord,
            AgentMessage::SubAgentResult {
                session_id: "child-1".into(),
                output: "done".into(),
                status: "success".into(),
                tool_name: Some("sub_agent_result".into()),
            },
        );

        let tool = app.sessions[&coord]
            .messages
            .last()
            .and_then(|m| m.tools.first())
            .expect("the result row")
            .clone();
        let summary = crate::tui::render::utils::tool_card_summary(&tool.tool_name, &tool.args);
        assert_eq!(
            summary,
            "Resultado de un sub-agente asíncrono · Fenix · child-1"
        );
    }

    // Y el dueño quiere la etiqueta del encargo al lado del nombre: «Fenix ·
    // persistencia» (lote 226).
    #[test]
    fn a_members_label_reads_beside_its_name_in_the_result_row() {
        let mut app = App::default();
        let coord = app.active_session_id.clone().expect("default session");
        spawn_member(&mut app, &coord, "child-1");
        note_tool_use(&mut app, "child-1");
        {
            let child = app.sessions.get_mut("child-1").unwrap();
            child.sub_agent_name = Some("Fenix".into());
            child.sub_agent_label = Some("persistencia".into());
        }

        app.handle_session_agent_message(
            &coord,
            AgentMessage::SubAgentResult {
                session_id: "child-1".into(),
                output: "done".into(),
                status: "success".into(),
                tool_name: Some("sub_agent_result".into()),
            },
        );

        let tool = app.sessions[&coord]
            .messages
            .last()
            .and_then(|m| m.tools.first())
            .expect("the result row")
            .clone();
        let summary = crate::tui::render::utils::tool_card_summary(&tool.tool_name, &tool.args);
        assert_eq!(
            summary,
            "Resultado de un sub-agente asíncrono · Fenix · persistencia · child-1",
            "el nombre, la etiqueta del encargo y de quién es la sesión"
        );
    }

    #[test]
    fn member_result_wake_never_changes_focus() {
        let mut app = App::default();
        let coord = app.active_session_id.clone().expect("default session");
        let focused = "focused-session".to_string();
        app.sessions.insert(
            focused.clone(),
            session_state::TuiSessionState::new(focused.clone()),
        );
        app.active_session_id = Some(focused.clone());

        app.handle_session_agent_message(
            &coord,
            AgentMessage::SubAgentResult {
                session_id: "child-1".into(),
                output: "finished".into(),
                status: "success".into(),
                tool_name: Some("sub_agent_result".into()),
            },
        );

        assert_eq!(app.active_session_id.as_deref(), Some(focused.as_str()));
    }

    #[test]
    fn typed_lifecycle_updates_the_member_without_copying_parent_mail_into_it() {
        let mut app = App::default();
        let parent = app.active_session_id.clone().expect("default session");
        let child = blazer_core::AgentSessionId::new();
        spawn_member(&mut app, &parent, child.as_str());
        let before = app.sessions[child.as_str()].messages.len();
        let parent_id: blazer_core::AgentSessionId = parent.parse().unwrap();
        let now = chrono::Utc::now();
        let completion = blazer_core::AgentEventEnvelope {
            version: 1,
            event_id: blazer_core::AgentEventId::new(),
            swarm_id: None,
            from: blazer_core::AgentEndpoint {
                kind: blazer_core::EndpointKind::Agent,
                session_id: Some(child.clone()),
                display_name: Some("worker".into()),
                role: Some("execute".into()),
            },
            to_session_id: parent_id,
            kind: blazer_core::AgentEventKind::Completion,
            body: "final report".into(),
            description: None,
            correlation_id: None,
            reason: None,
            wake_policy: blazer_core::WakePolicy::IfIdleStartTurn,
            created_at: now,
            sequence: 1,
        };

        app.handle_session_agent_message(
            child.as_str(),
            AgentMessage::SwarmEvent {
                event: completion,
                status: blazer_core::AgentLifecycleStatus::Idle,
            },
        );

        let state = &app.sessions[child.as_str()];
        assert_eq!(
            state.swarm_lifecycle,
            Some(blazer_core::AgentLifecycleStatus::Idle)
        );
        assert!(!state.sub_agent_turn_active);
        assert_eq!(
            state.messages.len(),
            before,
            "the child already streamed its report; parent-addressed mail is lifecycle only here"
        );
    }
}

#[cfg(test)]
mod delivered_message_rollover_tests {
    use super::*;

    /// 2026-11-03: a reminder reached the model mid-turn, and the next call's
    /// thinking and text were glued onto the reply before it ("Keep it
    /// tight.The user says…", "…apagada.Compruebo el estado").
    #[test]
    fn what_follows_a_delivered_message_is_a_reply_of_its_own() {
        let mut app = App::default();
        let id = app.active_session_id.clone().unwrap();
        let before = app.active_session().unwrap().messages.len();
        app.handle_session_agent_message(&id, AgentMessage::ThinkingChunk("Keep it tight.".into()));
        app.handle_session_agent_message(&id, AgentMessage::ResponseChunk("Primera.".into()));
        app.handle_session_agent_message(&id, AgentMessage::UserMessageDelivered { id: None });
        app.handle_session_agent_message(&id, AgentMessage::ThinkingChunk("The user says".into()));
        app.handle_session_agent_message(&id, AgentMessage::ResponseChunk("Segunda.".into()));

        let session = app.active_session().unwrap();
        let sealed = &session.messages[before..];
        assert_eq!(sealed.len(), 1, "the first reply was closed");
        assert_eq!(sealed[0].content, "Primera.");
        let open = session
            .streaming_response
            .as_ref()
            .expect("the second one streams");
        assert_eq!(open.content, "Segunda.");
        assert_eq!(open.thinking, "The user says");
    }

    /// 16-12-2026: the model answered a message from another session that the
    /// person had never seen on the screen.
    #[test]
    fn a_message_of_another_session_is_shown_between_the_two_replies() {
        let mut app = App::default();
        let id = app.active_session_id.clone().unwrap();
        let before = app.active_session().unwrap().messages.len();
        let kind = blazer_core::peer_sessions::peer_kind_for("casa/fix-build");
        app.handle_session_agent_message(&id, AgentMessage::ResponseChunk("Primera.".into()));
        app.handle_session_agent_message(
            &id,
            AgentMessage::PeerMessageRead {
                kind: kind.clone(),
                content: "traigo un parche".into(),
            },
        );
        app.handle_session_agent_message(&id, AgentMessage::ResponseChunk("Segunda.".into()));

        let session = app.active_session().unwrap();
        let shown = &session.messages[before..];
        assert_eq!(shown.len(), 2, "the reply and the message");
        assert_eq!(shown[0].content, "Primera.");
        assert_eq!(shown[1].content, "traigo un parche");
        assert_eq!(shown[1].kind.as_deref(), Some(kind.as_str()));
        assert_eq!(
            session.streaming_response.as_ref().unwrap().content,
            "Segunda."
        );
    }
}

#[cfg(test)]
mod compaction_same_session_tests {
    use super::*;

    #[test]
    fn compacted_keeps_active_session_and_appends_marker() {
        let mut app = App::default();
        let before_id = app.active_session_id.clone();
        let before_len = app.active_session().unwrap().messages.len();

        // Seed a few messages so we can verify they survive.
        let parent_id = before_id.clone().unwrap();
        app.handle_session_agent_message(&parent_id, AgentMessage::ResponseChunk("hello".into()));

        // Now dispatch Compacted with the SAME session id (no child).
        app.handle_session_agent_message(
            &parent_id,
            AgentMessage::Compacted {
                messages_compacted: 5,
                tokens_before: 1000,
                tokens_after: 200,
                part: 1,
                session_id: parent_id.clone(),
                summary: "session summary".to_string(),
                report: None,
            },
        );

        assert_eq!(app.active_session_id, before_id, "must NOT switch session");
        assert_eq!(
            app.active_session().unwrap().messages.len(),
            before_len + 1,
            "marker added to the same session"
        );
    }

    // Point 5 of the compaction redesign (2026-09-28): the header must
    // reflect `tokens_after` from the report the `Compacted` event carries,
    // never a stale pre-compaction count. Replaces the old
    // `emergency_compact_resets_stale_token_counters` test, which pinned the
    // client-side emergency-compaction function this task removes.
    #[test]
    fn compacted_report_replaces_stale_token_counters_with_tokens_after() {
        let mut app = App::default();
        app.last_input_tokens = 121_000;
        app.last_output_tokens = 4_000;
        app.last_response_tokens_used = 125_000;
        let session_id = app.active_session_id.clone().unwrap();

        app.handle_session_agent_message(
            &session_id,
            AgentMessage::Compacted {
                messages_compacted: 40,
                tokens_before: 121_000,
                tokens_after: 18_500,
                part: 1,
                session_id: session_id.clone(),
                summary: "resumen".to_string(),
                report: None,
            },
        );

        assert_eq!(
            app.last_input_tokens, 18_500,
            "header must show the post-compaction size, not zero and not the stale pre-compaction count"
        );
        assert_eq!(app.last_output_tokens, 0);
        assert_eq!(app.last_response_tokens_used, 18_500);
    }

    // Point 2: compaction must never clear, truncate or replace the visible
    // chat — only append exactly one marker.
    #[test]
    fn compacted_never_clears_or_replaces_existing_messages() {
        let mut app = App::default();
        let session_id = app.active_session_id.clone().unwrap();
        if let Some(s) = app.active_session_mut() {
            s.messages.push(ChatMessage::new_user("hola".to_string()));
            s.messages.push(ChatMessage::new_user("adios".to_string()));
        }
        let before = app.active_session().unwrap().messages.clone();

        app.handle_session_agent_message(
            &session_id,
            AgentMessage::Compacted {
                messages_compacted: 2,
                tokens_before: 900,
                tokens_after: 100,
                part: 1,
                session_id: session_id.clone(),
                summary: "resumen".into(),
                report: None,
            },
        );

        let after = &app.active_session().unwrap().messages;
        assert_eq!(after.len(), before.len() + 1, "exactly one marker appended");
        for (a, b) in before.iter().zip(after.iter()) {
            assert_eq!(
                a.id, b.id,
                "no pre-existing message may be reordered or replaced"
            );
        }
    }

    // Point 3: the collapsed marker must name the rung that ran and the
    // before/after token counts, for all three rungs, i18n'd.
    #[test]
    fn compacted_marker_names_the_rung_for_all_three_levels() {
        let cases = [
            (blazer_core::CompactionLevel::Auto, "resumen"),
            (blazer_core::CompactionLevel::Micro, "poda"),
            (blazer_core::CompactionLevel::Emergency, "emergencia"),
        ];
        for (rung, expect_fragment) in cases {
            let mut app = App::default();
            app.lang = crate::tui::i18n::lang_es();
            let session_id = app.active_session_id.clone().unwrap();
            let report = blazer_core::CompactionReport {
                rung,
                trigger: blazer_core::CompactionTrigger::Threshold,
                messages_before: 40,
                messages_after: 10,
                tokens_before: 180_000,
                tokens_after: 40_000,
                dropped: "detalle de lo descartado".to_string(),
                error: None,
            };
            app.handle_session_agent_message(
                &session_id,
                AgentMessage::Compacted {
                    messages_compacted: 30,
                    tokens_before: 180_000,
                    tokens_after: 40_000,
                    part: 1,
                    session_id: session_id.clone(),
                    summary: "resumen del contenido".into(),
                    report: Some(report),
                },
            );
            let marker = app.active_session().unwrap().messages.last().unwrap();
            assert!(
                marker.content.contains(expect_fragment),
                "rung {:?}: collapsed marker must name the rung, got {:?}",
                rung,
                marker.content
            );
            assert!(
                marker.content.contains("180"),
                "rung {:?}: must show the before-token count, got {:?}",
                rung,
                marker.content
            );
            assert!(
                marker.content.contains("detalle de lo descartado"),
                "rung {:?}: expanded body must show what the report says was dropped, got {:?}",
                rung,
                marker.content
            );
        }
    }

    // Legacy entries (no report) must keep rendering exactly as before.
    #[test]
    fn compacted_without_a_report_keeps_the_legacy_marker_shape() {
        let mut app = App::default();
        let session_id = app.active_session_id.clone().unwrap();
        app.handle_session_agent_message(
            &session_id,
            AgentMessage::Compacted {
                messages_compacted: 5,
                tokens_before: 1000,
                tokens_after: 200,
                part: 1,
                session_id: session_id.clone(),
                summary: "session summary".to_string(),
                report: None,
            },
        );
        let marker = app.active_session().unwrap().messages.last().unwrap();
        assert_eq!(marker.content, "[Compactado]\nsession summary");
    }

    // Lote 257: a compaction marker is folded by default — the person sees the
    // one-line rung/token summary, not the full summary text, and expands it
    // on demand. The Compacted handler must file the marker's id under
    // `collapsed_compaction` the moment it appends the marker.
    #[test]
    fn compacted_marker_starts_folded() {
        // Pin the config: absent means folded, whatever the machine's own
        // blazer-client.toml says.
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("blazer-client.toml");
        std::fs::write(&path, "[ui]\ntheme = \"default\"\n").unwrap();
        let _guard = crate::tui::config_paths::test_override::override_client_config_path(path);

        let mut app = App::default();
        app.lang = crate::tui::i18n::lang_es();
        let session_id = app.active_session_id.clone().unwrap();
        let report = blazer_core::CompactionReport {
            rung: blazer_core::CompactionLevel::Auto,
            trigger: blazer_core::CompactionTrigger::Manual,
            messages_before: 90,
            messages_after: 12,
            tokens_before: 25_700,
            tokens_after: 491,
            dropped: "78 mensajes reemplazados por un resumen".to_string(),
            error: None,
        };
        app.handle_session_agent_message(
            &session_id,
            AgentMessage::Compacted {
                messages_compacted: 78,
                tokens_before: 25_700,
                tokens_after: 491,
                part: 1,
                session_id: session_id.clone(),
                summary: "resumen largo de la conversación".into(),
                report: Some(report),
            },
        );
        let session = app.active_session().unwrap();
        let marker = session.messages.last().unwrap();
        assert!(
            session.collapsed_compaction.contains(&marker.id),
            "the marker must start folded: id {} not in collapsed_compaction",
            marker.id
        );
    }

    /// Lote 260: `[ui] compaction_expanded = true` starts the marker unfolded
    /// — the summary and the report are visible without a click.
    #[test]
    fn compacted_marker_starts_unfolded_when_the_config_says_so() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("blazer-client.toml");
        std::fs::write(&path, "[ui]\ncompaction_expanded = true\n").unwrap();
        let _guard = crate::tui::config_paths::test_override::override_client_config_path(path);

        let mut app = App::default();
        app.lang = crate::tui::i18n::lang_es();
        let session_id = app.active_session_id.clone().unwrap();
        let report = blazer_core::CompactionReport {
            rung: blazer_core::CompactionLevel::Auto,
            trigger: blazer_core::CompactionTrigger::Manual,
            messages_before: 90,
            messages_after: 12,
            tokens_before: 25_700,
            tokens_after: 36_100,
            dropped: "78 mensajes reemplazados por un resumen".to_string(),
            error: None,
        };
        app.handle_session_agent_message(
            &session_id,
            AgentMessage::Compacted {
                messages_compacted: 78,
                tokens_before: 25_700,
                tokens_after: 36_100,
                part: 1,
                session_id: session_id.clone(),
                summary: "resumen largo de la conversación".into(),
                report: Some(report),
            },
        );
        let session = app.active_session().unwrap();
        let marker = session.messages.last().unwrap();
        assert!(
            !session.collapsed_compaction.contains(&marker.id),
            "with compaction_expanded the marker must start unfolded: {}",
            marker.id
        );
    }

    /// Lote 260: right after a compaction the bar shows the estimated total
    /// the next call will read, marked with a «~», until a real count arrives.
    #[test]
    fn the_bar_marks_the_post_compaction_count_as_an_estimate_until_a_real_one_arrives() {
        let mut app = App::default();
        app.lang = crate::tui::i18n::lang_es();
        let session_id = app.active_session_id.clone().unwrap();
        let report = blazer_core::CompactionReport {
            rung: blazer_core::CompactionLevel::Auto,
            trigger: blazer_core::CompactionTrigger::Manual,
            messages_before: 90,
            messages_after: 12,
            tokens_before: 148_000,
            tokens_after: 36_100,
            dropped: "78 mensajes reemplazados por un resumen".to_string(),
            error: None,
        };
        app.handle_session_agent_message(
            &session_id,
            AgentMessage::Compacted {
                messages_compacted: 78,
                tokens_before: 148_000,
                tokens_after: 36_100,
                part: 1,
                session_id: session_id.clone(),
                summary: "resumen".into(),
                report: Some(report),
            },
        );
        let text = app.context_usage_text();
        assert!(
            text.contains("~36.1k"),
            "the post-compaction count is painted as an estimate: {text}"
        );

        // The next real call replaces the estimate and the «~» goes away.
        app.handle_session_agent_message(
            &session_id,
            AgentMessage::ResponseComplete {
                tokens_used: 120,
                duration_ms: 1000,
                estimated_context_tokens: 36_100,
                max_context_tokens: 262_144,
                compaction_trigger_tokens: 200_000,
                last_input_tokens: 36_400,
                last_output_tokens: 120,
                estimated_prompt_tokens: 0,
                turn_input_tokens: 36_400,
                turn_output_tokens: 120,
                turn_cached_input_tokens: None,
                turn_cache_write_input_tokens: None,
                finish_reason: Some("stop".into()),
            },
        );
        let text = app.context_usage_text();
        assert!(
            text.contains("36.4k") && !text.contains('~'),
            "a real count is painted without the estimate mark: {text}"
        );
    }

    /// Lote 260: the compaction notice is worded by the client, in the
    /// language of the screen — never as one bilingual string.
    #[test]
    fn the_compaction_notice_speaks_the_language_of_the_screen() {
        for (lang, expected, forbidden) in [
            (crate::tui::i18n::lang_es(), "conservó enteros", "Compaction kept"),
            (crate::tui::i18n::lang_en(), "Compaction kept", "conservó enteros"),
        ] {
            let mut app = App::default();
            app.lang = lang;
            let session_id = app.active_session_id.clone().unwrap();
            app.handle_session_agent_message(
                &session_id,
                AgentMessage::CompactionNotice {
                    kind: blazer_core::protocol::CompactionNoticeKind::TailCondensed {
                        stubbed_results: 30,
                        chars_removed: 12_000,
                    },
                },
            );
            let session = app.active_session().unwrap();
            let notice = session
                .messages
                .iter()
                .rev()
                .find(|message| message.content.contains("30"))
                .unwrap_or_else(|| panic!("a notice naming the 30 results: {:?}", session.messages));
            assert!(
                notice.content.contains(expected),
                "the notice speaks the screen's language: {}",
                notice.content
            );
            assert!(
                !notice.content.contains(forbidden),
                "and not the other one: {}",
                notice.content
            );
            assert!(
                !notice.content.contains(" / "),
                "never the bilingual join: {}",
                notice.content
            );
        }
    }
}

impl App {
    /// The words of a reminder the model has just read go into the transcript
    /// as the ordinary user message they are, after whatever the agent had
    /// written so far.
    fn deliver_queued_reminder(&mut self, session_id: &str, id: &str, is_active: bool) {
        // The queue is the session's: the reminder is looked up in the queue of
        // the session the agent reported it from, never in whichever panel is
        // in front (03-12).
        let Some((text, images)) = self
            .sessions
            .get(session_id)
            .and_then(|session| session.command_queue.take_reminder(id))
        else {
            return;
        };
        let follow_bottom = is_active && self.is_scrolled_to_bottom();
        let mut message = ChatMessage::new_user(text);
        message.attachments = Self::chat_image_attachments(&images);
        if let Some(session) = self.sessions.get_mut(session_id) {
            session.messages.push(message);
        }
        if follow_bottom {
            self.scroll_to_bottom();
        }
    }

    /// [`App::seal_streaming_message`], when there is something in the reply: a
    /// message has just reached the model and what it writes next answers that.
    fn close_the_open_reply(&mut self, session_id: &str, is_active: bool) {
        let open = self
            .sessions
            .get(session_id)
            .and_then(|s| s.streaming_response.as_ref())
            .is_some_and(|stream| {
                !stream.thinking.trim().is_empty()
                    || !stream.content.trim().is_empty()
                    || !stream.tool_results.is_empty()
            });
        if open {
            self.seal_streaming_message(session_id, is_active);
        }
    }

    /// Close the reply being streamed in `session_id`, so what the model writes
    /// next starts a reply of its own.
    pub(super) fn seal_streaming_message(&mut self, session_id: &str, is_active: bool) {
        if is_active {
            self.finalize_streaming_message();
            return;
        }
        let stream = self
            .sessions
            .get_mut(session_id)
            .and_then(|s| s.streaming_response.take());
        if let Some(stream) = stream {
            if let Some(s) = self.sessions.get_mut(session_id) {
                let id = uuid::Uuid::new_v4().to_string();
                s.collapsed_thinking.insert(id.clone());
                for tool in &stream.tool_results {
                    if !matches!(tool.status, ToolStatus::AwaitingApproval) {
                        s.collapsed_tools.insert(tool.id.clone());
                    }
                }
                s.messages.push(ChatMessage {
                    id,
                    role: MessageRole::Assistant,
                    content: stream.content,
                    thinking: if stream.thinking.is_empty() {
                        None
                    } else {
                        Some(stream.thinking)
                    },
                    tools: stream.tool_results,
                    attachments: vec![],
                    kind: None,
                    timestamp: chrono::Local::now().into(),
                });
                s.active_tool_catalog.clear();
                s.tool_start_times.clear();
            }
        }
    }
}

#[cfg(test)]
mod background_session_isolation_tests {
    use super::*;
    use crate::tui::session_state::TuiSessionState;
    use blazer_core::todo::{TodoItem, TodoPriority, TodoStatus};

    /// A top-level session with a generation in flight, as `handle_submit_kind`
    /// leaves it. The receiver is returned so the host channel stays open.
    fn start_running_generation(
        app: &mut App,
        key: &str,
    ) -> tokio::sync::mpsc::UnboundedReceiver<blazer_core::protocol::HostMessage> {
        let (host_tx, host_rx) = tokio::sync::mpsc::unbounded_channel();
        let s = app.sessions.get_mut(key).expect("session exists");
        s.is_agent_running = true;
        s.agent_host_tx = Some(host_tx);
        s.streaming_response = Some(StreamingResponse::new());
        app.status = AppStatus::Generating;
        host_rx
    }

    fn todo(title: &str) -> TodoItem {
        TodoItem {
            id: 1,
            title: title.into(),
            status: TodoStatus::Pending,
            priority: TodoPriority::Medium,
            created_at: 0,
            completed_at: None,
        }
    }

    #[test]
    fn slash_new_while_a_generation_runs_leaves_that_generation_in_its_own_session() {
        let mut app = App::default();
        let a = app.active_session_id.clone().expect("default session");
        let _host_rx = start_running_generation(&mut app, &a);

        app.handle_command("/new");

        let b = app.active_session_id.clone().expect("active session");
        assert_ne!(a, b, "/new must not reuse the running session's panel");

        // A's agent keeps streaming into A, even while B is the focused session.
        app.handle_session_agent_message(&a, AgentMessage::ResponseChunk("hola".into()));
        assert_eq!(
            app.sessions[&a]
                .streaming_response
                .as_ref()
                .map(|s| s.content.as_str()),
            Some("hola")
        );

        // B is clean and independent of A.
        let fresh = &app.sessions[&b];
        assert!(fresh.streaming_response.is_none(), "text leaked into B");
        assert!(fresh.messages.iter().all(|m| !m.content.contains("hola")));
        assert!(!fresh.is_agent_running);

        // A is still running and still reachable for steering and cancel.
        assert!(app.sessions[&a].is_agent_running);
        assert!(app.sessions[&a].agent_host_tx.is_some());
    }

    #[test]
    fn todo_update_lands_in_the_session_that_emitted_it() {
        let mut app = App::default();
        let a = app.active_session_id.clone().expect("default session");
        let b = "fresh-session".to_string();
        app.sessions
            .insert(b.clone(), TuiSessionState::new(b.clone()));
        app.active_session_id = Some(b.clone());

        app.handle_session_agent_message(
            &a,
            AgentMessage::TodoUpdated {
                items: vec![todo("tarea de A")],
            },
        );

        assert_eq!(app.sessions[&a].todos.len(), 1, "A lost its todo list");
        assert!(app.sessions[&b].todos.is_empty(), "A's todos leaked into B");
    }

    #[test]
    fn skill_notices_and_proposals_land_in_the_session_that_emitted_them() {
        let mut app = App::default();
        let a = app.active_session_id.clone().expect("default session");
        let b = "fresh-session".to_string();
        app.sessions
            .insert(b.clone(), TuiSessionState::new(b.clone()));
        app.active_session_id = Some(b.clone());

        app.handle_session_agent_message(
            &a,
            AgentMessage::SkillProposal {
                id: "P1".into(),
                name: "rune-gui-spike".into(),
                description: "descripcion de A".into(),
            },
        );
        app.handle_session_agent_message(
            &a,
            AgentMessage::SkillNotice {
                text: "aviso de A".into(),
            },
        );

        let a_messages = &app.sessions[&a].messages;
        assert!(
            a_messages
                .iter()
                .any(|m| m.content.contains("rune-gui-spike")),
            "A's skill proposal is missing from A"
        );
        assert!(a_messages.iter().any(|m| m.content == "aviso de A"));
        assert!(
            app.sessions[&b].messages.is_empty(),
            "A's skill proposal or notice leaked into B"
        );
    }

    #[test]
    fn compaction_events_land_in_the_session_that_compacted() {
        let mut app = App::default();
        let a = app.active_session_id.clone().expect("default session");
        let b = "fresh-session".to_string();
        app.sessions
            .insert(b.clone(), TuiSessionState::new(b.clone()));
        app.active_session_id = Some(b.clone());

        app.handle_session_agent_message(&a, AgentMessage::Compacting);
        assert!(app.sessions[&a].compacting_since.is_some());
        assert!(app.sessions[&b].compacting_since.is_none());

        app.handle_session_agent_message(
            &a,
            AgentMessage::Compacted {
                messages_compacted: 4,
                tokens_before: 90_000,
                tokens_after: 12_000,
                part: 1,
                session_id: a.clone(),
                summary: "resumen de A".into(),
                report: None,
            },
        );

        assert!(app.sessions[&a].compacting_since.is_none());
        assert!(
            app.sessions[&a]
                .messages
                .iter()
                .any(|m| m.content.contains("resumen de A")),
            "A's compaction marker is missing from A"
        );
        assert!(
            app.sessions[&b].messages.is_empty(),
            "A's compaction marker leaked into B"
        );
        // The focused session's header counters belong to B, so A's
        // post-compaction size must not overwrite them.
        assert_eq!(app.last_input_tokens, 0);
    }

    /// Lote 261 — a turn that ends while another session is in front must
    /// still get its naming attempt. Before, only the focused session's turn
    /// end ran one, so a session that did all its work in the background kept
    /// no title — the header showed its first message — until the person sent
    /// another message there.
    #[tokio::test]
    async fn a_turn_ending_in_the_background_still_gets_its_naming_attempt() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let mut app = App::default();
        let focused = app.active_session_id.clone().expect("default session");
        let key = "background-session".to_string();
        let inner_id = "background-inner-id".to_string();
        {
            let now = chrono::Utc::now().to_rfc3339();
            let mut state = TuiSessionState::new(key.clone());
            state.session = Some(blazer_core::SessionIndexEntry {
                id: inner_id.clone(),
                title: Some("Blazer Session".into()),
                preview: None,
                project_dir: None,
                agent_slug: None,
                model: None,
                provider_id: None,
                parent_session_id: None,
                origin: None,
                created_at: now.clone(),
                last_updated: now,
            });
            state.messages.push(ChatMessage {
                id: "m1".into(),
                role: MessageRole::User,
                content: "el encargo de la sesión B".into(),
                thinking: None,
                tools: vec![],
                attachments: vec![],
                kind: None,
                timestamp: chrono::Utc::now(),
            });
            let mut stream = StreamingResponse::new();
            stream.content = "la respuesta de B".into();
            state.streaming_response = Some(stream);
            app.sessions.insert(key.clone(), state);
        }
        // The other session stays in front while B's turn ends.
        assert_eq!(app.active_session_id.as_deref(), Some(focused.as_str()));

        app.handle_session_agent_message(
            &key,
            AgentMessage::ResponseComplete {
                tokens_used: 10,
                duration_ms: 5,
                estimated_context_tokens: 0,
                max_context_tokens: 0,
                compaction_trigger_tokens: 0,
                last_input_tokens: 0,
                estimated_prompt_tokens: 0,
                last_output_tokens: 0,
                turn_input_tokens: 0,
                turn_output_tokens: 0,
                turn_cached_input_tokens: None,
                turn_cache_write_input_tokens: None,
                finish_reason: None,
            },
        );

        assert!(
            app.session_metadata_inflight.contains(&inner_id),
            "the background session's turn end must start its naming attempt"
        );
        assert_eq!(
            app.session_title_attempts.get(&inner_id).copied(),
            Some(1),
            "the attempt is spent on the background session, not the focused one"
        );
        assert!(
            !app.session_metadata_inflight.contains(focused.as_str()),
            "the focused session did not run a turn: no attempt for it"
        );
    }
}

#[cfg(test)]
mod generation_split_tests {
    use super::*;

    fn answer(app: &mut App, sid: &str, thinking: &str, text: &str) {
        app.handle_session_agent_message(sid, AgentMessage::ThinkingChunk(thinking.into()));
        app.handle_session_agent_message(sid, AgentMessage::ResponseChunk(text.into()));
    }

    /// 29-11: two generations of one turn were on screen as a single message,
    /// with the second generation's first word welded to the first one's full
    /// stop («…lote 4.Bien el resultado…») and both reasonings in one block. It
    /// happened when a tool result came back and the model carried on.
    #[test]
    fn the_generation_after_a_tool_call_is_its_own_message_and_its_own_reasoning() {
        let mut app = App::default();
        let sid = app.active_session_id.clone().expect("default session");

        answer(&mut app, &sid, "Pienso el cierre.", "Cierro el lote 4.");
        app.handle_session_agent_message(
            &sid,
            AgentMessage::ToolRequest {
                tool_id: "t1".into(),
                tool_name: "bash".into(),
                args: serde_json::json!({"command": "ls"}),
                requires_approval: false,
                risk_warning: None,
                preview: None,
                review_note: None,
            },
        );
        app.handle_session_agent_message(
            &sid,
            AgentMessage::ToolCompleted {
                tool_id: "t1".into(),
                result: blazer_core::protocol::ToolResult::ok("a.txt"),
                parent_tool_id: None,
            },
        );
        app.handle_session_agent_message(
            &sid,
            AgentMessage::NewGeneration {
                round: 2,
                discards_previous: false,
                estimated_prompt_tokens: 0,
            },
        );
        answer(&mut app, &sid, "Ya lo tengo: respondo.", "Bien el resultado es 4.");
        app.handle_session_agent_message(
            &sid,
            AgentMessage::ResponseComplete {
                estimated_prompt_tokens: 0,
                tokens_used: 10,
                duration_ms: 5,
                estimated_context_tokens: 100,
                max_context_tokens: 1_048_576,
                compaction_trigger_tokens: 943_718,
                last_input_tokens: 8,
                last_output_tokens: 2,
                turn_input_tokens: 8,
                turn_output_tokens: 2,
                turn_cached_input_tokens: None,
                turn_cache_write_input_tokens: None,
                finish_reason: None,
            },
        );

        let messages = app.sessions[&sid].messages.clone();
        let rendered: Vec<&str> = messages.iter().map(|m| m.content.as_str()).collect();
        for message in &messages {
            assert!(
                !message.content.contains("lote 4.Bien"),
                "two generations were welded into one message: {message:?}"
            );
            let thinking = message.thinking.as_deref().unwrap_or("");
            assert!(
                !(thinking.contains("Pienso el cierre") && thinking.contains("Ya lo tengo")),
                "two generations were welded into one reasoning block: {message:?}"
            );
        }

        let first = messages
            .iter()
            .find(|m| m.content.contains("Cierro el lote 4."))
            .unwrap_or_else(|| panic!("the first generation's text is gone: {rendered:?}"));
        assert!(
            !first.content.contains("Bien el resultado"),
            "the second generation's text landed on the first message: {first:?}"
        );
        assert!(
            first
                .thinking
                .as_deref()
                .unwrap_or("")
                .contains("Pienso el cierre"),
            "the first generation's reasoning is not with its own text: {first:?}"
        );

        let second = messages
            .iter()
            .find(|m| m.content.contains("Bien el resultado"))
            .unwrap_or_else(|| panic!("the second generation's text is gone: {rendered:?}"));
        assert_ne!(first.id, second.id, "one message, two generations");
        assert!(
            second
                .thinking
                .as_deref()
                .unwrap_or("")
                .contains("Ya lo tengo"),
            "the second generation's reasoning is not in its own message: {second:?}"
        );
    }

    /// The same weld without a tool call in between: a steer, a retry, or a
    /// reply the repetition brake cut starts the next generation while the
    /// previous one's words are still the streaming message. The frame is the
    /// only thing that says so.
    #[test]
    fn a_generation_that_starts_while_the_last_one_is_still_on_screen_gets_its_own_message() {
        let mut app = App::default();
        let sid = app.active_session_id.clone().expect("default session");

        answer(&mut app, &sid, "Pienso el cierre.", "Cierro el lote 4.");
        app.handle_session_agent_message(
            &sid,
            AgentMessage::NewGeneration {
                round: 2,
                discards_previous: false,
                estimated_prompt_tokens: 0,
            },
        );
        answer(&mut app, &sid, "Ya lo tengo: respondo.", "Bien el resultado es 4.");
        app.handle_session_agent_message(
            &sid,
            AgentMessage::ResponseComplete {
                estimated_prompt_tokens: 0,
                tokens_used: 10,
                duration_ms: 5,
                estimated_context_tokens: 100,
                max_context_tokens: 1_048_576,
                compaction_trigger_tokens: 943_718,
                last_input_tokens: 8,
                last_output_tokens: 2,
                turn_input_tokens: 8,
                turn_output_tokens: 2,
                turn_cached_input_tokens: None,
                turn_cache_write_input_tokens: None,
                finish_reason: None,
            },
        );

        let messages = app.sessions[&sid].messages.clone();
        let rendered: Vec<&str> = messages.iter().map(|m| m.content.as_str()).collect();
        for message in &messages {
            assert!(
                !message.content.contains("lote 4.Bien"),
                "two generations were welded into one message: {message:?}"
            );
        }
        assert_eq!(messages.len(), 2, "one message per generation: {rendered:?}");
        assert_eq!(messages[0].content, "Cierro el lote 4.");
        assert_eq!(
            messages[0].thinking.as_deref(),
            Some("Pienso el cierre.")
        );
        assert_eq!(messages[1].content, "Bien el resultado es 4.");
        assert_eq!(
            messages[1].thinking.as_deref(),
            Some("Ya lo tengo: respondo.")
        );
    }
}

/// Lote 258 — the per-chunk «agent event received» line moved from debug to
/// trace. This test locks the measurement: a typical streaming turn (hundreds
/// of chunks, a few tool calls) must write only a handful of lines at debug
/// level, not one per chunk. Before the change the same turn wrote one line
/// per event — hundreds; after it, only the tool and turn boundaries remain.
#[cfg(test)]
mod turn_log_volume_tests {
    use super::*;
    use std::sync::Mutex;
    use tracing_subscriber::{fmt, prelude::*, EnvFilter};

    /// Run `emit` with a debug-level filter installed and return what was
    /// logged, one entry per line.
    fn capture_debug(emit: impl FnOnce()) -> Vec<String> {
        let path = blazer_common::machine_guard::unique_temp_path("blazer-turn-log")
            .with_extension("log");
        {
            let file = std::fs::File::create(&path).expect("create capture file");
            let subscriber = tracing_subscriber::registry()
                .with(fmt::layer().with_writer(Mutex::new(file)).with_ansi(false))
                .with(EnvFilter::new("debug"));
            tracing::subscriber::with_default(subscriber, emit);
        }
        let captured = std::fs::read_to_string(&path).expect("read capture file");
        let _ = std::fs::remove_file(&path);
        captured.lines().map(str::to_string).collect()
    }

    /// A typical turn: 200 response chunks, 50 thinking chunks, three tool
    /// calls with their progress and completion, and the final ResponseComplete.
    /// This is the shape that used to write 300+ lines at debug level.
    fn a_typical_turn(app: &mut App, sid: &str) {
        for i in 0..50 {
            app.handle_session_agent_message(
                sid,
                AgentMessage::ThinkingChunk(format!("pensando paso {i} ")),
            );
        }
        for i in 0..200 {
            app.handle_session_agent_message(
                sid,
                AgentMessage::ResponseChunk(format!("texto {i} ")),
            );
        }
        for t in 0..3 {
            let tool_id = format!("tool-{t}");
            app.handle_session_agent_message(
                sid,
                AgentMessage::ToolCallPending {
                    name: "read_file".into(),
                },
            );
            app.handle_session_agent_message(
                sid,
                AgentMessage::ToolRequest {
                    tool_id: tool_id.clone(),
                    tool_name: "read_file".into(),
                    args: serde_json::json!({"path": "a.rs"}),
                    requires_approval: false,
                    risk_warning: None,
                    preview: None,
                    review_note: None,
                },
            );
            app.handle_session_agent_message(
                sid,
                AgentMessage::ToolProgress {
                    tool_id: tool_id.clone(),
                    percent: 50,
                    message: String::new(),
                    tool_name: None,
                },
            );
            app.handle_session_agent_message(
                sid,
                AgentMessage::ToolCompleted {
                    tool_id,
                    result: blazer_core::protocol::ToolResult::ok("contenido"),
                    parent_tool_id: None,
                },
            );
        }
        app.handle_session_agent_message(
            sid,
            AgentMessage::ResponseComplete {
                estimated_prompt_tokens: 0,
                tokens_used: 500,
                duration_ms: 1000,
                estimated_context_tokens: 1000,
                max_context_tokens: 100_000,
                compaction_trigger_tokens: 90_000,
                last_input_tokens: 400,
                last_output_tokens: 100,
                turn_input_tokens: 400,
                turn_output_tokens: 100,
                turn_cached_input_tokens: None,
                turn_cache_write_input_tokens: None,
                finish_reason: None,
            },
        );
    }

    #[test]
    fn a_typical_turn_writes_few_lines_at_debug_level() {
        let lines = capture_debug(|| {
            let mut app = App::default();
            let sid = app.active_session_id.clone().expect("default session");
            a_typical_turn(&mut app, &sid);
        });
        // 257 agent events went through handle_session_agent_message. Before
        // lote 258 each one wrote a debug line; now the per-event line is at
        // trace and only the tool decisions and turn boundaries remain.
        // The bound is generous: it must hold as tool logging evolves, but it
        // can never go back to one-line-per-chunk.
        assert!(
            lines.len() <= 30,
            "a turn with 257 events wrote {} debug lines; the per-chunk line \
             must stay at trace: {}",
            lines.len(),
            lines.join("\n")
        );
        // The per-chunk line must not appear at all at debug level.
        assert!(
            !lines.iter().any(|l| l.contains("agent event received")),
            "the per-chunk line leaked into debug: {}",
            lines.join("\n")
        );
    }

    /// The same turn at trace level does show every event — the line was
    /// lowered, not deleted.
    #[test]
    fn the_per_chunk_line_is_still_there_at_trace_level() {
        let path = blazer_common::machine_guard::unique_temp_path("blazer-turn-trace")
            .with_extension("log");
        {
            let file = std::fs::File::create(&path).expect("create capture file");
            let subscriber = tracing_subscriber::registry()
                .with(fmt::layer().with_writer(Mutex::new(file)).with_ansi(false))
                .with(EnvFilter::new("trace"));
            tracing::subscriber::with_default(subscriber, || {
                let mut app = App::default();
                let sid = app.active_session_id.clone().expect("default session");
                for _ in 0..10 {
                    app.handle_session_agent_message(
                        &sid,
                        AgentMessage::ResponseChunk("x".into()),
                    );
                }
            });
        }
        let captured = std::fs::read_to_string(&path).expect("read capture file");
        let _ = std::fs::remove_file(&path);
        let count = captured
            .lines()
            .filter(|l| l.contains("agent event received"))
            .count();
        assert_eq!(
            count, 10,
            "one trace line per chunk at trace level: {captured}"
        );
    }
}

#[cfg(test)]
mod generation_approval_queue_tests {
    use super::*;

    fn image_call() -> serde_json::Value {
        serde_json::json!({
            "prompt": "un logotipo vectorial",
            "output_path": "assets/logo.png",
            "model": "ember",
        })
    }

    fn ask_generation(app: &mut App, session_id: &str, tool_id: &str) {
        app.handle_session_agent_message(
            session_id,
            AgentMessage::ToolRequest {
                tool_id: tool_id.into(),
                tool_name: "generate_image".into(),
                args: image_call(),
                requires_approval: true,
                risk_warning: None,
                preview: None,
                review_note: None,
            },
        );
    }

    /// Encargo 275: with another window open, a generation used to fall to the
    /// plain permission window (three options, no model, no cost) because the
    /// card only opened when `self.modal.is_none()`. It must never reach that
    /// queue: it waits for its own card.
    #[test]
    fn a_generation_asked_while_another_window_is_open_never_reaches_the_plain_queue() {
        let mut app = App::default();
        let sid = app.active_session_id.clone().expect("default session");
        app.modal = Some(AppModal::ImagePreview("/tmp/captura.png".into()));
        ask_generation(&mut app, &sid, "t-gen");
        let s = app.sessions.get(&sid).unwrap();
        assert!(
            s.pending_approvals
                .iter()
                .all(|a| a.tool_name != "generate_image"),
            "the plain window must not be offered a paid generation: {:?}",
            s.pending_approvals
                .iter()
                .map(|a| &a.tool_name)
                .collect::<Vec<_>>()
        );
    }
}

#[cfg(test)]
mod generation_estimate_tests {
    use super::*;

    /// Encargo 278 B — the generation frame's estimate becomes the header's
    /// figure, marked «~», until a real count replaces it; a frame that opens
    /// no call (zero) changes nothing.
    #[test]
    fn a_generation_estimate_becomes_the_displayed_count_until_a_real_one_arrives() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let mut app = App::default();
        let key = app.active_session_id.clone().expect("default session");

        // A frame that opens no call (a held-back reaction's text, or a
        // request with images the estimator refuses) changes nothing.
        app.handle_session_agent_message(
            &key,
            AgentMessage::NewGeneration {
                round: 1,
                discards_previous: false,
                estimated_prompt_tokens: 0,
            },
        );
        assert_eq!(app.sessions[&key].last_input_tokens, 0);
        assert!(!app.sessions[&key].context_counts_are_estimate);

        // The call about to leave costs 33.3k by the loop's own measurement.
        app.handle_session_agent_message(
            &key,
            AgentMessage::NewGeneration {
                round: 1,
                discards_previous: false,
                estimated_prompt_tokens: 33_300,
            },
        );
        {
            let s = &app.sessions[&key];
            assert_eq!(s.last_input_tokens, 33_300);
            assert!(
                s.context_counts_are_estimate,
                "it is an estimate and the bar must say so with a «~»"
            );
        }
        assert_eq!(
            app.last_input_tokens, 33_300,
            "the App-global twin follows for the focused session"
        );
        assert!(app.context_counts_are_estimate);

        // The provider's real count replaces it and clears the mark.
        app.handle_session_agent_message(
            &key,
            AgentMessage::LlmCallUsage {
                input_tokens: 33_300,
                output_tokens: 120,
                cached_input_tokens: None,
                cache_write_input_tokens: None,
            },
        );
        let s = &app.sessions[&key];
        assert_eq!(s.last_input_tokens, 33_300);
        assert_eq!(s.last_output_tokens, 120);
        assert!(
            !s.context_counts_are_estimate,
            "a real count is not an estimate"
        );

        // The next step of the same turn opens a generation of its own: the
        // reported figure stays, not a guess in its place.
        app.handle_session_agent_message(
            &key,
            AgentMessage::NewGeneration {
                round: 2,
                discards_previous: false,
                estimated_prompt_tokens: 30_000,
            },
        );
        assert_eq!(app.sessions[&key].last_input_tokens, 33_300);
        assert_eq!(app.last_input_tokens, 33_300);
        assert!(!app.sessions[&key].context_counts_are_estimate);
    }
}
