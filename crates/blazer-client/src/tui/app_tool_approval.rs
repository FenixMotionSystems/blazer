use super::*;

impl App {
    fn forward_server_tool_approval(
        &self,
        ws_tx: &tokio::sync::mpsc::UnboundedSender<WsMessage>,
        tool_id: String,
    ) {
        if let Ok(json) = serde_json::to_string(&ClientMessage::ApproveToolExecution {
            id: tool_id,
            payload: None,
        }) {
            let _ = ws_tx.send(WsMessage::Text(json.into()));
        }
    }

    pub(super) fn execute_or_forward_server_tool(
        &self,
        ws_tx: tokio::sync::mpsc::UnboundedSender<WsMessage>,
        tool_type: ToolType,
        tool_id: String,
        tool_name: String,
        args: serde_json::Value,
        approval_origin: String,
        session_id: String,
    ) {
        if tool_type.is_server_side() {
            tracing::debug!(
                tool = %tool_name,
                id = %tool_id,
                "server-side tool approval forwarded to server runtime"
            );
            self.forward_server_tool_approval(&ws_tx, tool_id);
            return;
        }

        // The executor is this window's, and this window carries several
        // sessions in several folders: the tool runs where the session that
        // asked for it works, not where the process was started. A session no
        // panel here holds leaves the folder unset, and the executor refuses
        // the relative paths it cannot place instead of guessing.
        self.tool_executor
            .set_workspace_dir(self.tool_workspace_dir_of_disk_id(&session_id));
        // The two session doors, for the same reason: this executor is the
        // window's and the session that asked is the one whose switch counts
        // (lote 110).
        self.tool_executor.set_session_tools(
            self.state_holding_disk_id(&session_id)
                .map(|session| session.session_tools)
                .unwrap_or(blazer_core::tools::SessionTools::CLOSED),
        );
        // The jail's open doors, the same union the turn was built with
        // (lote 223): the `[sandbox] pass_env` list plus this session's
        // grants. This executor is the window's, so the grant has to be
        // stamped here for an `env_request` answered in server mode to find
        // the same doors the agent's own executor has in direct mode.
        let mut pass_env = Self::sandbox_pass_env();
        pass_env.extend(
            self.state_holding_disk_id(&session_id)
                .map(|session| {
                    session
                        .jail_env_pass
                        .iter()
                        .cloned()
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default(),
        );
        self.tool_executor.set_jail_pass_env(pass_env);
        // The places the person opened to the cage, read fresh like the doors
        // (lote 226): a shared lock outside the project has to be writable for
        // a build wrapper to run at all.
        self.tool_executor
            .set_jail_writable_paths(Self::sandbox_writable_paths());
        let executor = Arc::clone(&self.tool_executor);
        tokio::spawn(async move {
            tracing::debug!(tool = %tool_name, id = %tool_id, "local tool execution starting");
            let (output, is_error) = match executor.execute(tool_type, args).await {
                Ok(r) => (r.output, false),
                Err(e) => {
                    tracing::warn!(tool = %tool_name, id = %tool_id, error = %e, "local tool execution error");
                    (format!("Error: {}", e), true)
                }
            };
            tracing::debug!(
                tool = %tool_name,
                id = %tool_id,
                is_error,
                output_len = output.len(),
                "local tool execution done, sending ToolResult"
            );
            if let Ok(json) = serde_json::to_string(&ClientMessage::ToolResult {
                id: tool_id,
                output,
                is_error,
                approval_origin: Some(approval_origin),
                session_id,
            }) {
                let _ = ws_tx.send(WsMessage::Text(json.into()));
            }
        });
    }

    /// Open modal for a tool execution
    pub(super) fn open_tool_modal(&mut self, tool: &ToolExecution) {
        // Reported live 2026-07-01: an expanded tool card (e.g. browser_screenshot)
        // shows a real inline image preview via a dedicated "🖼 [click para
        // previsualizar]" chip (render/chat.rs, using detect_result_image_path),
        // but the collapsed card's "[diff]" button always opened this generic
        // text/diff modal instead — showing just the path/mime/size metadata
        // text, never the image. Same detector, applied here too, so any tool
        // whose output references an image (browser screenshots, a python
        // script that saves a plot, computer_use captures, …) opens the real
        // image viewer regardless of which render path the click came from.
        if let Some(result) = &tool.result {
            if let Some(img_path) = crate::tui::text_utils::detect_result_image_path(&result.output)
            {
                self.modal = Some(AppModal::ImagePreview(img_path));
                self.modal_scroll = 0;
                return;
            }
        }

        let file_path = tool
            .args
            .get("path")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();

        let (status, duration) = match &tool.status {
            ToolStatus::Success { duration_ms } => (
                tr!(self, "tool-status-success").to_string(),
                format!("{}ms", duration_ms),
            ),
            ToolStatus::Error { message } => {
                (tr!(self, "tool-status-error").to_string(), message.clone())
            }
            ToolStatus::Running {
                percent,
                elapsed_ms,
            } => (
                tr!(self, "tool-status-running").to_string(),
                format!("{}% ({}ms)", percent, elapsed_ms),
            ),
            ToolStatus::AwaitingApproval => {
                (tr!(self, "tool-status-awaiting-approval").to_string(), "-".into())
            }
            ToolStatus::Pending => (tr!(self, "tool-status-pending").to_string(), "-".into()),
            ToolStatus::Rejected => (tr!(self, "tool-status-rejected").to_string(), "-".into()),
        };

        let mut left_lines = vec![];
        let mut right_lines = vec![];
        let mut diff_lines = vec![];
        let mut output_lines = vec![];
        let mut is_diff = false;
        let mut is_creation = false;
        let mut output_markdown = false;

        if let Some(result) = &tool.result {
            match tool.tool_name.as_str() {
                "edit_file" | "notebook_edit" => {
                    if result.success {
                        // Real diff parsed from the tool result (edit_file now
                        // returns a unified diff). No more mock.
                        let parsed = crate::tui::tools_ui::parse_unified_diff(&result.output);
                        is_diff = true;
                        left_lines = parsed.left;
                        right_lines = parsed.right;
                    } else {
                        // Paused/failed edit (e.g. inspection-required retry):
                        // show the message, not a fabricated diff.
                        output_lines = result
                            .error
                            .clone()
                            .filter(|e| !e.is_empty())
                            .unwrap_or_else(|| result.output.clone())
                            .lines()
                            .map(|s| s.to_string())
                            .collect();
                    }
                }
                "write_file" => {
                    is_diff = true;
                    is_creation = true;
                    // Show the written content (args.content), not just the success message
                    let written = tool
                        .args
                        .get("content")
                        .and_then(|v| v.as_str())
                        .unwrap_or(result.output.as_str());
                    right_lines = written
                        .lines()
                        .enumerate()
                        .map(|(i, line)| DiffLine {
                            line_number: Some(i + 1),
                            content: line.to_string(),
                            diff_type: DiffType::Added,
                        })
                        .collect();
                }
                "read_file" => {
                    diff_lines = result
                        .output
                        .lines()
                        .enumerate()
                        .map(|(i, line)| DiffLine {
                            line_number: Some(i + 1),
                            content: line.to_string(),
                            diff_type: DiffType::Context,
                        })
                        .collect();
                }
                "swarm_message" | "sub_agent_inject" => {
                    output_lines = super::swarm_message_card::modal_lines(&self.lang, tool);
                }
                // The report of an agent IS markdown: the subagent prompts ask
                // for headings, lists and tables, and reading them as raw
                // syntax makes the most important output of a swarm the least
                // readable. Its own arm, not a guess from the text.
                "sub_agent_result" | "swarm_member_result" => {
                    output_markdown = true;
                    output_lines = result.output.lines().map(|s| s.to_string()).collect();
                }
                _ => {
                    // Generic tools: JSON payloads render with real line
                    // breaks (humanize), plain text passes through untouched.
                    output_lines = crate::tui::text_utils::humanize_tool_text(&result.output)
                        .lines()
                        .map(|s| s.to_string())
                        .collect();
                }
            }
        }

        let tool_icon = ToolType::from_name(&tool.tool_name)
            .map(|tt| tt.icon().to_string())
            .unwrap_or_else(|| blazer_common::tools::FALLBACK_TOOL_ICON.to_string());
        self.modal = Some(AppModal::Tool(ToolModal {
            tool_name: tool.tool_name.clone(),
            tool_icon,
            file_path,
            status,
            duration,
            diff_lines,
            left_lines,
            right_lines,
            output_lines,
            output_markdown,
            is_diff,
            is_creation,
        }));
        self.modal_scroll = 0;
    }

    #[cfg(test)]
    fn tool_execution_with_output(tool_name: &str, output: &str) -> ToolExecution {
        ToolExecution {
            id: "t1".into(),
            tool_name: tool_name.into(),
            args: serde_json::json!({}),
            status: ToolStatus::Success { duration_ms: 148 },
            result: Some(ToolExecutionResult {
                success: true,
                output: output.into(),
                error: None,
                metadata: ToolMetadata::default(),
            }),
        }
    }

    pub(super) fn close_modal(&mut self) {
        // Encargo 270 (4): a provider → model → effort picker flow says ONE
        // line when its last modal closes — the pair and effort actually in
        // force, so a cancel says what is really set — instead of one line
        // per step. Only the flow's own modals end it; a borrowed `/models`
        // picker never started one.
        let flow_ended = self.picker_flow_changed
            && match &self.modal {
                Some(AppModal::ProviderPicker(_)) => true,
                Some(AppModal::ModelPicker(m)) => {
                    m.target == crate::tui::modals::PickerTarget::Active
                }
                _ => false,
            };
        self.modal = None;
        self.modal_scroll = 0;
        self.modal_rendered_area = None;
        // The marked model row went with the selector: reopening it must not
        // read the old click as half of a double click.
        self.last_model_click = None;
        // A borrowed picker closed by anything other than its own keys leaves
        // nothing to return to: drop the `/models` it was standing in for.
        self.parked_task_models = None;
        self.task_picker_row = None;
        self.task_picker_provider = None;
        if flow_ended {
            self.picker_flow_changed = false;
            let line = self.session_config_summary();
            self.push_system_message(line);
        }
    }

    /// Move the cursor inside the batch swarm-spawn approval modal.
    /// Returns true if the keypress was consumed (batch modal open).
    pub(super) fn move_swarm_spawn_cursor(&mut self, delta: isize) -> bool {
        let Some(AppModal::SwarmSpawnApproval(m)) = self.modal.as_mut() else {
            return false;
        };
        if !m.is_batch() {
            // Single-member compact view: no list to navigate.
            return false;
        }
        m.move_cursor(delta);
        true
    }

    /// Toggle the member under the cursor in the batch swarm-spawn modal.
    /// Returns true if the keypress was consumed (batch modal open).
    pub(super) fn toggle_swarm_spawn_selection(&mut self) -> bool {
        let Some(AppModal::SwarmSpawnApproval(m)) = self.modal.as_mut() else {
            return false;
        };
        if !m.is_batch() {
            return false;
        }
        m.toggle_cursor();
        true
    }

    /// Approve the swarm-spawn approval modal. A single member sends a plain
    /// `ApproveTool` (legacy behaviour, payload-less = approve all); a batch
    /// sends `ApproveToolWithPayload` carrying the SELECTED subset as
    /// `approved_indices` — the tool handler spawns only those. Works in both
    /// direct mode (`agent_host_tx`) and server mode (WS
    /// `ApproveToolExecution` with payload); before, server mode sent nothing
    /// and a swarm_spawn approval hung forever.
    pub(super) fn approve_swarm_spawn_modal(&mut self) {
        let Some(AppModal::SwarmSpawnApproval(m)) = self.modal.take() else {
            return;
        };
        let tool_id = m.tool_id.clone();
        let session_id = m.session_id.clone();
        let payload = if m.is_batch() {
            Some(serde_json::json!({ "approved_indices": m.approved_indices() }))
        } else {
            None
        };
        if let Some(s) = self.sessions.get(&session_id) {
            if let Some(tx) = &s.agent_host_tx {
                let msg = match &payload {
                    Some(p) => HostMessage::ApproveToolWithPayload {
                        tool_id: tool_id.clone(),
                        payload: p.clone(),
                    },
                    None => HostMessage::ApproveTool {
                        tool_id: tool_id.clone(),
                    },
                };
                let _ = tx.send(msg);
            }
        }
        if let Some(ws_tx) = &self.server_ws_tx {
            if let Ok(json) = serde_json::to_string(&ClientMessage::ApproveToolExecution {
                id: tool_id,
                payload,
            }) {
                let _ = ws_tx.send(WsMessage::Text(json.into()));
            }
        }
    }

    pub(super) fn approve_pending_tool(&mut self) {
        let Some(session_id) = self.active_session_id.clone() else {
            return;
        };
        self.approve_pending_tool_in(&session_id);
    }

    /// Approve the head of one session's approvals. The session that asked is
    /// named here, not read from the screen: a permission answered from the
    /// Deck belongs to the session that is waiting on it.
    pub(super) fn approve_pending_tool_in(&mut self, session_id: &str) {
        self.approve_pending_tool_with(session_id, None);
    }

    /// The two cards whose «yes» is about one thing and never about the tool:
    /// a variable of the jail, and a command that leaves it. Answers the head
    /// card when it is one of them and says so; `false` leaves it to the
    /// generic options, whose second one remembers the whole tool.
    pub(super) fn answer_card_about_one_thing(&mut self, always: bool) -> bool {
        let Some(card) = self
            .active_session()
            .and_then(|s| s.pending_approvals.first())
        else {
            return false;
        };
        if card.tool_name == "env_request" {
            self.approve_env_request(always);
            return true;
        }
        if jail_exit_rule(card).is_none() {
            return false;
        }
        let Some(session_id) = self.active_session_id.clone() else {
            return false;
        };
        // The agent writes «always» down itself: it knows the project and the
        // exact command, and the running turn needs it too.
        let payload = always.then(|| {
            serde_json::json!({ blazer_core::tools::jail_exit::REMEMBER_KEY: true })
        });
        self.approve_pending_tool_with(&session_id, payload);
        true
    }

    fn approve_pending_tool_with(
        &mut self,
        session_id: &str,
        payload: Option<serde_json::Value>,
    ) {
        let session_id = session_id.to_string();
        let (approval, has_agent_tx, server_session_id, pending_empty_after, focused) = {
            let focused = self.active_session_id.as_deref() == Some(session_id.as_str());
            let s = match self.sessions.get_mut(&session_id) {
                Some(s) => s,
                None => return,
            };
            if s.pending_approvals.is_empty() {
                return;
            }
            let approval = s.pending_approvals.remove(0);
            tracing::debug!(
                tool = %approval.tool_name,
                id = %approval.id,
                has_agent_tx = s.agent_host_tx.is_some(),
                has_ws_tx = self.server_ws_tx.is_some(),
                "approve_pending_tool called"
            );
            let server_session_id = s
                .session
                .as_ref()
                .map(|session| session.id.clone())
                .or_else(|| Some(session_id.clone()))
                .unwrap_or_default();
            (
                approval,
                s.agent_host_tx.clone(),
                server_session_id,
                s.pending_approvals.is_empty(),
                focused,
            )
        };

        // Direct mode: send ApproveTool to the local agent — it executes server-side.
        if let Some(tx) = &has_agent_tx {
            let tool_id = approval.id.clone();
            let _ = tx.send(match payload {
                Some(payload) => HostMessage::ApproveToolWithPayload { tool_id, payload },
                None => HostMessage::ApproveTool { tool_id },
            });
        }

        // Server mode: execute the tool locally in a spawned task so the event
        // loop (and WS keepalives) are never blocked while the tool runs.
        if let Some(ws_tx) = self.server_ws_tx.clone() {
            if let Some(tool_type) = ToolType::from_name(&approval.tool_name) {
                self.execute_or_forward_server_tool(
                    ws_tx,
                    tool_type,
                    approval.id.clone(),
                    approval.tool_name.clone(),
                    approval.args.clone(),
                    "approved_by_user".to_string(),
                    server_session_id,
                );
            } else {
                // Unknown tool type — fall back to plain approval so agent executes it.
                self.forward_server_tool_approval(&ws_tx, approval.id.clone());
            }
        }

        if pending_empty_after && focused {
            self.status = AppStatus::Generating;
        }
        self.save_history();
    }

    /// «Sí» / «Siempre» on an `env_request` card (lote 223). Both answers
    /// grant the variable to THIS conversation — recorded on the session
    /// before the approval is sent, because the next turn is built from that
    /// set — and «Siempre» also writes it to `[sandbox] pass_env`, so a
    /// conversation that has not started yet is born with the door open.
    ///
    /// Only the NAME on the card is read: the value never crosses to this
    /// side of the jail. The running turn is granted by the executor itself
    /// when the approval reaches it; the generic approval flow below is
    /// what carries that yes. `session_approved` is deliberately not touched:
    /// "always allow env_request" would promise every variable the agent
    /// names later, and no card can promise what it has not been shown.
    pub(super) fn approve_env_request(&mut self, always: bool) {
        let Some(session_id) = self.active_session_id.clone() else {
            return;
        };
        let name = self
            .sessions
            .get(&session_id)
            .and_then(|s| s.pending_approvals.first())
            .and_then(|approval| approval.args.get("name"))
            .and_then(|value| value.as_str())
            .filter(|name| blazer_common::sandbox::valid_env_name(name))
            .map(str::to_string);
        if let Some(name) = name {
            if let Some(s) = self.sessions.get_mut(&session_id) {
                s.jail_env_pass.insert(name.clone());
            }
            if always {
                match Self::set_sandbox_pass_env(&name) {
                    Ok(path) => {
                        self.push_system_message(crate::tr!(
                            self,
                            "env-allowed-always",
                            name = name.as_str(),
                            path = path.as_str()
                        ));
                    }
                    Err(error) => {
                        self.push_system_message(crate::tr!(
                            self,
                            "env-allow-save-failed",
                            name = name.as_str(),
                            error = error.as_str()
                        ));
                    }
                }
            }
        }
        self.approve_pending_tool_in(&session_id);
    }

    /// «No, y te digo por qué»: the reason travels with the rejection, so the
    /// model reads it inside the result of the call it answers (lote 226).
    pub(super) async fn deny_pending_tool_with_reason(&mut self, reason: Option<&str>) {
        let Some(session_id) = self.active_session_id.clone() else {
            return;
        };
        self.deny_pending_tool_in_with_reason(&session_id, reason);
    }

    /// Reject the head of one session's approvals, the same way the keypress
    /// does, for the session that asked.
    pub(super) fn deny_pending_tool_in_with_reason(
        &mut self,
        session_id: &str,
        reason: Option<&str>,
    ) {
        let focused = self.active_session_id.as_deref() == Some(session_id);
        let s = match self.sessions.get_mut(session_id) {
            Some(s) => s,
            None => return,
        };
        if s.pending_approvals.is_empty() {
            return;
        }
        let approval = s.pending_approvals.remove(0);
        let reason = reason
            .map(str::trim)
            .filter(|reason| !reason.is_empty())
            .map(str::to_string);
        if let Some(tx) = &s.agent_host_tx {
            let _ = tx.send(HostMessage::RejectTool {
                tool_id: approval.id.clone(),
                reason: reason.clone(),
            });
        }
        if let Some(ws_tx) = &self.server_ws_tx {
            if let Ok(json) = serde_json::to_string(&ClientMessage::RejectToolExecution {
                id: approval.id.clone(),
                reason: reason.clone(),
            }) {
                let _ = ws_tx.send(WsMessage::Text(json.into()));
            }
        }
        s.denied_tool_ids.insert(approval.id.clone());
        if let Some(ref mut stream) = s.streaming_response {
            if let Some(tool) = stream.tool_results.iter_mut().find(|t| t.id == approval.id) {
                tool.status = ToolStatus::Rejected;
                // The card says why, beside the call it happened to: the
                // reason is no longer a message that lands somewhere else.
                if let Some(reason) = &reason {
                    tool.result = Some(ToolExecutionResult {
                        success: false,
                        output: reason.clone(),
                        error: None,
                        metadata: ToolMetadata::default(),
                    });
                }
            }
        }
        if s.pending_approvals.is_empty() && focused {
            self.status = AppStatus::Generating;
        }
        self.save_history();
    }

    /// Auto-approve a tool that doesn't require user confirmation.
    ///
    /// Direct mode: send ApproveTool so the local agent proceeds.
    /// Server mode: execute the tool locally and send the result back, so the
    /// server agent skips its own execution and continues immediately.
    ///
    /// `session_id` is the session that ASKED — never the one on screen.
    /// Reported live 2026-09-14: a coordinator called `sub_agent`, the new
    /// child took the focus, and six seconds later the coordinator's
    /// `sub_agent_inject` arrived with `is_active=false`. This resolved the
    /// session from `active_session_id`, so the `ApproveTool` went down the
    /// CHILD's host channel, the child ignored an id it never issued, and the
    /// coordinator's core sat in `wait_for_tool_approval` for good — the tool
    /// card read "waiting" and nothing else ever happened.
    pub(super) fn auto_execute_or_approve_tool(
        &self,
        session_id: &str,
        tool_id: String,
        tool_name: String,
        args: serde_json::Value,
        requires_approval: bool,
    ) {
        let Some(s) = self.sessions.get(session_id) else {
            return;
        };
        // Direct mode: if the agent marked the request as not requiring approval,
        // it is already executing. Do not enqueue a stale approval message.
        if s.agent_host_tx.is_some() && self.server_ws_tx.is_none() {
            if requires_approval {
                if let Some(tx) = &s.agent_host_tx {
                    let _ = tx.send(HostMessage::ApproveTool {
                        tool_id: tool_id.clone(),
                    });
                }
            }
            return;
        }

        // Server mode — execute locally and return the result.
        if let Some(ws_tx) = self.server_ws_tx.clone() {
            if let Some(tool_type) = ToolType::from_name(&tool_name) {
                let mode = Self::normalize_mode_value(&s.mode);
                let server_session_id = s
                    .session
                    .as_ref()
                    .map(|session| session.id.clone())
                    .unwrap_or_else(|| session_id.to_string());
                self.execute_or_forward_server_tool(
                    ws_tx,
                    tool_type,
                    tool_id.clone(),
                    tool_name.clone(),
                    args,
                    format!("autoapproved_by_mode:{}", mode),
                    server_session_id,
                );
            } else {
                // Unknown tool type — fall back to plain approval.
                self.forward_server_tool_approval(&ws_tx, tool_id);
            }
        }
    }

    /// A character typed while a question is on screen. In the options view a
    /// digit is the answer and the free-form row moves the answer into the
    /// normal input box. While that answer is being written the question takes
    /// nothing: the character belongs to the composer (and to its undo,
    /// history and paste paths). Returns true when the question consumed it.
    ///
    /// A question with no options at all has nothing a character could choose,
    /// so the first one typed opens the answer and is its first character.
    pub(super) fn type_into_pending_question(&mut self, c: char) -> bool {
        enum Typed {
            /// The number of a listed option: that is the answer.
            Answers,
            /// The number of the free-form row: open the box, the digit is spent.
            OpensAnswer,
            /// An open question: open the box and let the character into it.
            StartsAnswer,
        }
        let typed = {
            let Some(question) = self
                .active_session_mut()
                .and_then(|s| s.pending_user_question.as_mut())
            else {
                return false;
            };
            if question.freeform_active {
                return false;
            }
            // A question that takes several answers ticks and unticks: the
            // digit or the spacebar marks the row under the keyboard and the
            // question waits for Enter, instead of answering with one row.
            if question.takes_several() {
                let freeform_idx = question.options.len();
                let total = freeform_idx + usize::from(question.allow_freeform);
                let index = if c == ' ' {
                    question.selected_option
                } else {
                    c.to_digit(10)
                        .map(|n| n as usize)
                        .filter(|digit| (1..=total).contains(digit))
                        .map(|digit| digit - 1)
                };
                let Some(index) = index else {
                    // A letter is not a choice: the question still owns it.
                    return true;
                };
                if question.allow_freeform && index == freeform_idx {
                    question.selected_option = Some(index);
                    Typed::OpensAnswer
                } else {
                    question.selected_option = Some(index);
                    question.toggle_option(index);
                    return true;
                }
            } else {
                let freeform_idx = question.options.len();
                let total = freeform_idx + usize::from(question.allow_freeform);
                if question.options.is_empty() && question.allow_freeform {
                    question.selected_option = Some(freeform_idx);
                    Typed::StartsAnswer
                } else {
                    let Some(digit) = c.to_digit(10).map(|n| n as usize) else {
                        // The options own the keyboard in this view, but a stray
                        // letter is not text for an answer that is not open.
                        return true;
                    };
                    if digit < 1 || digit > total {
                        return true;
                    }
                    question.selected_option = Some(digit - 1);
                    if question.allow_freeform && digit - 1 == freeform_idx {
                        Typed::OpensAnswer
                    } else {
                        Typed::Answers
                    }
                }
            }
        };
        match typed {
            Typed::Answers => {
                self.submit_pending_user_answer();
                true
            }
            Typed::OpensAnswer => {
                self.enter_pending_question_freeform();
                true
            }
            Typed::StartsAnswer => {
                self.enter_pending_question_freeform();
                false
            }
        }
    }

    /// «Otra respuesta» takes over the normal input box: the draft that was
    /// there is parked (text, cursor and pending attachments), the box is
    /// cleared and any answer kept from a previous Esc comes back. One box, so
    /// paste, multi-line, history, undo and pasted images all work unchanged.
    pub(super) fn enter_pending_question_freeform(&mut self) {
        let Some(s) = self.active_session_mut() else {
            return;
        };
        let Some(question) = s.pending_user_question.as_mut() else {
            return;
        };
        if !question.allow_freeform || question.freeform_active {
            return;
        }
        if question.parked_input.is_none() {
            // First time: the composer belongs to the draft until now.
            question.parked_input = Some(std::mem::take(&mut s.input));
            question.parked_input_cursor = s.input_cursor;
            question.parked_images = std::mem::take(&mut s.pending_images);
        }
        s.input = std::mem::take(&mut question.freeform_answer);
        s.input_cursor = question.freeform_answer_cursor.min(s.input.len());
        s.pending_images = std::mem::take(&mut question.freeform_answer_images);
        question.freeform_active = true;
        question.selected_option = Some(question.options.len());
        self.clear_input_selection();
    }

    /// Esc from the answer: the text goes back to the question (kept for the
    /// next time the row is chosen) and the options own the screen again. The
    /// original draft stays parked until the question is answered or cancelled.
    pub(super) fn exit_pending_question_freeform(&mut self) -> bool {
        let Some(s) = self.active_session_mut() else {
            return false;
        };
        let Some(question) = s.pending_user_question.as_mut() else {
            return false;
        };
        if !question.freeform_active {
            return false;
        }
        question.freeform_answer = std::mem::take(&mut s.input);
        question.freeform_answer_cursor = s.input_cursor.min(question.freeform_answer.len());
        question.freeform_answer_images = std::mem::take(&mut s.pending_images);
        s.input_cursor = 0;
        question.freeform_active = false;
        self.clear_input_selection();
        true
    }

    /// The question is gone (answered elsewhere or cancelled): put the parked
    /// composer draft back exactly as it was.
    pub(super) fn cancel_pending_user_question(&mut self) -> bool {
        let Some(s) = self.active_session_mut() else {
            return false;
        };
        let Some(question) = s.pending_user_question.take() else {
            return false;
        };
        if let Some(text) = question.parked_input {
            s.input = text;
            s.input_cursor = question.parked_input_cursor.min(s.input.len());
            s.pending_images = question.parked_images;
        }
        self.clear_input_selection();
        true
    }

    /// Choosing an option with the pointer selects it and answers with it, the
    /// same as pressing its number. The free-form row hands the composer over
    /// to the answer instead of sending anything yet, and a question that
    /// takes several answers only ticks the row under the pointer.
    pub(super) fn select_user_question_option(&mut self, index: usize) {
        let (freeform, toggles) = {
            let Some(question) = self
                .active_session_mut()
                .and_then(|s| s.pending_user_question.as_mut())
            else {
                return;
            };
            question.selected_option = Some(index);
            let freeform = question.allow_freeform && index == question.options.len();
            let toggles = question.takes_several() && !freeform;
            if toggles {
                question.toggle_option(index);
            }
            (freeform, toggles)
        };
        if freeform {
            self.enter_pending_question_freeform();
            return;
        }
        if toggles {
            // Enter (or Send) is what closes a question of several answers.
            return;
        }
        if let Some(question) = self
            .active_session_mut()
            .and_then(|s| s.pending_user_question.as_mut())
        {
            question.freeform_active = false;
        }
        self.submit_pending_user_answer();
    }

    pub(super) fn submit_pending_user_answer(&mut self) {
        let Some(session) = self.active_session() else {
            return;
        };
        let Some(question) = session.pending_user_question.as_ref() else {
            return;
        };

        let is_freeform_selected =
            question.allow_freeform && question.selected_option == Some(question.options.len());
        // Enter on «Otra respuesta» with nothing written yet is choosing the
        // row, the same as its number or the pointer: it opens the box. Asking
        // for an answer here left the person with no way to write one.
        if is_freeform_selected
            && !question.freeform_active
            && question.freeform_answer.trim().is_empty()
        {
            self.enter_pending_question_freeform();
            return;
        }
        // A question that takes several answers sends the ones ticked; every
        // other question sends the one row the person stands on.
        let multiple = question.rich.as_ref().is_some_and(|ask| ask.multiple);
        // Only a question of the multi-question form carries the ticked
        // choices: the legacy one is answered with its text, as it always was.
        let rich_answer = question.rich.is_some();
        let (answer, selected): (String, Vec<usize>) = if question.freeform_active {
            (session.input.trim().to_string(), Vec::new())
        } else if is_freeform_selected {
            (question.freeform_answer.trim().to_string(), Vec::new())
        } else if multiple {
            let picked = PendingUserQuestion::ticked_options(question);
            let labels = picked
                .iter()
                .filter_map(|index| question.options.get(*index).cloned())
                .collect::<Vec<_>>()
                .join(", ");
            (labels, picked)
        } else if let Some(index) = question.selected_option {
            (
                question.options.get(index).cloned().unwrap_or_default(),
                vec![index],
            )
        } else {
            (String::new(), Vec::new())
        };

        if answer.trim().is_empty() {
            let msg = tr!(self, "user-question-need-answer").into_owned();
            self.push_system_message(msg);
            return;
        }

        let server_session_id = self
            .active_session()
            .and_then(|s| s.session.as_ref().map(|session| session.id.clone()))
            .or_else(|| self.active_session_id.clone())
            .unwrap_or_default();

        if let Some(s) = self.active_session_mut() {
            if let Some(tx) = &s.agent_host_tx {
                let message = if rich_answer {
                    HostMessage::UserInputSelection {
                        selected: selected.clone(),
                        text: answer.clone(),
                    }
                } else {
                    HostMessage::UserInputResponse(answer.clone())
                };
                let _ = tx.send(message);
            }
        }
        if let Some(ws_tx) = &self.server_ws_tx {
            if let Ok(json) = serde_json::to_string(&ClientMessage::AnswerUserQuestion {
                session_id: server_session_id,
                id: String::new(),
                answer: answer.clone(),
                selected,
            }) {
                let _ = ws_tx.send(WsMessage::Text(json.into()));
            }
        }

        // Nothing is pushed to the transcript here: the call's own record
        // (question and answer) is what draws the card, live and on reload.
        if let Some(s) = self.active_session_mut() {
            if let Some(question) = s.pending_user_question.take() {
                // The answer borrowed the composer. Give back the message the
                // person was writing when the question arrived.
                if let Some(text) = question.parked_input {
                    s.input = text;
                    s.input_cursor = question.parked_input_cursor.min(s.input.len());
                    s.pending_images = question.parked_images;
                }
            }
        }
        self.clear_input_selection();
        self.status = AppStatus::Generating;
        self.save_history();
    }
}

#[cfg(test)]
mod open_tool_modal_tests {
    use super::*;

    #[test]
    fn opens_image_preview_when_result_references_an_image() {
        let mut app = App::default();
        let tool = App::tool_execution_with_output(
            "browser_screenshot",
            "path: /tmp/blazer-browser-screenshot-abc.png\nmime_type: image/png\nsize_bytes: 186625\ndimensions: 800x600\nImage captured. Use the path above for preview or vision.",
        );
        app.open_tool_modal(&tool);
        match app.modal {
            Some(AppModal::ImagePreview(ref path)) => {
                assert_eq!(path, "/tmp/blazer-browser-screenshot-abc.png")
            }
            _ => panic!("expected ImagePreview modal"),
        }
    }

    #[test]
    fn opens_image_preview_regardless_of_tool_name() {
        // Same detector as the expanded-card image chip (render/chat.rs) — any
        // tool whose output has a "path: *.png/.jpg/..." line qualifies, e.g. a
        // python script or computer_use capture, not just browser_screenshot.
        let mut app = App::default();
        let tool = App::tool_execution_with_output(
            "workspace_exec",
            "path: /tmp/plot.png\nGenerated chart.",
        );
        app.open_tool_modal(&tool);
        assert!(matches!(app.modal, Some(AppModal::ImagePreview(_))));
    }

    #[test]
    fn falls_back_to_generic_tool_modal_when_no_image_referenced() {
        let mut app = App::default();
        let tool = App::tool_execution_with_output("read_file", "fn main() {}\n");
        app.open_tool_modal(&tool);
        assert!(matches!(app.modal, Some(AppModal::Tool(_))));
    }
}

#[cfg(test)]
mod auto_approval_routing_tests {
    use super::*;
    use crate::tui::session_state::TuiSessionState;

    /// Reported live 2026-09-14 ("se queda como waiting"): the coordinator's
    /// `sub_agent_inject` was auto-approved while the child it had just
    /// spawned held the focus. The approval was routed by `active_session_id`,
    /// so it went down the child's host channel and the coordinator's core
    /// waited on an approval that never came.
    #[test]
    fn the_approval_reaches_the_session_that_asked_not_the_one_on_screen() {
        let mut app = App::default();
        let (parent_tx, mut parent_rx) = tokio::sync::mpsc::unbounded_channel::<HostMessage>();
        let (child_tx, mut child_rx) = tokio::sync::mpsc::unbounded_channel::<HostMessage>();

        let mut parent = TuiSessionState::new("parent".into());
        parent.agent_host_tx = Some(parent_tx);
        let mut child = TuiSessionState::new("child".into());
        child.agent_host_tx = Some(child_tx);
        app.sessions.insert("parent".into(), parent);
        app.sessions.insert("child".into(), child);
        // The freshly spawned child is on screen.
        app.active_session_id = Some("child".into());

        app.auto_execute_or_approve_tool(
            "parent",
            "tool-inject-1".into(),
            "sub_agent_inject".into(),
            serde_json::json!({}),
            true,
        );

        match parent_rx.try_recv() {
            Ok(HostMessage::ApproveTool { tool_id }) => assert_eq!(tool_id, "tool-inject-1"),
            other => panic!("the coordinator never got its approval: {other:?}"),
        }
        assert!(
            child_rx.try_recv().is_err(),
            "the approval was delivered to the session on screen instead"
        );
    }
}

#[cfg(test)]
mod prompt_answer_tests {
    use super::*;
    use crate::tui::models::PendingUserQuestion;

    fn app_with_question(options: &[&str], allow_freeform: bool) -> App {
        let mut app = App::default();
        app.active_session_mut().unwrap().pending_user_question = Some(PendingUserQuestion {
            question: "¿Cómo sigo?".into(),
            options: options.iter().map(|option| option.to_string()).collect(),
            allow_freeform,
            selected_option: Some(0),
            freeform_active: false,
            freeform_answer: String::new(),
            freeform_answer_cursor: 0,
            freeform_answer_images: vec![],
            parked_input: None,
            parked_input_cursor: 0,
            parked_images: vec![],
            rich: None,
            position: None,
            toggled: vec![],
        });
        app
    }

    fn host_channel(app: &mut App) -> tokio::sync::mpsc::UnboundedReceiver<HostMessage> {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        app.active_session_mut().unwrap().agent_host_tx = Some(tx);
        rx
    }

    /// A question arrives while a message is half-written. The draft belongs
    /// to the person, not to the prompt: it must survive the question.
    #[test]
    fn a_question_does_not_wipe_the_message_being_written() {
        let mut app = App::default();
        let session_id = app.active_session_id.clone().unwrap();
        app.active_session_mut().unwrap().input = "a medio escribir".into();
        app.active_session_mut().unwrap().input_cursor = 7;

        app.handle_session_agent_message(
            &session_id,
            AgentMessage::AskUserQuestion {
                question: "¿Sigo?".into(),
                options: vec!["sí".into()],
                allow_freeform: true,
                rich: None,
                position: None,
            },
        );

        let session = app.active_session().unwrap();
        assert_eq!(session.input, "a medio escribir");
        assert_eq!(session.input_cursor, 7);
        assert!(session.pending_user_question.is_some());
    }

    /// Reported live 2026-11-11: choosing «Otra respuesta» and pasting put the
    /// pasted text in the composer, not in the answer. The answer now IS the
    /// composer: three pasted lines go out whole, and the draft that was there
    /// before the question comes back afterwards.
    #[test]
    fn pasting_three_lines_answers_the_question_and_the_prior_draft_returns() {
        use blazer_common::llm::ImageAttachment;

        let mut app = app_with_question(&["uno", "dos"], true);
        let mut rx = host_channel(&mut app);
        let draft_image = ImageAttachment::from_path("/tmp/borrador.png");
        {
            let session = app.active_session_mut().unwrap();
            session.input = "borrador previo".into();
            session.input_cursor = 6;
            session.pending_images = vec![draft_image.clone()];
        }

        // «Otra respuesta» is the row after the two options.
        app.select_user_question_option(2);
        {
            let session = app.active_session().unwrap();
            assert!(session.pending_user_question.as_ref().unwrap().freeform_active);
            assert_eq!(session.input, "", "the answer owns the composer now");
            assert!(session.pending_images.is_empty(), "the draft's image waits outside");
        }

        // The same path Event::Paste feeds.
        app.paste_into_input_box("uno\ndos\ntres");
        assert_eq!(app.active_session().unwrap().input, "uno\ndos\ntres");

        app.submit_pending_user_answer();

        assert!(
            matches!(
                rx.try_recv(),
                Ok(HostMessage::UserInputResponse(answer)) if answer == "uno\ndos\ntres"
            ),
            "the whole pasted answer must reach the question"
        );
        let session = app.active_session().unwrap();
        assert!(session.pending_user_question.is_none());
        assert_eq!(session.input, "borrador previo", "the prior draft comes back");
        assert_eq!(session.input_cursor, 6);
        assert_eq!(session.pending_images, vec![draft_image]);
    }

    /// The guard follows the prompt through `pending_prompt_id`, and once the
    /// answer is being written in the box the composer keeps the keyboard.
    #[test]
    fn the_answer_in_the_composer_keeps_the_keyboard() {
        let mut app = app_with_question(&["uno", "dos"], true);
        let id = app.pending_prompt_id();
        assert!(
            id.as_deref().unwrap_or_default().starts_with("question:"),
            "a question is identified by its text: {id:?}"
        );
        app.prompt_guard
            .observe(id.as_deref(), std::time::Instant::now());
        assert!(
            app.prompt_has_keyboard(),
            "nobody was typing: the prompt is live"
        );

        app.select_user_question_option(2);
        assert!(
            !app.prompt_has_keyboard(),
            "the answer is written in the composer: Enter sends it there"
        );
    }

    /// The same promise for a permission: approving a tool must not eat the
    /// message being written behind the prompt.
    #[test]
    fn approving_a_tool_keeps_the_message_being_written() {
        let mut app = App::default();
        app.active_session_mut().unwrap().pending_approvals = vec![
            crate::tui::models::PendingApproval {
                id: "tool-1".into(),
                tool_name: "run_command".into(),
                args: serde_json::json!({ "command": "cargo test" }),
                risk_warning: None,
                preview: None,
                review_note: None,
            },
        ];
        {
            let session = app.active_session_mut().unwrap();
            session.input = "esto se estaba escribiendo".into();
            session.input_cursor = 4;
        }

        app.approve_pending_tool();

        let session = app.active_session().unwrap();
        assert!(session.pending_approvals.is_empty());
        assert_eq!(
            session.input, "esto se estaba escribiendo",
            "the draft belongs to the person, not to the prompt"
        );
        assert_eq!(session.input_cursor, 4);
    }

    /// Esc from the answer goes back to the options without losing either
    /// side: the answer is kept for the next time the row is chosen, and the
    /// original draft stays parked until the question is answered or cancelled.
    #[test]
    fn esc_goes_back_to_the_options_and_rechoosing_brings_the_answer_back() {
        let mut app = app_with_question(&["uno", "dos"], true);
        {
            let session = app.active_session_mut().unwrap();
            session.input = "borrador".into();
            session.input_cursor = 4;
        }
        app.select_user_question_option(2);
        app.insert_text_at_cursor("respuesta larga");
        app.active_session_mut().unwrap().pending_images.push(
            blazer_common::llm::ImageAttachment::from_path("/tmp/respuesta.png"),
        );

        assert!(app.exit_pending_question_freeform());

        {
            let session = app.active_session().unwrap();
            let question = session.pending_user_question.as_ref().unwrap();
            assert!(!question.freeform_active);
            assert_eq!(question.freeform_answer, "respuesta larga");
            assert_eq!(question.freeform_answer_images.len(), 1);
            assert_eq!(question.parked_input.as_deref(), Some("borrador"));
            assert_eq!(session.input, "", "the options own the screen again");
            assert!(
                session.pending_images.is_empty(),
                "the answer's attachment does not leak into the options"
            );
        }

        // Choosing «Otra respuesta» again brings back what was written.
        app.select_user_question_option(2);

        let session = app.active_session().unwrap();
        let question = session.pending_user_question.as_ref().unwrap();
        assert!(question.freeform_active);
        assert_eq!(session.input, "respuesta larga");
        assert_eq!(session.pending_images.len(), 1);
        assert_eq!(question.parked_input.as_deref(), Some("borrador"));
    }

    /// Esc from the options cancels the question: the original draft is
    /// returned, still intact.
    #[test]
    fn cancelling_the_question_returns_the_parked_draft() {
        let mut app = app_with_question(&["uno", "dos"], true);
        app.active_session_mut().unwrap().input = "borrador".into();
        app.active_session_mut().unwrap().input_cursor = 8;
        app.select_user_question_option(2);
        app.insert_text_at_cursor("respuesta");
        app.exit_pending_question_freeform();

        assert!(app.cancel_pending_user_question());

        let session = app.active_session().unwrap();
        assert!(session.pending_user_question.is_none());
        assert_eq!(session.input, "borrador");
        assert_eq!(session.input_cursor, 8);
    }

    /// Decision 10.3: a question that offers several answers sends the rows
    /// that were ticked, in the order the question offered them, and the
    /// labels as the text the person reads back. A question of one answer
    /// sends the single row it stood on.
    #[test]
    fn a_question_of_several_answers_sends_the_rows_that_were_ticked() {
        use blazer_common::ask::{AskOption, AskPosition, AskQuestion};

        let mut app = app_with_question(&["pruebas", "docs", "informe"], true);
        let mut rx = host_channel(&mut app);
        {
            let question = app
                .active_session_mut()
                .unwrap()
                .pending_user_question
                .as_mut()
                .unwrap();
            question.rich = Some(AskQuestion {
                header: "Extras".into(),
                question: "¿Qué más quieres?".into(),
                options: ["pruebas", "docs", "informe"]
                    .iter()
                    .map(|label| AskOption {
                        label: label.to_string(),
                        description: None,
                        preview: None,
                    })
                    .collect(),
                multiple: true,
            });
            question.position = Some(AskPosition { index: 2, total: 3 });
        }

        // Enter on a row of a question of several answers ticks it; the row's
        // number and the pointer do the same.
        app.select_user_question_option(0);
        app.select_user_question_option(2);
        assert!(
            rx.try_recv().is_err(),
            "ticking is not answering: the question waits for Enter"
        );
        app.submit_pending_user_answer();

        match rx.try_recv() {
            Ok(HostMessage::UserInputSelection { selected, text }) => {
                assert_eq!(selected, vec![0, 2]);
                assert_eq!(text, "pruebas, informe");
            }
            other => panic!("the ticked rows must travel: {other:?}"),
        }
        assert!(app.active_session().unwrap().pending_user_question.is_none());
    }

    /// A single question of the form answers with the row it stood on, so the
    /// model gets the index and not only the words.
    #[test]
    fn a_rich_question_of_one_answer_sends_its_row_and_a_legacy_one_does_not() {
        use blazer_common::ask::{AskOption, AskQuestion};

        let mut app = app_with_question(&["uno", "dos"], true);
        let mut rx = host_channel(&mut app);
        app.active_session_mut()
            .unwrap()
            .pending_user_question
            .as_mut()
            .unwrap()
            .rich = Some(AskQuestion {
            header: "Forma".into(),
            question: "¿Cómo sigo?".into(),
            options: ["uno", "dos"]
                .iter()
                .map(|label| AskOption {
                    label: label.to_string(),
                    description: None,
                    preview: None,
                })
                .collect(),
            multiple: false,
        });
        app.select_user_question_option(1);
        match rx.try_recv() {
            Ok(HostMessage::UserInputSelection { selected, text }) => {
                assert_eq!(selected, vec![1]);
                assert_eq!(text, "dos");
            }
            other => panic!("a rich question carries its row: {other:?}"),
        }

        // The legacy question keeps the plain answer every surface has read
        // since the tool existed.
        let mut app = app_with_question(&["uno", "dos"], true);
        let mut rx = host_channel(&mut app);
        app.select_user_question_option(0);
        assert!(matches!(
            rx.try_recv(),
            Ok(HostMessage::UserInputResponse(answer)) if answer == "uno"
        ));
    }

    /// Choosing a listed option after Esc answers with it and still returns
    /// the parked draft.
    #[test]
    fn answering_an_option_after_esc_returns_the_parked_draft() {        let mut app = app_with_question(&["uno", "dos"], true);
        let mut rx = host_channel(&mut app);
        app.active_session_mut().unwrap().input = "borrador".into();
        app.select_user_question_option(2);
        app.insert_text_at_cursor("respuesta");
        app.exit_pending_question_freeform();

        app.select_user_question_option(0);

        assert!(matches!(
            rx.try_recv(),
            Ok(HostMessage::UserInputResponse(answer)) if answer == "uno"
        ));
        let session = app.active_session().unwrap();
        assert!(session.pending_user_question.is_none());
        assert_eq!(session.input, "borrador");
    }

    /// Typed characters while the answer is being written belong to the
    /// composer (the Windows keystroke burst arrives this way), and a number
    /// while the options are back re-opens the answer row.
    #[test]
    fn typing_while_answering_reaches_the_composer_and_a_digit_reopens_the_row() {
        let mut app = app_with_question(&["uno", "dos"], true);
        app.select_user_question_option(2);
        assert!(
            !app.type_into_pending_question('7'),
            "the question must not swallow a character meant for the answer"
        );
        app.insert_text_at_cursor("7");
        app.exit_pending_question_freeform();

        assert!(app.type_into_pending_question('3'));
        let session = app.active_session().unwrap();
        assert!(session.pending_user_question.as_ref().unwrap().freeform_active);
        assert_eq!(session.input, "7");
    }

    /// Option 1 is preselected, so pressing «1» — or any number — used to move a
    /// highlight that was already there: the prompt looked dead (2026-11-11).
    /// A digit is the answer now.
    #[test]
    fn a_digit_answers_the_question_instead_of_only_moving_the_highlight() {
        let mut app = app_with_question(&["uno", "dos", "tres"], false);
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        app.active_session_mut().unwrap().agent_host_tx = Some(tx);

        assert!(app.type_into_pending_question('2'));

        assert!(
            matches!(
                rx.try_recv(),
                Ok(HostMessage::UserInputResponse(answer)) if answer == "dos"
            ),
            "the number has to send the option it names"
        );
        assert!(
            app.active_session().unwrap().pending_user_question.is_none(),
            "answered, not merely highlighted"
        );
    }

    /// Picking the free-form row — by number or with the pointer — moves the
    /// answer into the normal input box: there is no answer to send yet.
    #[test]
    fn picking_the_free_form_row_hands_the_focus_to_the_composer() {
        let mut app = app_with_question(&["uno"], true);

        app.select_user_question_option(1);

        let session = app.active_session().unwrap();
        let question = session
            .pending_user_question
            .as_ref()
            .expect("the row takes the focus and waits");
        assert_eq!(question.selected_option, Some(1));
        assert!(question.freeform_active);
        assert_eq!(session.input, "");
    }

    /// Reported live 2026-11-13: arrows down to «Otra respuesta», Enter, and
    /// the prompt complained that it needed an answer while the box stayed
    /// locked — there was no way to write one. Enter on that row is the third
    /// way of choosing it (after its number and the pointer): it opens the
    /// box, and the next Enter sends what was written as the answer.
    #[test]
    fn enter_on_the_free_form_row_opens_the_box_instead_of_asking_for_an_answer() {
        let mut app = app_with_question(&["uno", "dos", "tres"], true);
        let mut rx = host_channel(&mut app);
        let notices_before = app.active_session().unwrap().messages.len();
        // The arrows only move the highlight.
        app.active_session_mut()
            .unwrap()
            .pending_user_question
            .as_mut()
            .unwrap()
            .selected_option = Some(3);

        app.submit_pending_user_answer();

        {
            let session = app.active_session().unwrap();
            let question = session
                .pending_user_question
                .as_ref()
                .expect("nothing was answered yet");
            assert!(question.freeform_active, "Enter opens the answer");
            assert_eq!(
                session.messages.len(),
                notices_before,
                "no complaint: there was nothing to send, only a row to open"
            );
        }
        assert!(rx.try_recv().is_err(), "nothing reaches the agent yet");

        app.insert_text_at_cursor("ninguna de las tres");
        app.submit_pending_user_answer();

        assert!(matches!(
            rx.try_recv(),
            Ok(HostMessage::UserInputResponse(answer)) if answer == "ninguna de las tres"
        ));
        assert!(app.active_session().unwrap().pending_user_question.is_none());
    }

    /// An open question has no options to choose from, so there is nothing a
    /// letter could be mistaken for: typing starts the answer.
    #[test]
    fn typing_starts_the_answer_of_a_question_without_options() {
        let mut app = app_with_question(&[], true);

        assert!(
            !app.type_into_pending_question('h'),
            "the letter belongs to the answer, the question must not swallow it"
        );

        let session = app.active_session().unwrap();
        assert!(session.pending_user_question.as_ref().unwrap().freeform_active);
    }

    /// With options on screen a letter is still not an answer: it must not
    /// open the row behind the person's back.
    #[test]
    fn a_letter_does_not_open_the_answer_while_there_are_options() {
        let mut app = app_with_question(&["uno", "dos"], true);

        assert!(app.type_into_pending_question('h'));

        let session = app.active_session().unwrap();
        assert!(!session.pending_user_question.as_ref().unwrap().freeform_active);
        assert_eq!(session.input, "");
    }
}

#[cfg(test)]
mod server_mode_tool_tests {
    use super::*;
    use blazer_core::SessionIndexEntry;

    /// A window with one session that lives in `folder` under the id `disk_id`.
    fn app_in(folder: &std::path::Path, disk_id: &str) -> App {
        let mut app = App::default();
        let key = app.active_session_id.clone().expect("a session");
        let state = app.sessions.get_mut(&key).expect("the panel");
        state.workspace_dir = Some(folder.to_path_buf());
        state.session = Some(SessionIndexEntry {
            id: disk_id.to_string(),
            title: None,
            preview: None,
            project_dir: Some(folder.display().to_string()),
            agent_slug: None,
            model: None,
            provider_id: None,
            parent_session_id: None,
            origin: None,
            created_at: "2026-12-04T00:00:00Z".into(),
            last_updated: "2026-12-04T00:00:00Z".into(),
        });
        app
    }

    /// In server mode the window runs the tool itself, and one window carries
    /// several sessions in several folders: a relative path lands in the folder
    /// of the session that asked, not in the one the process was started from.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_server_mode_tool_writes_in_the_folder_of_its_session() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let project = tempfile::TempDir::new().unwrap();
        let project_dir = std::fs::canonicalize(project.path()).unwrap();
        let process_cwd = std::env::current_dir().unwrap();
        assert_ne!(
            project_dir.as_path(),
            process_cwd.as_path(),
            "the test proves nothing if the session's folder is the process's"
        );
        let app = app_in(&project_dir, "sesion-107");

        let (ws_tx, mut ws_rx) = tokio::sync::mpsc::unbounded_channel();
        app.execute_or_forward_server_tool(
            ws_tx,
            ToolType::WriteFile,
            "call-1".into(),
            "write_file".into(),
            serde_json::json!({"path": "escrito.txt", "content": "hola\n"}),
            "approved_by_user".into(),
            "sesion-107".into(),
        );

        let message = ws_rx.recv().await.expect("the window answers the server");
        let WsMessage::Text(text) = message else {
            panic!("a tool result is a text frame, got {message:?}");
        };
        let answer: serde_json::Value =
            serde_json::from_str(text.as_str()).expect("the frame is the tool result");
        assert_eq!(
            answer.get("is_error").and_then(|value| value.as_bool()),
            Some(false),
            "the tool must not be refused: {answer}"
        );
        assert_eq!(
            std::fs::read_to_string(project_dir.join("escrito.txt")).unwrap_or_default(),
            "hola\n",
            "the file belongs to the session's folder {}",
            project_dir.display()
        );
        assert!(
            !process_cwd.join("escrito.txt").exists(),
            "nothing may land in the folder the process was started in ({})",
            process_cwd.display()
        );
    }

    /// A session no panel here holds has no folder this window knows. The tool
    /// is not run in the process's folder instead: it is refused, and says why.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_tool_for_a_session_the_window_does_not_hold_is_refused() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let app = App::default();

        let (ws_tx, mut ws_rx) = tokio::sync::mpsc::unbounded_channel();
        app.execute_or_forward_server_tool(
            ws_tx,
            ToolType::WriteFile,
            "call-2".into(),
            "write_file".into(),
            serde_json::json!({"path": "nadie.txt", "content": "hola\n"}),
            "approved_by_user".into(),
            "una-sesion-que-no-esta".into(),
        );

        let message = ws_rx.recv().await.expect("the window answers the server");
        let WsMessage::Text(text) = message else {
            panic!("a tool result is a text frame, got {message:?}");
        };
        let answer: serde_json::Value =
            serde_json::from_str(text.as_str()).expect("the frame is the tool result");
        assert_eq!(
            answer.get("is_error").and_then(|value| value.as_bool()),
            Some(true),
            "a relative path with no known folder is refused: {answer}"
        );
        assert!(
            answer
                .get("output")
                .and_then(|value| value.as_str())
                .is_some_and(|output| output.contains("carpeta") && output.contains("folder")),
            "the refusal has to say the folder is missing: {answer}"
        );
        assert!(!std::path::Path::new("nadie.txt").exists());
    }
}

