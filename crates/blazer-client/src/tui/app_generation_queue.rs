//! The queue that keeps a paid generation in front of its own card.
//!
//! A generation costs money, so it is never answered from the plain permission
//! window (three options, no model, no cost). Its card — prompt, model, cost —
//! is built when the call arrives and waits here until the session that asked
//! is on screen and no other window is in front; then it is shown, one card
//! after another. The queue is the source of truth: the card on screen is a
//! view of one entry and every keystroke is copied back into it, so a card
//! covered by another window or closed without an answer comes back with the
//! edits it had.

use super::app_generation_approval::GenerationApprovalModal;
use super::modals::AppModal;
use super::*;

/// Whether a tool name is a paid generation: the one kind of call the plain
/// permission window must never answer, not even with «allow always».
pub(super) fn is_generation_tool(tool_name: &str) -> bool {
    matches!(
        ToolType::from_name(tool_name),
        Some(ToolType::GenerateImage | ToolType::GenerateVideo)
    )
}

impl App {
    /// A paid generation asked for permission. Its card is built now and
    /// queued; the pump shows it when this session is in front and no other
    /// window is open. A call whose arguments cannot build the card is
    /// rejected with the reason, so the model can correct it — it is never
    /// offered to the plain window either.
    pub(super) fn enqueue_generation_request(
        &mut self,
        tool_id: String,
        session_id: &str,
        tool_name: &str,
        args: &serde_json::Value,
    ) {
        // The same call re-sent (a reconnect) does not queue twice.
        let already_queued = self.generation_queue.iter().any(|c| c.tool_id == tool_id);
        let already_shown = matches!(
            self.modal.as_ref(),
            Some(AppModal::GenerationApproval(c)) if c.tool_id == tool_id
        );
        if already_queued || already_shown {
            return;
        }
        match GenerationApprovalModal::open(tool_id.clone(), session_id.to_string(), tool_name, args)
        {
            Ok(card) => {
                let waiting = if self.modal.is_some() {
                    "another window is open"
                } else if self.active_session_id.as_deref() != Some(session_id) {
                    "its session is not in front"
                } else {
                    "showing now"
                };
                tracing::info!(
                    target: "blazer::generation",
                    %tool_id,
                    %session_id,
                    tool = %tool_name,
                    %waiting,
                    "generation approval card queued"
                );
                self.generation_queue.push(card);
                // Its card waits until that session is in front: say so, or
                // the generation waits for somebody who does not know.
                if self.active_session_id.as_deref() != Some(session_id) {
                    let name = self
                        .sessions
                        .get(session_id)
                        .map(|s| super::app_peers::peer_name(session_id, s))
                        .unwrap_or_default();
                    let title = crate::tr!(self, "genapp-background-title").to_string();
                    let body =
                        crate::tr!(self, "genapp-background-body", name = name).to_string();
                    self.toasts
                        .push(crate::tui::toast::ToastKind::Warning, title, body);
                }
                self.pump_generation_queue();
            }
            Err(reason) => {
                self.reject_generation_request(session_id, &tool_id, tool_name, &reason);
            }
        }
    }

    /// The card could not be built (a `prompt` is missing, …): the call is
    /// rejected with the reason, so the model reads it as the result of the
    /// call and corrects it. Approving it from the plain window is not
    /// offered instead.
    fn reject_generation_request(
        &mut self,
        session_id: &str,
        tool_id: &str,
        tool_name: &str,
        reason: &str,
    ) {
        let text = i18n::t(
            &self.lang,
            "genapp-rejected-invalid",
            &[("reason", &reason)],
        )
        .to_string();
        tracing::warn!(
            target: "blazer::generation",
            %tool_id,
            %session_id,
            tool = %tool_name,
            %reason,
            "generation request rejected: the approval card could not be built"
        );
        if let Some(s) = self.sessions.get_mut(session_id) {
            if let Some(tx) = &s.agent_host_tx {
                let _ = tx.send(HostMessage::RejectTool {
                    tool_id: tool_id.to_string(),
                    reason: Some(text.clone()),
                });
            }
            s.denied_tool_ids.insert(tool_id.to_string());
            if let Some(stream) = s.streaming_response.as_mut() {
                if let Some(tool) = stream.tool_results.iter_mut().find(|t| t.id == tool_id) {
                    tool.status = ToolStatus::Rejected;
                    tool.result = Some(ToolExecutionResult {
                        success: false,
                        output: text.clone(),
                        error: Some(text.clone()),
                        metadata: ToolMetadata::default(),
                    });
                }
            }
        }
        if let Some(ws_tx) = &self.server_ws_tx {
            if let Ok(json) = serde_json::to_string(&ClientMessage::RejectToolExecution {
                id: tool_id.to_string(),
                reason: Some(text.clone()),
            }) {
                let _ = ws_tx.send(WsMessage::Text(json.into()));
            }
        }
        if self.active_session_id.as_deref() == Some(session_id) {
            self.status = AppStatus::Generating;
        }
    }

