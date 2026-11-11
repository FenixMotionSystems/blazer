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
            ToolStatus::Success { duration_ms } => ("Success".into(), format!("{}ms", duration_ms)),
            ToolStatus::Error { message } => ("Error".into(), message.clone()),
            ToolStatus::Running {
                percent,
                elapsed_ms,
            } => ("Running".into(), format!("{}% ({}ms)", percent, elapsed_ms)),
            ToolStatus::AwaitingApproval => ("Awaiting Approval".into(), "-".into()),
            ToolStatus::Pending => ("Pending".into(), "-".into()),
            ToolStatus::Rejected => ("Rejected".into(), "-".into()),
        };

        let mut left_lines = vec![];
        let mut right_lines = vec![];
        let mut diff_lines = vec![];
        let mut output_lines = vec![];
        let mut is_diff = false;
        let mut is_creation = false;

        if let Some(result) = &tool.result {
            match tool.tool_name.as_str() {
                "edit_file" => {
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
        self.modal = None;
        self.modal_scroll = 0;
        self.modal_rendered_area = None;
        // A borrowed picker closed by anything other than its own keys leaves
        // nothing to return to: drop the `/models` it was standing in for.
        self.parked_task_models = None;
        self.task_picker_row = None;
        self.task_picker_provider = None;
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
        let session_id = self.active_session_id.clone();
        let (approval, has_agent_tx, server_session_id, pending_empty_after) = {
            let s = match session_id.as_ref().and_then(|id| self.sessions.get_mut(id)) {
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
                .or_else(|| session_id.clone())
                .unwrap_or_default();
            (
                approval,
                s.agent_host_tx.clone(),
                server_session_id,
                s.pending_approvals.is_empty(),
            )
        };

        // Direct mode: send ApproveTool to the local agent — it executes server-side.
        if let Some(tx) = &has_agent_tx {
            let _ = tx.send(HostMessage::ApproveTool {
                tool_id: approval.id.clone(),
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

        if pending_empty_after {
            self.status = AppStatus::Generating;
        }
        self.save_history();
    }

    pub(super) async fn deny_pending_tool(&mut self) {
        let s = match self
            .active_session_id
            .as_ref()
            .and_then(|id| self.sessions.get_mut(id))
        {
            Some(s) => s,
            None => return,
        };
        if s.pending_approvals.is_empty() {
            return;
        }
        let approval = s.pending_approvals.remove(0);
        if let Some(tx) = &s.agent_host_tx {
            let _ = tx.send(HostMessage::RejectTool {
                tool_id: approval.id.clone(),
            });
        }
        if let Some(ws_tx) = &self.server_ws_tx {
            if let Ok(json) = serde_json::to_string(&ClientMessage::RejectToolExecution {
                id: approval.id.clone(),
            }) {
                let _ = ws_tx.send(WsMessage::Text(json.into()));
            }
        }
        s.denied_tool_ids.insert(approval.id.clone());
        if let Some(ref mut stream) = s.streaming_response {
            if let Some(tool) = stream.tool_results.iter_mut().find(|t| t.id == approval.id) {
                tool.status = ToolStatus::Rejected;
            }
        }
        if s.pending_approvals.is_empty() {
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

    /// A character typed while a question is on screen. Digits are the answer
    /// now, not just a move of the highlight: option 1 is preselected, so
    /// pressing «1» (or clicking it) used to do nothing visible at all
    /// (2026-11-11). The free-form row only takes the focus — a digit typed
    /// there belongs in the text. Returns true when the question consumed it,
    /// which is every case: nothing may leak to the composer.
    pub(super) fn type_into_pending_question(&mut self, c: char) -> bool {
        let Some(question) = self
            .active_session_mut()
            .and_then(|s| s.pending_user_question.as_mut())
        else {
            return false;
        };
        let freeform_idx = question.options.len();
        let total = freeform_idx + usize::from(question.allow_freeform);
        let is_freeform_sel =
            question.allow_freeform && question.selected_option == Some(freeform_idx);
        if is_freeform_sel {
            question
                .freeform_input
                .insert(question.freeform_cursor, c);
            question.freeform_cursor += c.len_utf8();
            return true;
        }
        let Some(digit) = c.to_digit(10).map(|n| n as usize) else {
            return true;
        };
        if digit < 1 || digit > total {
            return true;
        }
        question.selected_option = Some(digit - 1);
        if question.allow_freeform && digit - 1 == freeform_idx {
            return true;
        }
        self.submit_pending_user_answer();
        true
    }

    /// Choosing an option with the pointer selects it and answers with it, the
    /// same as pressing its number: a click that only highlighted a row already
    /// highlighted looked like a dead button (2026-11-11). The free-form row
    /// only takes the focus.
    pub(super) fn select_user_question_option(&mut self, index: usize) {
        let Some(question) = self
            .active_session_mut()
            .and_then(|s| s.pending_user_question.as_mut())
        else {
            return;
        };
        question.selected_option = Some(index);
        if question.allow_freeform && index == question.options.len() {
            return;
        }
        self.submit_pending_user_answer();
    }

    pub(super) fn submit_pending_user_answer(&mut self) {
        let Some(question) = self
            .active_session()
            .and_then(|s| s.pending_user_question.as_ref())
        else {
            return;
        };

        let is_freeform_selected =
            question.allow_freeform && question.selected_option == Some(question.options.len());
        let answer = if is_freeform_selected {
            question.freeform_input.trim().to_string()
        } else if let Some(index) = question.selected_option {
            question.options.get(index).cloned().unwrap_or_default()
        } else {
            String::new()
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
                let _ = tx.send(HostMessage::UserInputResponse(answer.clone()));
            }
        }
        if let Some(ws_tx) = &self.server_ws_tx {
            if let Ok(json) = serde_json::to_string(&ClientMessage::AnswerUserQuestion {
                session_id: server_session_id,
                id: String::new(),
                answer: answer.clone(),
            }) {
                let _ = ws_tx.send(WsMessage::Text(json.into()));
            }
        }

        // Nothing is pushed to the transcript here: the call's own record
        // (question and answer) is what draws the card, live and on reload.
        if let Some(s) = self.active_session_mut() {
            s.pending_user_question = None;
            s.input.clear();
            s.input_cursor = 0;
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
            freeform_input: String::new(),
            freeform_cursor: 0,
        });
        app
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

    /// With the free-form row in focus a digit is text, not an option number.
    #[test]
    fn a_digit_goes_into_the_text_when_the_free_form_row_is_selected() {
        let mut app = app_with_question(&["uno", "dos"], true);
        app.active_session_mut()
            .unwrap()
            .pending_user_question
            .as_mut()
            .unwrap()
            .selected_option = Some(2);

        assert!(app.type_into_pending_question('7'));

        let question = app
            .active_session()
            .unwrap()
            .pending_user_question
            .as_ref()
            .expect("still waiting for the text");
        assert_eq!(question.freeform_input, "7");
        assert_eq!(question.selected_option, Some(2), "the row keeps the focus");
    }

    /// Picking the free-form row — by number or with the pointer — only takes
    /// the focus: there is no answer to send yet.
    #[test]
    fn picking_the_free_form_row_only_takes_the_focus() {
        let mut app = app_with_question(&["uno"], true);

        app.select_user_question_option(1);

        let question = app
            .active_session()
            .unwrap()
            .pending_user_question
            .as_ref()
            .expect("the row takes the focus and waits");
        assert_eq!(question.selected_option, Some(1));
    }
}