/// What «always» would remember on a card that asks to leave the jail, or
/// `None` for every other card. The gate writes it; the model cannot.
pub(super) fn jail_exit_rule(card: &super::models::PendingApproval) -> Option<&str> {
    (card.tool_name == "bash")
        .then(|| card.args.get(blazer_core::tools::jail_exit::EXIT_RULE_ARG))
        .flatten()
        .and_then(|rule| rule.as_str())
}

#[cfg(test)]
mod jail_exit_card_tests {
    use super::*;

    fn app_with_card(
        args: serde_json::Value,
    ) -> (App, tokio::sync::mpsc::UnboundedReceiver<HostMessage>) {
        let mut app = App::default();
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let session = app.active_session_mut().unwrap();
        session.agent_host_tx = Some(tx);
        session
            .pending_approvals
            .push(crate::tui::models::PendingApproval {
                id: "tool-exit-1".into(),
                tool_name: "bash".into(),
                args,
                risk_warning: None,
                preview: None,
                review_note: None,
            });
        (app, rx)
    }

    fn exit_args() -> serde_json::Value {
        serde_json::json!({
            "command": "../cargo-safe.sh test",
            "outside_jail": "necesita systemd",
            "outside_jail_rule": "/x/cargo-safe.sh test …",
        })
    }