    /// Show the queued card of the session on screen when no other window is
    /// in front, and park a visible card whose session left the screen.
    /// Returns whether something changed and the screen must be drawn.
    pub(super) fn pump_generation_queue(&mut self) -> bool {
        let mut changed = false;

        // A generation that reached the plain queue by any other door is moved
        // to its card before a key or a click can approve it there.
        self.move_plain_queue_generations_to_cards();

        // The cards of sessions that no longer exist have nobody to ask.
        self.generation_queue
            .retain(|c| self.sessions.contains_key(&c.session_id));

        // What was on screen the last time this pump ran, and what is now,
        // before this pump changes anything: a card that left without an
        // answer says so in the log, with the motive this pump can see.
        let was_visible = self.generation_visible_tool.take();
        let visible_now = match self.modal.as_ref() {
            Some(AppModal::GenerationApproval(card)) => Some(card.tool_id.clone()),
            _ => None,
        };
        if let Some(id) = was_visible {
            if visible_now.as_deref() != Some(id.as_str())
                && self.generation_queue.iter().any(|c| c.tool_id == id)
            {
                let motive = if self.modal.is_some() {
                    "covered by another window"
                } else {
                    "the window closed without an answer"
                };
                tracing::info!(
                    target: "blazer::generation",
                    tool_id = %id,
                    %motive,
                    "generation card left the screen without an answer; it waits in the queue"
                );
            }
        }

        // A visible card whose session is no longer in front goes back to the
        // queue; the session on screen shows its own.
        if let Some(AppModal::GenerationApproval(card)) = self.modal.as_ref() {
            if self.active_session_id.as_deref() != Some(card.session_id.as_str()) {
                tracing::info!(
                    target: "blazer::generation",
                    tool_id = %card.tool_id,
                    session_id = %card.session_id,
                    "generation card parked: its session is no longer in front"
                );
                self.modal = None;
                self.modal_scroll = 0;
                self.modal_rendered_area = None;
                changed = true;
            }
        }

        // No window in front: show the card of the session on screen.
        if self.modal.is_none() {
            if let Some(active) = self.active_session_id.clone() {
                if let Some(pos) = self
                    .generation_queue
                    .iter()
                    .position(|c| c.session_id == active)
                {
                    let card = self.generation_queue[pos].clone();
                    tracing::info!(
                        target: "blazer::generation",
                        tool_id = %card.tool_id,
                        session_id = %card.session_id,
                        tool = %card.tool_name,
                        "generation approval card opened"
                    );
                    self.modal = Some(AppModal::GenerationApproval(card));
                    self.modal_scroll = 0;
                    self.modal_rendered_area = None;
                    changed = true;
                }
            }
        }

        self.generation_visible_tool = match self.modal.as_ref() {
            Some(AppModal::GenerationApproval(card)) => Some(card.tool_id.clone()),
            _ => None,
        };
        changed
    }

    /// The card on screen is a view of its queue entry: copy it back, so a
    /// card covered by another window or closed without an answer comes back
    /// with the edits it had. Called after every key the card takes.
    pub(super) fn sync_generation_card_to_queue(&mut self) {
        if let Some(AppModal::GenerationApproval(card)) = self.modal.as_ref() {
            if let Some(entry) = self
                .generation_queue
                .iter_mut()
                .find(|e| e.tool_id == card.tool_id)
            {
                *entry = card.clone();
            }
        }
    }

