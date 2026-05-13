use super::*;

impl App {
    pub(super) fn finalize_streaming_message(&mut self) {
        let stream = {
            let s = match self.active_session_mut() {
                Some(s) => s,
                None => return,
            };
            s.streaming_response.take()
        };
        if let Some(mut stream) = stream {
            if stream.content.trim().is_empty() && !stream.tool_results.is_empty() {
                stream.content = Self::summarize_tool_activity(&stream.tool_results);
            }
            let has_visible_payload = !stream.content.trim().is_empty()
                || stream.thinking.chars().any(|ch| !ch.is_whitespace())
                || !stream.tool_results.is_empty();

            if !has_visible_payload {
                let suppress_warning = self.active_session_mut().map_or(false, |s| {
                    let suppress = s.suppress_next_empty_stream_warning;
                    s.suppress_next_empty_stream_warning = false;
                    suppress
                });
                if !suppress_warning {
                    self.push_system_message(
                        "El modelo no devolvió texto ni herramientas visibles para este mensaje.",
                    );
                }
                self.scroll_to_bottom();
                self.save_history();
                return;
            }

            let id = uuid::Uuid::new_v4().to_string();
            if let Some(s) = self.active_session_mut() {
                s.suppress_next_empty_stream_warning = false;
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
                    timestamp: chrono::Local::now().into(),
                });
            }
        }
        if let Some(s) = self.active_session_mut() {
            s.active_tool_catalog.clear();
            s.tool_start_times.clear();
        }
        self.scroll_to_bottom();
        // In server mode the agent runs remotely and never writes to the local JSONL.
        // Persist the completed turn (last user + last assistant message) locally so
        // the session can be resumed later from the /sessions picker.
        if Self::resolved_connection_mode() == "server" {
            self.persist_server_mode_turn_to_jsonl();
        }
        self.save_history();
        self.maybe_generate_local_session_metadata();
        self.save_history();
    }

    /// Append the most recent user + assistant exchange to the local JSONL so
    /// server-mode sessions are preserved for later /sessions loading.
    pub(super) fn persist_server_mode_turn_to_jsonl(&self) {
        let s = match self.active_session() {
            Some(s) => s,
            None => return,
        };
        let Some(session) = &s.session else {
            return;
        };
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let mut store = match SessionStore::new_for_project(&cwd, &session.id) {
            Ok(s) => s,
            Err(_) => return,
        };
        let ts = now_ts();
        // Find the last user message and last assistant message.
        let last_user = s
            .messages
            .iter()
            .rev()
            .find(|m| matches!(m.role, MessageRole::User));
        let last_assistant = s
            .messages
            .iter()
            .rev()
            .find(|m| matches!(m.role, MessageRole::Assistant));
        if let Some(user_msg) = last_user {
            let _ = store.append(&SessionEntry::User {
                content: user_msg.content.clone(),
                ts: ts.clone(),
            });
        }
        if let Some(asst_msg) = last_assistant {
            let _ = store.append(&SessionEntry::Assistant {
                content: asst_msg.content.clone(),
                thinking: asst_msg.thinking.clone(),
                ts: ts.clone(),
                input_tokens: None,
                output_tokens: None,
                model: None,
                provider: None,
            });
        }
    }

    pub(super) fn begin_streaming_segment(&mut self) {
        if let Some(s) = self.active_session_mut() {
            if s.streaming_response.is_none() {
                s.streaming_response = Some(StreamingResponse {
                    thinking: String::new(),
                    content: String::new(),
                    tool_results: vec![],
                    partial_tool: None,
                });
            }
        }
    }

    pub(super) fn should_roll_stream_before_tool(&self) -> bool {
        self.active_session()
            .and_then(|s| s.streaming_response.as_ref())
            .is_some_and(|stream| {
                !stream.thinking.trim().is_empty() || !stream.content.trim().is_empty()
            })
    }

    pub(super) fn should_roll_stream_after_tool_phase(&self) -> bool {
        self.active_session()
            .and_then(|s| s.streaming_response.as_ref())
            .is_some_and(|stream| {
                !stream.tool_results.is_empty()
                    && stream.thinking.trim().is_empty()
                    && stream.content.trim().is_empty()
            })
    }

    pub(super) fn ensure_tool_entry<'a>(
        stream: &'a mut StreamingResponse,
        tool_id: &str,
        tool_name: &str,
        args: serde_json::Value,
    ) -> &'a mut ToolExecution {
        if let Some(index) = stream
            .tool_results
            .iter()
            .position(|tool| tool.id == tool_id)
        {
            return &mut stream.tool_results[index];
        }
        stream.tool_results.push(ToolExecution {
            id: tool_id.to_string(),
            tool_name: tool_name.to_string(),
            args,
            status: ToolStatus::Pending,
            result: None,
        });
        let index = stream.tool_results.len().saturating_sub(1);
        &mut stream.tool_results[index]
    }

    pub(super) fn ensure_tool_entry_from_stub<'a>(
        stream: &'a mut StreamingResponse,
        tool_id: &str,
        fallback: Option<ToolStub>,
    ) -> &'a mut ToolExecution {
        if let Some(index) = stream
            .tool_results
            .iter()
            .position(|tool| tool.id == tool_id)
        {
            return &mut stream.tool_results[index];
        }
        let (tool_name, args) = fallback
            .map(|stub| (stub.tool_name, stub.args))
            .unwrap_or_else(|| ("tool".to_string(), serde_json::json!({})));
        stream.tool_results.push(ToolExecution {
            id: tool_id.to_string(),
            tool_name,
            args,
            status: ToolStatus::Pending,
            result: None,
        });
        let index = stream.tool_results.len().saturating_sub(1);
        &mut stream.tool_results[index]
    }

    pub(super) fn summarize_tool_activity(tool_results: &[ToolExecution]) -> String {
        let mut parts = Vec::new();
        for tool in tool_results.iter().take(4) {
            let status = match &tool.status {
                ToolStatus::Success { .. } => "ok",
                ToolStatus::Error { .. } => "error",
                ToolStatus::AwaitingApproval => "approval",
                ToolStatus::Rejected => "rejected",
                ToolStatus::Running { .. } => "running",
                ToolStatus::Pending => "pending",
            };
            parts.push(format!("{} ({})", tool.tool_name, status));
        }

        let mut summary = String::from("Actividad de herramientas:\n- ");
        summary.push_str(&parts.join("\n- "));
        if tool_results.len() > 4 {
            summary.push_str(&format!("\n- … {} más", tool_results.len() - 4));
        }
        summary
    }
}