    /// Neither answer remembers `bash` as a tool: that would open every
    /// command of the session because of one.
    #[test]
    fn the_answers_are_about_the_command_and_never_about_bash() {
        for always in [false, true] {
            let (mut app, mut rx) = app_with_card(exit_args());
            assert!(app.answer_card_about_one_thing(always));
            let session = app.active_session().unwrap();
            assert!(session.pending_approvals.is_empty());
            assert!(!session.session_approved.contains("bash"));
            match (always, rx.try_recv()) {
                (false, Ok(HostMessage::ApproveTool { tool_id })) => {
                    assert_eq!(tool_id, "tool-exit-1")
                }
                (true, Ok(HostMessage::ApproveToolWithPayload { payload, .. })) => {
                    assert_eq!(payload["remember_outside_jail"], true)
                }
                other => panic!("the wrong answer reached the agent: {other:?}"),
            }
        }
    }

    #[test]
    fn an_ordinary_command_is_left_to_the_ordinary_options() {
        let (mut app, mut rx) = app_with_card(serde_json::json!({ "command": "ls" }));
        assert!(!app.answer_card_about_one_thing(true));
        assert_eq!(app.active_session().unwrap().pending_approvals.len(), 1);
        assert!(rx.try_recv().is_err());
    }
}

#[cfg(test)]
mod env_request_approval_tests {
    use super::*;