    /// Defense in depth for the rule that the plain window never answers a
    /// paid generation: one that reached `pending_approvals` by any other door
    /// is moved to its card (or rejected, when its arguments cannot build
    /// one) here, before a key or a click can approve it.
    fn move_plain_queue_generations_to_cards(&mut self) {
        let Some(active) = self.active_session_id.clone() else {
            return;
        };
        let taken: Vec<(String, String, serde_json::Value)> = {
            let Some(s) = self.sessions.get_mut(&active) else {
                return;
            };
            let mut taken = Vec::new();
            let mut rest = Vec::new();
            for approval in s.pending_approvals.drain(..) {
                if is_generation_tool(&approval.tool_name) {
                    taken.push((approval.id, approval.tool_name, approval.args));
                } else {
                    rest.push(approval);
                }
            }
            s.pending_approvals = rest;
            taken
        };
        for (tool_id, tool_name, args) in taken {
            self.enqueue_generation_request(tool_id, &active, &tool_name, &args);
        }
    }

    /// A call that finished, or that the turn dropped, leaves no card waiting
    /// for it. Returns whether something changed.
    pub(super) fn purge_generation_tool(&mut self, tool_id: &str) -> bool {
        let before = self.generation_queue.len();
        self.generation_queue.retain(|c| c.tool_id != tool_id);
        let mut changed = self.generation_queue.len() != before;
        if matches!(
            self.modal.as_ref(),
            Some(AppModal::GenerationApproval(c)) if c.tool_id == tool_id
        ) {
            tracing::info!(
                target: "blazer::generation",
                tool_id = %tool_id,
                "generation card dropped: the call is no longer waiting"
            );
            self.modal = None;
            self.modal_scroll = 0;
            self.modal_rendered_area = None;
            changed = true;
        }
        changed
    }

