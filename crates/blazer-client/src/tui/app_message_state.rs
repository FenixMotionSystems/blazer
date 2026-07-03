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
                stream.content = Self::summarize_tool_activity(&self.lang, &stream.tool_results);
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
                    self.push_system_message(Self::empty_stream_diagnostic(&self.lang, &stream));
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
        self.maybe_generate_local_session_metadata();
        self.save_history();
    }

    fn empty_stream_diagnostic(lang: &LanguageIdentifier, stream: &StreamingResponse) -> String {
        let error = stream
            .last_error
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty());
        let mut lines = if let Some(error) = error {
            vec![
                i18n::t_simple(lang, "empty-stream-provider-error").to_string(),
                error.to_string(),
            ]
        } else {
            vec![i18n::t_simple(lang, "empty-stream-no-output").to_string()]
        };
        if let Some(reason) = stream
            .finish_reason
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            lines.push(format!("finish_reason: {}", reason));
        }
        if stream.last_input_tokens > 0 || stream.last_output_tokens > 0 {
            lines.push(format!(
                "tokens: in {} / out {}",
                stream.last_input_tokens, stream.last_output_tokens
            ));
        }
        if let Some(duration_ms) = stream.duration_ms {
            lines.push(
                i18n::t(
                    lang,
                    "empty-stream-duration",
                    &[("duration", &duration_ms.to_string())],
                )
                .to_string(),
            );
        }
        lines.push(
            i18n::t(
                lang,
                "empty-stream-chunks",
                &[
                    ("text", &stream.content_chunks.to_string()),
                    ("think", &stream.thinking_chunks.to_string()),
                    ("tools", &stream.tool_results.len().to_string()),
                ],
            )
            .to_string(),
        );
        if stream.last_error.is_none()
            && stream.finish_reason.is_none()
            && stream.last_output_tokens == 0
            && stream.content_chunks == 0
            && stream.thinking_chunks == 0
        {
            lines.push(i18n::t_simple(lang, "empty-stream-diagnostic").to_string());
        }

        lines.join("\n")
    }

    pub(super) fn begin_streaming_segment(&mut self) {
        if let Some(s) = self.active_session_mut() {
            if s.streaming_response.is_none() {
                s.streaming_response = Some(StreamingResponse::new());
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

    pub(super) fn summarize_tool_activity(
        lang: &LanguageIdentifier,
        tool_results: &[ToolExecution],
    ) -> String {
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

        let mut summary = i18n::t_simple(lang, "tool-activity-header").to_string();
        summary.push_str(&parts.join("\n- "));
        if tool_results.len() > 4 {
            summary.push_str(&i18n::t(
                lang,
                "tool-activity-more",
                &[("count", &(tool_results.len() - 4).to_string())],
            ));
        }
        summary
    }
}