    fn app_with_env_request_card(name: &str) -> (App, tokio::sync::mpsc::UnboundedReceiver<HostMessage>) {
        let mut app = App::default();
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        {
            let session = app.active_session_mut().unwrap();
            session.agent_host_tx = Some(tx);
            session.pending_approvals.push(crate::tui::models::PendingApproval {
                id: "tool-env-1".into(),
                tool_name: "env_request".into(),
                args: serde_json::json!({
                    "name": name,
                    "reason": "the CI needs it for uploads"
                }),
                risk_warning: None,
                preview: None,
                review_note: None,
            });
        }
        (app, rx)
    }

    /// «Sí» on an `env_request` card (lote 223): the variable is granted to
    /// this conversation, the approval reaches the agent, and — unlike the
    /// generic option 2 — nothing is remembered about the TOOL, because
    /// "always allow env_request" would promise every variable the agent
    /// cares to name later.
    #[test]
    fn a_yes_grants_the_variable_to_this_conversation_and_not_to_the_tool() {
        let (mut app, mut rx) = app_with_env_request_card("GH_TOKEN");

        app.approve_env_request(false);

        let session = app.active_session().unwrap();
        assert!(
            session.pending_approvals.is_empty(),
            "the card is answered and gone"
        );
        assert!(
            session.jail_env_pass.contains("GH_TOKEN"),
            "the next turn is built with this grant: {:?}",
            session.jail_env_pass
        );
        assert!(
            !session.session_approved.contains("env_request"),
            "the tool itself is never remembered as always allowed"
        );
        match rx.try_recv() {
            Ok(HostMessage::ApproveTool { tool_id }) => {
                assert_eq!(tool_id, "tool-env-1", "the agent got its yes");
            }
            other => panic!("the approval never reached the agent: {other:?}"),
        }
    }