    /// The turn of a session stopped while a call waited for permission: its
    /// queued cards are dead with it. Returns whether something changed.
    pub(super) fn purge_generation_session(&mut self, session_id: &str) -> bool {
        let before = self.generation_queue.len();
        self.generation_queue.retain(|c| c.session_id != session_id);
        let mut changed = self.generation_queue.len() != before;
        if matches!(
            self.modal.as_ref(),
            Some(AppModal::GenerationApproval(c)) if c.session_id == session_id
        ) {
            tracing::info!(
                target: "blazer::generation",
                %session_id,
                "generation card dropped: the turn stopped while it waited"
            );
            self.modal = None;
            self.modal_scroll = 0;
            self.modal_rendered_area = None;
            changed = true;
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::models::PendingApproval;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    fn image_call() -> serde_json::Value {
        serde_json::json!({
            "prompt": "un logotipo vectorial",
            "output_path": "assets/logo.png",
            "model": "ember",
        })
    }

    fn ask_generation(app: &mut App, session_id: &str, tool_id: &str, args: serde_json::Value) {
        // A turn in flight always has its answer open; that is where the call
        // is painted and its status kept.
        if let Some(s) = app.sessions.get_mut(session_id) {
            s.streaming_response
                .get_or_insert_with(crate::tui::models::StreamingResponse::new);
        }
        app.handle_session_agent_message(
            session_id,
            AgentMessage::ToolRequest {
                tool_id: tool_id.into(),
                tool_name: "generate_image".into(),
                args,
                requires_approval: true,
                risk_warning: None,
                preview: None,
                review_note: None,
            },
        );
    }

    /// The run loop gives the card the keyboard through the prompt guard
    /// before its keys are dispatched; a test that presses keys directly has
    /// to do the same.
    fn arm_card(app: &mut App) {
        let id = app.pending_prompt_id();
        let now = std::time::Instant::now();
        app.prompt_guard.observe(id.as_deref(), now);
        app.prompt_guard.force_arm();
    }

    fn card_open(app: &App) -> bool {
        matches!(app.modal, Some(AppModal::GenerationApproval(_)))
    }

    fn shown_tool_id(app: &App) -> Option<String> {
        match app.modal.as_ref() {
            Some(AppModal::GenerationApproval(c)) => Some(c.tool_id.clone()),
            _ => None,
        }
    }

    /// Encargo 275: with another window open the card waits, and it comes out
    /// when that window closes — the call never sits in the plain queue.
    #[test]
    fn a_generation_waits_for_its_card_while_another_window_is_open() {
        let mut app = App::default();
        let sid = app.active_session_id.clone().expect("default session");
        app.modal = Some(AppModal::ImagePreview("/tmp/captura.png".into()));
        ask_generation(&mut app, &sid, "t-gen", image_call());
        assert!(
            !card_open(&app),
            "the other window stays in front while the card waits"
        );
        assert_eq!(app.generation_queue.len(), 1, "the card is queued");
        assert!(
            app.sessions
                .get(&sid)
                .unwrap()
                .pending_approvals
                .is_empty(),
            "the plain queue never sees the generation"
        );
        app.close_modal();
        app.pump_generation_queue();
        assert_eq!(shown_tool_id(&app).as_deref(), Some("t-gen"));
    }

    /// Two generations asked in the same turn are shown one after another,
    /// each with its own card.
    #[test]
    fn two_generations_are_shown_one_after_another() {
        let mut app = App::default();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let sid = app.active_session_id.clone().expect("default session");
        app.sessions.get_mut(&sid).unwrap().agent_host_tx = Some(tx);
        ask_generation(&mut app, &sid, "t-1", image_call());
        ask_generation(&mut app, &sid, "t-2", image_call());
        assert_eq!(shown_tool_id(&app).as_deref(), Some("t-1"));
        assert_eq!(app.generation_queue.len(), 2);
        arm_card(&mut app);
        app.handle_generation_approval_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(
            matches!(rx.try_recv(), Ok(HostMessage::ApproveToolWithPayload { tool_id, .. }) if tool_id == "t-1"),
            "the first card answers the first call"
        );
        assert_eq!(
            shown_tool_id(&app).as_deref(),
            Some("t-2"),
            "the second card comes out when the first is answered"
        );
        assert_eq!(app.generation_queue.len(), 1);
    }

    /// A card covered by another window comes back with the edits it had:
    /// the queue keeps them, not the screen.
    #[test]
    fn a_card_covered_by_another_window_comes_back_with_its_edits() {
        let mut app = App::default();
        let sid = app.active_session_id.clone().expect("default session");
        ask_generation(&mut app, &sid, "t-gen", image_call());
        assert!(card_open(&app));
        // The person edits the prompt.
        for c in " editado".chars() {
            app.handle_generation_approval_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
        }
        // Another window covers the card (an incoming remote request, a
        // picker opened from another door): the card leaves the screen
        // without an answer.
        app.modal = Some(AppModal::ImagePreview("/tmp/otra.png".into()));
        app.pump_generation_queue();
        assert!(!card_open(&app), "the other window is in front");
        app.close_modal();
        app.pump_generation_queue();
        match app.modal.as_ref() {
            Some(AppModal::GenerationApproval(c)) => {
                assert!(
                    c.proposal.prompt.ends_with(" editado"),
                    "the edits survived being covered: {:?}",
                    c.proposal.prompt
                );
            }
            _ => panic!("the card did not come back"),
        }
    }

    /// Stopping the turn takes its card with it: approved afterwards, it would
    /// pay for a generation nobody is waiting for.
    #[test]
    fn stopping_the_turn_drops_its_cards_covered_or_not() {
        let mut app = App::default();
        let sid = app.active_session_id.clone().expect("default session");
        ask_generation(&mut app, &sid, "t-1", image_call());
        ask_generation(&mut app, &sid, "t-2", image_call());
        app.modal = Some(AppModal::ImagePreview("/tmp/otra.png".into()));
        app.abandon_active_turn();
        assert!(app.generation_queue.is_empty());
        app.close_modal();
        app.pump_generation_queue();
        assert!(!card_open(&app), "no card comes back for a stopped turn");
    }

    /// Once answered, the session works: it no longer says it waits.
    #[test]
    fn an_approved_generation_no_longer_waits_for_the_person() {
        let mut app = App::default();
        let sid = app.active_session_id.clone().expect("default session");
        ask_generation(&mut app, &sid, "t-1", image_call());
        assert!(app.sessions[&sid].generation_waits());
        arm_card(&mut app);
        app.handle_generation_approval_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(!card_open(&app));
        assert!(!app.sessions[&sid].generation_waits());
    }

    /// A generation of a session that is not on screen waits until that
    /// session is in front; it does not cover the session the person is
    /// reading.
    #[test]
    fn a_background_sessions_card_waits_until_that_session_is_in_front() {
        let mut app = App::default();
        let front = app.active_session_id.clone().expect("default session");
        app.sessions.insert(
            "otra".into(),
            crate::tui::session_state::TuiSessionState::new("otra".into()),
        );
        ask_generation(&mut app, "otra", "t-gen", image_call());
        app.pump_generation_queue();
        assert!(!card_open(&app), "the card of a background session waits");
        assert_eq!(app.generation_queue.len(), 1);
        // And it does not wait in silence.
        assert_eq!(app.toasts.iter().count(), 1, "the person is told");
        assert!(app.sessions["otra"].generation_waits());
        assert!(!app.sessions[&front].generation_waits());
        app.active_session_id = Some("otra".into());
        app.pump_generation_queue();
        assert_eq!(shown_tool_id(&app).as_deref(), Some("t-gen"));
        // And back to the front session, the card parks again.
        app.active_session_id = Some(front);
        app.pump_generation_queue();
        assert!(!card_open(&app), "the card parks when its session leaves");
        assert_eq!(app.generation_queue.len(), 1, "and waits in the queue");
    }

    /// A call whose arguments cannot build the card is rejected with the
    /// reason, so the model can correct it — the plain window is not offered
    /// instead.
    #[test]
    fn an_invalid_generation_call_is_rejected_with_the_reason() {
        let mut app = App::default();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let sid = app.active_session_id.clone().expect("default session");
        app.sessions.get_mut(&sid).unwrap().agent_host_tx = Some(tx);
        let mut args = image_call();
        args.as_object_mut().unwrap().remove("prompt");
        ask_generation(&mut app, &sid, "t-bad", args);
        match rx.try_recv() {
            Ok(HostMessage::RejectTool { tool_id, reason }) => {
                assert_eq!(tool_id, "t-bad");
                assert!(
                    reason.as_deref().unwrap_or("").contains("missing prompt"),
                    "the model receives the motive to correct the call: {reason:?}"
                );
            }
            other => panic!("expected a rejection with the reason, got {other:?}"),
        }
        assert!(app.generation_queue.is_empty(), "no card was queued");
        assert!(!card_open(&app));
        assert!(
            app.sessions
                .get(&sid)
                .unwrap()
                .pending_approvals
                .is_empty(),
            "the plain window is not offered the invalid call either"
        );
    }

    /// Defense in depth: a generation that reached the plain queue by any
    /// other door is moved to its card by the pump, so no key, click or
    /// «allow always» of the plain window can approve it.
    #[test]
    fn a_generation_in_the_plain_queue_is_moved_to_its_card() {
        let mut app = App::default();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let sid = app.active_session_id.clone().expect("default session");
        {
            let s = app.sessions.get_mut(&sid).unwrap();
            s.agent_host_tx = Some(tx);
            s.pending_approvals.push(PendingApproval {
                id: "t-gen".into(),
                tool_name: "generate_image".into(),
                args: image_call(),
                risk_warning: None,
                preview: None,
                review_note: None,
            });
        }
        app.pump_generation_queue();
        assert!(
            app.sessions
                .get(&sid)
                .unwrap()
                .pending_approvals
                .is_empty(),
            "the plain queue no longer holds the generation"
        );
        assert_eq!(shown_tool_id(&app).as_deref(), Some("t-gen"));
        app.approve_pending_tool();
        assert!(
            rx.try_recv().is_err(),
            "the plain window approved nothing"
        );
    }

    /// A call that finished leaves no card waiting for it.
    #[test]
    fn a_finished_call_drops_its_queued_card() {
        let mut app = App::default();
        let sid = app.active_session_id.clone().expect("default session");
        ask_generation(&mut app, &sid, "t-gen", image_call());
        assert!(card_open(&app));
        app.handle_session_agent_message(
            &sid,
            AgentMessage::ToolCompleted {
                tool_id: "t-gen".into(),
                result: blazer_core::protocol::ToolResult::ok("done"),
                parent_tool_id: None,
            },
        );
        assert!(!card_open(&app), "the card is gone");
        assert!(app.generation_queue.is_empty());
    }

    /// Esc still rejects from the card, and the next card waiting comes out.
    #[test]
    fn esc_rejects_the_card_and_the_next_one_comes_out() {
        let mut app = App::default();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let sid = app.active_session_id.clone().expect("default session");
        app.sessions.get_mut(&sid).unwrap().agent_host_tx = Some(tx);
        ask_generation(&mut app, &sid, "t-1", image_call());
        ask_generation(&mut app, &sid, "t-2", image_call());
        app.handle_generation_approval_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(
            matches!(rx.try_recv(), Ok(HostMessage::RejectTool { tool_id, .. }) if tool_id == "t-1")
        );
        assert_eq!(shown_tool_id(&app).as_deref(), Some("t-2"));
    }
}
