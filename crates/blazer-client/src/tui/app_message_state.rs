use super::*;

impl App {
    /// Queue a message for the agent that is working: it waits in the visible
    /// queue — where it can still be recalled or withdrawn like any other —
    /// and in the session's injection box, and reaches the model at the next
    /// pause between calls. Only then does it enter the transcript, as the
    /// ordinary user message it is. False when nobody is listening: the
    /// caller then sends it as a normal turn.
    pub(super) fn send_active_reminder(&mut self, text: String) -> bool {
        let Some(session) = self.active_session_mut() else {
            return false;
        };
        let listening = session
            .agent_host_tx
            .as_ref()
            .is_some_and(|tx| !tx.is_closed());
        if !listening {
            return false;
        }
        let images = std::mem::take(&mut session.pending_images);
        let id = uuid::Uuid::new_v4().to_string();
        session
            .injection_box
            .push(blazer_core::injection_box::PendingInjection {
                id: id.clone(),
                text: text.clone(),
                note: None,
                images: images.clone(),
                images_stored: false,
                locked: false,
            });
        // Recallable with the arrows, like any other message sent.
        if session.input_history.last() != Some(&text) {
            session.input_history.push(text.clone());
        }
        session.input_history_index = None;
        // The session's own queue: the reminder is the one that was just put in
        // this session's box, so it waits — and is shown, recalled or withdrawn
        // — in this session and nowhere else (03-12).
        self.command_queue().push(
            QueuedCommand::Reminder { id, text, images },
            CommandPriority::Normal,
        );
        true
    }

    /// Empty the queue, taking its reminders out of the boxes they wait in.
    /// Test-only: nothing empties the queue wholesale in the product.
    #[cfg(test)]
    pub(super) fn clear_command_queue(&mut self) {
        for id in self.command_queue().reminder_ids() {
            self.withdraw_reminder(&id);
        }
        self.command_queue().clear();
    }

    /// Bring every message the person queued back to the composer, in the
    /// order it was going to be sent, and return how many came back. The
    /// draft already in the box is kept after them. Commands and app-composed
    /// wakes stay queued: they are not text the person wrote.
    pub(super) fn recover_queued_user_messages(&mut self) -> usize {
        // With no panel to put them in, leave the queue alone rather than
        // draining it into nowhere.
        if self.active_session().is_none() {
            return 0;
        }
        let mut texts = Vec::new();
        let mut images = Vec::new();
        let mut recovered = 0;
        for command in self.command_queue().take_user_messages() {
            match command {
                QueuedCommand::UserTurn { text, images: pasted, .. } => {
                    texts.push(text);
                    images.extend(pasted);
                    recovered += 1;
                }
                QueuedCommand::Reminder {
                    id,
                    text,
                    images: pasted,
                } => {
                    // Recalled is not delivered: the reminder must leave the
                    // box before the agent reads it.
                    self.withdraw_reminder(&id);
                    texts.push(text);
                    images.extend(pasted);
                    recovered += 1;
                }
                QueuedCommand::UserMessage(text) => {
                    texts.push(text);
                    recovered += 1;
                }
                _ => {}
            }
        }
        if recovered == 0 {
            return 0;
        }
        let Some(session) = self.active_session_mut() else {
            return 0;
        };
        let draft = std::mem::take(&mut session.input);
        let mut combined = texts.join("\n\n");
        if !draft.is_empty() {
            if !combined.is_empty() {
                combined.push_str("\n\n");
            }
            combined.push_str(&draft);
        }
        session.input = combined;
        session.input_cursor = session.input.len();
        // The recalled pictures come before the draft's own, matching the
        // order of their text in the box.
        let mut all_images = images;
        all_images.append(&mut session.pending_images);
        session.pending_images = all_images;
        self.clear_input_selection();
        self.command_menu_selected = None;
        self.mention_popup_selected = None;
        recovered
    }