    /// «Siempre» writes the same grant to `[sandbox] pass_env`, so a
    /// conversation that has not started yet is born with the door open.
    /// The file is this test's own: the config path override is thread-local
    /// on purpose (see `config_paths::test_override`).
    #[test]
    fn an_always_grant_writes_the_config_for_every_conversation() {
        let dir = tempfile::TempDir::new().expect("temp dir");
        let path = dir.path().join("blazer-client.toml");
        let _guard =
            crate::tui::config_paths::test_override::override_client_config_path(path.clone());
        let (mut app, _rx) = app_with_env_request_card("GH_TOKEN");

        app.approve_env_request(true);

        let session = app.active_session().unwrap();
        assert!(session.jail_env_pass.contains("GH_TOKEN"));

        // What the file itself says, read as the next start would read it —
        // without going through the struct this lot added the field to.
        let text = std::fs::read_to_string(&path).expect("the config was written");
        let parsed: toml::Value = toml::from_str(&text).expect("and it is still toml");
        let stored = parsed
            .get("sandbox")
            .and_then(|sandbox| sandbox.get("pass_env"))
            .and_then(|list| list.as_array())
            .expect("the [sandbox] table carries the list");
        assert!(
            stored
                .iter()
                .any(|value| value.as_str() == Some("GH_TOKEN")),
            "the file holds the grant: {text}"
        );

        // And the fresh per-turn read sees it, the way the next turn will.
        assert!(App::sandbox_pass_env().contains(&"GH_TOKEN".to_string()));
    }
}

