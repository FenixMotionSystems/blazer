use super::*;

impl App {
    pub(super) fn send_active_reminder(&mut self, text: String) -> bool {
        let tx = self
            .active_session()
            .and_then(|session| session.agent_host_tx.clone());
        let Some(tx) = tx else {
            return false;
        };
        let images = self
            .active_session_mut()
            .map(|session| std::mem::take(&mut session.pending_images))
            .unwrap_or_default();
        if tx
            .send(HostMessage::Reminder {
                text: text.clone(),
                images: images.clone(),
            })
            .is_err()
        {
            if let Some(session) = self.active_session_mut() {
                session.pending_images.extend(images);
            }
            return false;
        }
        self.push_reminder_message(text, &images);
        true
    }

    pub(super) fn push_reminder_message(&mut self, content: String, images: &[ImageAttachment]) {
        let follow_bottom = self.is_scrolled_to_bottom();
        let mut message = ChatMessage::new_user(content);
        message.kind = Some(blazer_core::session::REMINDER_KIND.to_string());
        for image in images {
            let name = std::path::Path::new(&image.path)
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| image.path.clone());
            message.attachments.push(blazer_common::ChatAttachment {
                id: uuid::Uuid::new_v4().to_string(),
                name,
                mime_type: Some(image.mime_type.clone()),
                kind: Some("image".to_string()),
                relative_path: Some(image.path.clone()),
                size_bytes: std::fs::metadata(&image.path).map(|metadata| metadata.len()).ok(),
            });
        }
        if let Some(session) = self.active_session_mut() {
            session.messages.push(message);
        }
        if follow_bottom {
            self.scroll_to_bottom();
        }
        self.save_history();
    }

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
                    kind: None,
                    timestamp: chrono::Local::now().into(),
                });
            }
        }
        if let Some(s) = self.active_session_mut() {
            s.active_tool_catalog.clear();
            s.tool_start_times.clear();
        }
        // Follow the finalized message only if the view is already at the
        // bottom — finishing a turn must not yank the user out of whatever
        // they scrolled up to read (2026-07-05 live finding).
        if self.is_scrolled_to_bottom() {
            self.scroll_to_bottom();
        }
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

#[cfg(test)]
mod reminder_dispatch_tests {
    use super::*;

    #[test]
    fn sends_text_and_images_and_adds_visible_bubble() {
        let mut app = App::default();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let session = app.active_session_mut().unwrap();
        session.agent_host_tx = Some(tx);
        session.pending_images.push(ImageAttachment {
            path: "/tmp/reminder.png".into(),
            mime_type: "image/png".into(),
        });

        assert!(app.send_active_reminder("Mira esta captura".into()));
        match rx.try_recv().expect("HostMessage::Reminder") {
            HostMessage::Reminder { text, images } => {
                assert_eq!(text, "Mira esta captura");
                assert_eq!(images.len(), 1);
                assert_eq!(images[0].path, "/tmp/reminder.png");
            }
            other => panic!("unexpected host message: {other:?}"),
        }
        let message = app.active_session().unwrap().messages.last().unwrap();
        assert_eq!(message.content, "Mira esta captura");
        assert_eq!(message.kind.as_deref(), Some("reminder"));
        assert_eq!(message.attachments.len(), 1);
        assert_eq!(message.attachments[0].name, "reminder.png");
        assert!(app.active_session().unwrap().pending_images.is_empty());
    }

    #[test]
    fn restores_images_when_agent_channel_is_closed() {
        let mut app = App::default();
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let session = app.active_session_mut().unwrap();
        session.agent_host_tx = Some(tx);
        session.pending_images.push(ImageAttachment {
            path: "/tmp/retry.png".into(),
            mime_type: "image/png".into(),
        });
        drop(rx);

        assert!(!app.send_active_reminder("retry".into()));
        assert!(app.active_session().unwrap().messages.is_empty());
        assert_eq!(app.active_session().unwrap().pending_images.len(), 1);
    }
}