    /// Take a reminder out of the box it waits in, so the agent cannot read it.
    /// The queue and the box are the session's own, so the box is the one in
    /// front: a reminder recalled here is never left behind in another panel.
    pub(super) fn withdraw_reminder(&self, id: &str) {
        if let Some(session) = self.active_session() {
            session.injection_box.remove(id);
        }
    }

    /// Esc while the agent works: the turn stops and what the person had
    /// queued for after it comes back to the composer, instead of leaving on
    /// its own as a new turn. Codex gives it back with Shift+←; here the same
    /// key that says «stop» also says «you keep what you wrote».
    ///
    /// Only their own messages come back: orders and the app's own wakes keep
    /// waiting, as Ctrl+Shift+T already decides. Returns how many did.
    pub(super) fn cancel_the_turn_and_take_the_queue_back(&mut self) -> usize {
        self.abandon_active_turn();
        // If «Otra respuesta» had borrowed the composer, the parked draft comes
        // back with the cancelled turn.
        self.cancel_pending_user_question();
        self.deny_input = None;
        self.active_goal_objective = None;
        self.recover_queued_user_messages()
    }

    /// Alt+↑: the topmost message the person wrote changes kind. «At the end»
    /// jumps to «now» (read at the next safe step, with no interruption); a
    /// «now» the model has not read yet goes back to the end of the turn.
    ///
    /// Orders and the app's own wakes are not theirs to move and stay where
    /// they are. A message can only become «now» while an agent is there to
    /// read it: without one, nothing changes and the caller says why.
    pub(super) fn flip_queued_message_kind(&mut self) -> QueuedKindFlip {
        // The way back needs nothing running: the reminder is still waiting in
        // the box, and taking it out of there is the whole job.
        if let Some(id) = self.command_queue().demote_first_user_message() {
            self.withdraw_reminder(&id);
            return QueuedKindFlip::Demoted;
        }
        // «Now» means the next safe step, which needs an agent to reach it.
        let listening = self.active_session().is_some_and(|session| {
            session
                .agent_host_tx
                .as_ref()
                .is_some_and(|tx| !tx.is_closed())
        });
        if !listening {
            return QueuedKindFlip::NobodyListening;
        }
        let id = uuid::Uuid::new_v4().to_string();
        let Some((text, images)) = self.command_queue().promote_first_user_message(id.clone())
        else {
            return QueuedKindFlip::Nothing;
        };
        if let Some(session) = self.active_session_mut() {
            // The box is this session's own, and the pictures travel with the
            // words — the same entry Ctrl+Enter would have made.
            session
                .injection_box
                .push(blazer_core::injection_box::PendingInjection {
                    id,
                    text,
                    note: None,
                    images,
                    images_stored: false,
                    locked: false,
                });
        }
        QueuedKindFlip::Promoted
    }