#[cfg(test)]
mod deny_reason_tests {
    use super::*;

    /// Lote 226 — «No, y te digo por qué»: the reason rides the rejection, so
    /// the model reads it as the result of the call it answers, and the card
    /// shows it beside that call. It is not queued as a user message and the
    /// turn is not abandoned — that is what let a `sub_agent_result` wake a
    /// turn before the reason was ever read.
    #[tokio::test]
    async fn a_reason_said_no_travels_with_the_rejection_and_stays_on_the_card() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let mut app = App::default();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let sid = app.active_session_id.clone().expect("a session");
        {
            let session = app.sessions.get_mut(&sid).unwrap();
            session.agent_host_tx = Some(tx);
            session.pending_approvals.push(crate::tui::models::PendingApproval {
                id: "tool-1".into(),
                tool_name: "bash".into(),
                args: serde_json::json!({ "command": "git push" }),
                risk_warning: None,
                preview: None,
                review_note: None,
            });
            let mut stream = crate::tui::models::StreamingResponse::new();
            stream.tool_results.push(ToolExecution {
                id: "tool-1".into(),
                tool_name: "bash".into(),
                args: serde_json::json!({ "command": "git push" }),
                status: ToolStatus::AwaitingApproval,
                result: None,
            });
            session.streaming_response = Some(stream);
        }

        app.deny_pending_tool_with_reason(Some("no quiero publicar nada"))
            .await;

        match rx.try_recv() {
            Ok(HostMessage::RejectTool { tool_id, reason }) => {
                assert_eq!(tool_id, "tool-1");
                assert_eq!(
                    reason.as_deref(),
                    Some("no quiero publicar nada"),
                    "the reason goes to the agent with the rejection"
                );
            }
            other => panic!("the rejection never reached the agent: {other:?}"),
        }
        let session = app.sessions.get(&sid).unwrap();
        let tool = &session.streaming_response.as_ref().unwrap().tool_results[0];
        assert!(matches!(tool.status, ToolStatus::Rejected));
        assert_eq!(
            tool.result.as_ref().map(|result| result.output.as_str()),
            Some("no quiero publicar nada"),
            "the card says why, on the call it happened to"
        );
        assert!(
            app.command_queue().is_empty(),
            "the reason is not a message of its own: {:?}",
            app.command_queue().len()
        );
        assert_eq!(
            app.status,
            AppStatus::Generating,
            "the turn goes on with the reason instead of being abandoned"
        );
    }
}