    /// The chips a message's pictures travel with, the same shape a turn's
    /// message carries.
    pub(super) fn chat_image_attachments(
        images: &[ImageAttachment],
    ) -> Vec<blazer_common::ChatAttachment> {
        images
            .iter()
            .map(|image| {
                let name = std::path::Path::new(&image.path)
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| image.path.clone());
                blazer_common::ChatAttachment {
                    id: uuid::Uuid::new_v4().to_string(),
                    name,
                    mime_type: Some(image.mime_type.clone()),
                    kind: Some("image".to_string()),
                    relative_path: Some(image.path.clone()),
                    size_bytes: std::fs::metadata(&image.path)
                        .map(|metadata| metadata.len())
                        .ok(),
                }
            })
            .collect()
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
        // The question call is drawn as the question card, never as activity.
        let tool_results: Vec<&ToolExecution> = tool_results
            .iter()
            .filter(|tool| !crate::tui::render::utils::is_question_tool(&tool.tool_name))
            .collect();
        if tool_results.is_empty() {
            return String::new();
        }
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
            // The list marker belongs to the code, never to the locale: Fluent
            // trims trailing whitespace off a value, so a "\n- " kept in the
            // translated string arrived as "\n-" and welded itself to the
            // first tool name, leaving only the later items as list entries.
            parts.push(format!("- {} ({})", tool.tool_name, status));
        }

        let mut summary = i18n::t_simple(lang, "tool-activity-header").to_string();
        summary.push('\n');
        summary.push_str(&parts.join("\n"));
        if tool_results.len() > 4 {
            summary.push_str("\n- ");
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
    fn a_reminder_waits_in_the_queue_and_in_the_injection_box() {
        let mut app = App::default();
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let session = app.active_session_mut().unwrap();
        session.agent_host_tx = Some(tx);
        session.pending_images.push(ImageAttachment {
            path: "/tmp/reminder.png".into(),
            mime_type: "image/png".into(),
        });

        assert!(app.send_active_reminder("Mira esta captura".into()));

        // Nothing in the chat yet: it is not a reply, and it has not reached
        // the model. It waits below, in the queue, like any queued message.
        assert!(app.active_session().unwrap().messages.is_empty());
        assert_eq!(
            app.queued_command_previews(1).as_slice(),
            ["Mira esta captura (+1 img)"]
        );
        let waiting = app.active_session().unwrap().injection_box.take_ready();
        assert_eq!(waiting.len(), 1);
        assert_eq!(waiting[0].text, "Mira esta captura");
        assert_eq!(waiting[0].images[0].path, "/tmp/reminder.png");
        assert!(app.active_session().unwrap().pending_images.is_empty());
    }

    #[test]
    fn a_delivered_reminder_enters_the_chat_as_a_normal_user_message() {
        let mut app = App::default();
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let session = app.active_session_mut().unwrap();
        session.agent_host_tx = Some(tx);
        session.pending_images.push(ImageAttachment {
            path: "/tmp/reminder.png".into(),
            mime_type: "image/png".into(),
        });
        assert!(app.send_active_reminder("Mira esta captura".into()));

        let id = match app.command_queue().peek() {
            Some(blazer_core::command_queue::QueuedCommand::Reminder { id, .. }) => id,
            other => panic!("expected a queued reminder: {other:?}"),
        };
        let session_key = app.active_session_id.clone().unwrap();
        app.handle_session_agent_message(
            &session_key,
            AgentMessage::UserMessageDelivered { id: Some(id) },
        );

        assert!(app.command_queue().is_empty(), "it left the queue");
        let message = app
            .active_session()
            .unwrap()
            .messages
            .last()
            .expect("the message reached the transcript");
        assert!(matches!(message.role, MessageRole::User));
        assert_eq!(message.content, "Mira esta captura");
        assert_eq!(message.kind, None, "a normal message, not a reminder");
        assert_eq!(message.attachments.len(), 1);
        assert_eq!(message.attachments[0].name, "reminder.png");
    }

    #[test]
    fn recalling_a_queued_reminder_takes_it_out_of_the_box() {
        let mut app = App::default();
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        app.active_session_mut().unwrap().agent_host_tx = Some(tx);
        assert!(app.send_active_reminder("no olvides los tests".into()));

        assert!(app.queue_next_command_into_input());
        let session = app.active_session().unwrap();
        assert_eq!(session.input, "no olvides los tests");
        assert!(
            session.injection_box.is_empty(),
            "recalled is not delivered"
        );
        assert!(app.command_queue().is_empty());
    }

    /// Queue labels in delivery order. Draining and pushing back in that order
    /// keeps the queue as it was (same priorities, same FIFO order).
    fn queue_texts(app: &mut App) -> Vec<String> {
        let drained = app.command_queue().drain();
        let labels = drained
            .iter()
            .map(|command| match command {
                QueuedCommand::SlashCommand(text)
                | QueuedCommand::UserMessage(text) => text.clone(),
                QueuedCommand::UserTurn { text, .. }
                | QueuedCommand::Reminder { text, .. } => text.clone(),
            })
            .collect();
        for command in drained {
            app.command_queue().push(command, CommandPriority::Normal);
        }
        labels
    }

    // Reported 2026-11-11: Ctrl+T overwrote whatever the person was writing,
    // so the draft was lost. It now rotates: the box goes to the back of the
    // queue and the first queued item comes into the box.
    #[test]
    fn rotating_the_queue_walks_every_message_and_keeps_the_draft() {
        let mut app = App::default();
        app.command_queue().push(
            QueuedCommand::UserMessage("A".into()),
            CommandPriority::Normal,
        );
        app.command_queue().push(
            QueuedCommand::UserMessage("B".into()),
            CommandPriority::Normal,
        );
        {
            let session = app.active_session_mut().unwrap();
            session.input = "borrador".into();
            session.input_cursor = session.input.len();
        }

        assert!(app.queue_next_command_into_input());
        assert_eq!(app.active_session().unwrap().input, "A");
        assert_eq!(queue_texts(&mut app), ["B", "borrador"]);

        assert!(app.queue_next_command_into_input());
        assert_eq!(app.active_session().unwrap().input, "B");
        assert_eq!(queue_texts(&mut app), ["borrador", "A"]);

        assert!(app.queue_next_command_into_input());
        assert_eq!(app.active_session().unwrap().input, "borrador");
        assert_eq!(queue_texts(&mut app), ["A", "B"]);

        // Another press starts the lap over, with nothing lost or repeated.
        assert!(app.queue_next_command_into_input());
        assert_eq!(app.active_session().unwrap().input, "A");
        assert_eq!(queue_texts(&mut app), ["B", "borrador"]);
    }

    #[test]
    fn rotating_keeps_the_drafts_pending_image_with_it() {
        let mut app = App::default();
        app.command_queue().push(
            QueuedCommand::UserMessage("A".into()),
            CommandPriority::Normal,
        );
        {
            let session = app.active_session_mut().unwrap();
            session.input = "con imagen".into();
            session.input_cursor = session.input.len();
            session.pending_images.push(ImageAttachment {
                path: "/tmp/draft.png".into(),
                mime_type: "image/png".into(),
            });
        }

        assert!(app.queue_next_command_into_input());
        assert_eq!(app.active_session().unwrap().input, "A");
        assert!(
            app.active_session().unwrap().pending_images.is_empty(),
            "the image travelled with the draft"
        );

        assert!(app.queue_next_command_into_input());
        let session = app.active_session().unwrap();
        assert_eq!(session.input, "con imagen");
        assert_eq!(session.pending_images.len(), 1);
        assert_eq!(session.pending_images[0].path, "/tmp/draft.png");
    }

    #[test]
    fn with_an_empty_box_ctrl_t_still_just_takes_the_first() {
        let mut app = App::default();
        app.command_queue().push(
            QueuedCommand::UserMessage("A".into()),
            CommandPriority::Normal,
        );

        assert!(app.queue_next_command_into_input());
        assert_eq!(app.active_session().unwrap().input, "A");
        assert!(app.command_queue().is_empty());
        assert!(app.active_session().unwrap().pending_images.is_empty());
    }

    // Reported 2026-11-11: Ctrl+Shift+T emptied the queue for good. It now
    // brings every message the person wrote back to the composer, before the
    // draft, and leaves commands and app wakes waiting in the queue.
    #[test]
    fn recovering_the_queue_returns_every_user_message_before_the_draft() {
        let mut app = App::default();
        app.command_queue().push(
            QueuedCommand::UserTurn {
                text: "A".into(),
                images: Vec::new(),
                citations: Vec::new(),
            },
            CommandPriority::Normal,
        );
        app.command_queue().push(
            QueuedCommand::UserTurn {
                text: "B".into(),
                citations: Vec::new(),
                images: vec![ImageAttachment {
                    path: "/tmp/queued-b.png".into(),
                    mime_type: "image/png".into(),
                }],
            },
            CommandPriority::Normal,
        );
        app.command_queue().push(
            QueuedCommand::SlashCommand("/compact".into()),
            CommandPriority::High,
        );
        app.command_queue().push(
            QueuedCommand::UserMessage("[wake] el miembro ha terminado".into()),
            CommandPriority::Normal,
        );
        {
            let session = app.active_session_mut().unwrap();
            session.input = "borrador".into();
            session.input_cursor = session.input.len();
        }

        assert_eq!(app.recover_queued_user_messages(), 2);

        let session = app.active_session().unwrap();
        assert_eq!(session.input, "A\n\nB\n\nborrador");
        assert_eq!(session.pending_images.len(), 1);
        assert_eq!(session.pending_images[0].path, "/tmp/queued-b.png");
        assert_eq!(
            queue_texts(&mut app),
            ["/compact", "[wake] el miembro ha terminado"]
        );
    }

    #[test]
    fn recovering_the_queue_withdraws_the_waiting_reminders() {
        let mut app = App::default();
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        app.active_session_mut().unwrap().agent_host_tx = Some(tx);
        assert!(app.send_active_reminder("no olvides los tests".into()));

        assert_eq!(app.recover_queued_user_messages(), 1);

        assert_eq!(
            app.active_session().unwrap().input,
            "no olvides los tests"
        );
        assert!(
            app.active_session().unwrap().injection_box.is_empty(),
            "recalled is not delivered"
        );
        assert!(app.command_queue().is_empty());
    }

    #[test]
    fn recovering_a_queue_of_only_commands_leaves_the_draft_alone() {
        let mut app = App::default();
        app.command_queue().push(
            QueuedCommand::SlashCommand("/compact".into()),
            CommandPriority::High,
        );
        app.command_queue().push(
            QueuedCommand::UserMessage("[wake] el miembro ha terminado".into()),
            CommandPriority::Normal,
        );
        app.active_session_mut().unwrap().input = "borrador".into();

        assert_eq!(app.recover_queued_user_messages(), 0);

        assert_eq!(app.active_session().unwrap().input, "borrador");
        assert_eq!(
            queue_texts(&mut app),
            ["/compact", "[wake] el miembro ha terminado"]
        );
    }

    // What the person typed is a `UserTurn`, even with no picture: that is
    // what tells their words from the text the app composes for /ask or /goal,
    // so recovering the queue brings theirs back and leaves the app's waiting.
    #[test]
    fn recovering_the_queue_takes_the_words_the_person_typed() {
        let mut app = App::default();
        app.command_queue().push(
            QueuedCommand::UserTurn {
                text: "mío".into(),
                images: Vec::new(),
                citations: Vec::new(),
            },
            CommandPriority::Normal,
        );

        assert_eq!(app.recover_queued_user_messages(), 1);
        assert_eq!(app.active_session().unwrap().input, "mío");
        assert!(app.command_queue().is_empty());
    }

    // Reported 2026-09-23: reminders never entered the arrow-key history, so
    // one could not be recalled and resent like any other message.
    #[test]
    fn a_sent_reminder_can_be_recalled_with_the_arrows() {
        let mut app = App::default();
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        app.active_session_mut().unwrap().agent_host_tx = Some(tx);

        assert!(app.send_active_reminder("no olvides los tests".into()));

        let session = app.active_session().unwrap();
        assert_eq!(
            session.input_history.last().map(String::as_str),
            Some("no olvides los tests")
        );
        assert_eq!(session.input_history_index, None);
    }

    // Emptying the queue says it is empty: a reminder left in the box would
    // still reach the model, and never reach the chat (review, 04-11).
    #[test]
    fn emptying_the_queue_withdraws_the_reminders_too() {
        let mut app = App::default();
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        app.active_session_mut().unwrap().agent_host_tx = Some(tx);
        assert!(app.send_active_reminder("mejor no".into()));

        app.clear_command_queue();

        assert!(app.command_queue().is_empty());
        assert!(app.active_session().unwrap().injection_box.is_empty());
    }

    fn reminder_for_a_panel_then_look_at_another() -> (App, String) {
        let mut app = App::default();
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let session = app.active_session_mut().unwrap();
        session.agent_host_tx = Some(tx);
        session.is_agent_running = true;
        assert!(app.send_active_reminder("para el coordinador".into()));
        let owner = app.active_session_id.clone().unwrap();
        app.sessions.insert(
            "otro".to_string(),
            crate::tui::session_state::TuiSessionState::new("otro".to_string()),
        );
        app.active_session_id = Some("otro".to_string());
        app.status = AppStatus::Generating;
        (app, owner)
    }

    // The queue is the session's and so is the box. Looking at an idle panel
    // while the coordinator works must not hand that panel the coordinator's
    // reminder — it is not in that panel's queue to begin with (03-12).
    #[tokio::test]
    async fn a_reminder_is_not_handed_to_the_panel_being_looked_at() {
        let (mut app, owner) = reminder_for_a_panel_then_look_at_another();

        assert!(
            app.sessions["otro"].command_queue.is_empty(),
            "the reminder never left the panel it was sent in"
        );
        app.process_next_queued_command().await;

        assert!(
            !app.sessions[&owner].command_queue.is_empty(),
            "it waits in its own panel"
        );
        assert!(!app.sessions[&owner].injection_box.is_empty());
        assert!(app.sessions["otro"]
            .messages
            .iter()
            .all(|m| m.content != "para el coordinador"));
    }

    // Recalling is per panel: this one has nothing of its own to recall, and
    // Ctrl+T leaves both the box being looked at and the other panel's reminder
    // exactly as they were.
    #[test]
    fn a_reminder_is_not_recalled_from_another_panel() {
        let (mut app, owner) = reminder_for_a_panel_then_look_at_another();

        assert!(
            !app.queue_next_command_into_input(),
            "another panel's queue is not this composer's to rotate"
        );

        assert!(!app.sessions[&owner].injection_box.is_empty(), "untouched");
        assert!(app.sessions["otro"].input.is_empty());
    }

    // Reported 2026-09-23: "No se pudo enviar el recordatorio (el agente no
    // está activo)" while tools were visibly running — a background swarm
    // keeps the app "generating" while the focused agent has already stopped
    // listening. A reminder that cannot be delivered as one must not be lost
    // or bounced: it goes out as an ordinary message.
    #[tokio::test]
    async fn a_reminder_nobody_is_listening_for_goes_out_as_a_normal_message() {
        let mut app = App::default();
        app.status = crate::tui::AppStatus::Generating;
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        drop(rx);
        let session = app.active_session_mut().unwrap();
        session.agent_host_tx = Some(tx);
        session.input = "!reminder revisa el log".into();
        session.input_cursor = session.input.len();

        app.handle_submit().await;

        let failed = i18n::t(&app.lang, "reminder-failed", &[]).to_string();
        let session = app.active_session().unwrap();
        assert!(
            !session.messages.iter().any(|m| m.content == failed),
            "the reminder was bounced with an error instead of being sent"
        );
        let delivered = session
            .messages
            .iter()
            .any(|m| m.content.contains("revisa el log"))
            || app.command_queue().drain().iter().any(|queued| match queued {
                blazer_core::command_queue::QueuedCommand::UserMessage(text)
                | blazer_core::command_queue::QueuedCommand::UserTurn { text, .. } => {
                    text.contains("revisa el log")
                }
                _ => false,
            });
        assert!(delivered, "the text went nowhere");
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

#[cfg(test)]
mod queue_kind_tests {
    use super::*;

    /// A session whose agent is there to read what the box hands it. The
    /// receiver must outlive the call, or the channel reads as closed.
    fn with_a_listening_agent(app: &mut App) -> tokio::sync::mpsc::UnboundedReceiver<HostMessage> {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        app.active_session_mut().unwrap().agent_host_tx = Some(tx);
        rx
    }

    fn queued_at_the_end(app: &mut App, text: &str, images: Vec<ImageAttachment>) {
        app.command_queue().push(
            QueuedCommand::UserTurn {
                text: text.into(),
                images,
                citations: Vec::new(),
            },
            CommandPriority::Normal,
        );
    }

    /// Design of 2026-12-03 (B), decided by the maintainer: Alt+↑ over a message left
    /// «at the end» moves it to «ya» without the person writing it again, and
    /// its pictures go with it.
    #[test]
    fn alt_up_moves_the_first_queued_message_to_now() {
        let mut app = App::default();
        let _rx = with_a_listening_agent(&mut app);
        let image = ImageAttachment {
            path: "/tmp/captura.png".into(),
            mime_type: "image/png".into(),
        };
        queued_at_the_end(&mut app, "mira el log", vec![image.clone()]);

        assert_eq!(app.flip_queued_message_kind(), QueuedKindFlip::Promoted);

        match app.command_queue().peek() {
            Some(QueuedCommand::Reminder { text, images, .. }) => {
                assert_eq!(text, "mira el log");
                assert_eq!(images, vec![image.clone()]);
            }
            other => panic!("expected a reminder at the head: {other:?}"),
        }
        let waiting = app.active_session().unwrap().injection_box.take_ready();
        assert_eq!(waiting.len(), 1, "it waits in this session's box");
        assert_eq!(waiting[0].text, "mira el log");
        assert_eq!(waiting[0].images, vec![image]);
        assert!(
            app.active_session().unwrap().messages.is_empty(),
            "nothing is in the chat until the model reads it"
        );
    }

    /// The way back, with the same key: a «ya» the model has not read yet goes
    /// back to the end of the turn and leaves the box.
    #[test]
    fn alt_up_takes_an_unread_now_back_to_the_end() {
        let mut app = App::default();
        let _rx = with_a_listening_agent(&mut app);
        queued_at_the_end(&mut app, "mira el log", vec![]);
        assert_eq!(app.flip_queued_message_kind(), QueuedKindFlip::Promoted);

        assert_eq!(app.flip_queued_message_kind(), QueuedKindFlip::Demoted);

        assert_eq!(
            app.command_queue().peek(),
            Some(QueuedCommand::UserTurn {
                text: "mira el log".into(),
                images: vec![],
                citations: vec![],
            })
        );
        assert!(
            app.active_session().unwrap().injection_box.is_empty(),
            "back at the end is not delivered"
        );
    }

    /// An empty queue, an order or one of the app's own wakes: nothing to
    /// change, and nothing said about it.
    #[test]
    fn alt_up_says_nothing_about_orders_or_an_empty_queue() {
        let mut app = App::default();
        let _rx = with_a_listening_agent(&mut app);
        assert_eq!(app.flip_queued_message_kind(), QueuedKindFlip::Nothing);

        app.command_queue().push(
            QueuedCommand::SlashCommand("/compact".into()),
            CommandPriority::High,
        );
        app.command_queue().push(
            QueuedCommand::UserMessage("[wake] terminó".into()),
            CommandPriority::Normal,
        );
        assert_eq!(app.flip_queued_message_kind(), QueuedKindFlip::Nothing);
        assert_eq!(app.command_queue().len(), 2, "both keep waiting");
    }

    /// With no agent listening there is no next safe step to promise: the
    /// message stays where it was, and the person is told.
    #[test]
    fn without_an_agent_to_read_it_a_message_cannot_jump_ahead() {
        let mut app = App::default();
        queued_at_the_end(&mut app, "mira el log", vec![]);

        assert_eq!(
            app.flip_queued_message_kind(),
            QueuedKindFlip::NobodyListening
        );

        assert!(matches!(
            app.command_queue().peek(),
            Some(QueuedCommand::UserTurn { .. })
        ));
        assert!(app.active_session().unwrap().injection_box.is_empty());
    }
}

#[cfg(test)]
mod tool_activity_summary_tests {
    use super::*;

    fn finished_tool(name: &str) -> ToolExecution {
        ToolExecution {
            id: name.into(),
            tool_name: name.into(),
            args: serde_json::json!({}),
            status: ToolStatus::Success { duration_ms: 1 },
            result: None,
        }
    }

    #[test]
    fn a_two_tool_summary_gives_both_lines_the_same_prefix() {
        let lang = App::default().lang.clone();
        let summary = App::summarize_tool_activity(
            &lang,
            &[finished_tool("edit_file"), finished_tool("read_file")],
        );

        let items: Vec<&str> = summary.lines().skip(1).collect();
        assert_eq!(items.len(), 2, "one line per tool: {summary:?}");
        assert!(
            items.iter().all(|line| line.starts_with("- ")),
            "both items must be list items with the same prefix: {summary:?}"
        );
    }

    #[test]
    fn the_more_line_carries_the_same_single_bullet() {
        let lang = App::default().lang.clone();
        let tools: Vec<ToolExecution> = ["a", "b", "c", "d", "e"]
            .iter()
            .map(|name| finished_tool(name))
            .collect();
        let summary = App::summarize_tool_activity(&lang, &tools);

        let last = summary.lines().last().expect("a summary line");
        assert!(
            last.starts_with("- ") && !last.starts_with("- - "),
            "the surplus line needs exactly one bullet: {summary:?}"
        );
        assert_eq!(
            summary.matches("- ").count(),
            5,
            "four tools plus the surplus line: {summary:?}"
        );
    }
}

#[cfg(test)]
mod cancelled_turn_gives_the_queue_back_tests {
    use super::*;

    /// Design of 2026-12-03: Esc cancels the turn and what was waiting in the
    /// queue comes back to the composer, so a follow-up written for later does
    /// not leave on its own the moment the turn dies.
    #[test]
    fn esc_puts_the_queue_back_in_the_box() {
        let mut app = App::default();
        app.status = AppStatus::Generating;
        app.active_session_mut().unwrap().is_agent_running = true;
        app.command_queue().push(
            QueuedCommand::UserTurn {
                text: "y sube la versión".into(),
                images: vec![],
                citations: vec![],
            },
            CommandPriority::Normal,
        );
        app.command_queue().push(
            QueuedCommand::SlashCommand("/cost".into()),
            CommandPriority::Normal,
        );
        {
            let session = app.active_session_mut().unwrap();
            session.input = "borrador".into();
            session.input_cursor = session.input.len();
        }

        assert_eq!(app.cancel_the_turn_and_take_the_queue_back(), 1);

        let session = app.active_session().unwrap();
        assert_eq!(
            session.input, "y sube la versión\n\nborrador",
            "the queued message comes first, the draft after it"
        );
        assert_eq!(session.input_cursor, session.input.len());
        assert_eq!(
            app.command_queue().len(),
            1,
            "an order is not the person's text: it keeps waiting"
        );
        assert!(
            matches!(app.status, AppStatus::Ready),
            "the turn is cancelled: {:?}",
            app.status
        );
        assert!(!session.is_agent_running);
    }

    /// A queued «ya» the model had not read either: it comes back too, and
    /// leaves the box it was waiting in so the next turn cannot deliver it a
    /// second time.
    #[test]
    fn a_queued_now_comes_back_too_and_leaves_the_box() {
        let mut app = App::default();
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        {
            let session = app.active_session_mut().unwrap();
            session.agent_host_tx = Some(tx);
            session.is_agent_running = true;
        }
        app.status = AppStatus::Generating;
        assert!(app.send_active_reminder("mira el log".into()));

        assert_eq!(app.cancel_the_turn_and_take_the_queue_back(), 1);

        assert_eq!(app.active_session().unwrap().input, "mira el log");
        assert!(
            app.active_session().unwrap().injection_box.is_empty(),
            "recalled is not delivered"
        );
        assert!(app.command_queue().is_empty());
    }
}
