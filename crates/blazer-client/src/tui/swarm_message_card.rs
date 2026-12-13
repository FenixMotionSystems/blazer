//! Messages between agents of a swarm, as the person sees them.
//!
//! A message one agent sends another is a tool call on the sender's side and
//! a typed event in the recipient's mailbox. The sender's call already has a
//! card (row + modal); the recipient's event had nothing, so a reminder was
//! invisible, or a raw `<agent_event>` tag when it did arrive. Both are now
//! the same card: the recipient's event is drawn as a `swarm_message` call, so
//! the row and the modal that open the whole text are the ones tools already
//! use.

use super::*;
use blazer_core::{AgentEventEnvelope, EndpointKind};

/// The one-line preview of a message on its row: first line, cut at `max`
/// characters. The whole text is in the modal.
pub(crate) fn message_snippet(message: &str, max: usize) -> String {
    let first = message
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    let multi = message.trim().lines().count() > 1;
    let mut out: String = first.chars().take(max).collect();
    if first.chars().count() > max || multi {
        out.push('…');
    }
    out
}

/// The label of how a message was delivered, from what the sender chose.
pub(crate) fn mode_label(
    lang: &unic_langid::LanguageIdentifier,
    args: &serde_json::Value,
) -> Option<String> {
    if let Some(mode) = args
        .get("delivery")
        .or_else(|| args.get("method"))
        .and_then(|v| v.as_str())
    {
        return Some(mode.to_string());
    }
    let key = match args.get("wake_policy").and_then(|v| v.as_str())? {
        "never_wake" => "swarm-msg-mode-never-wake",
        "if_idle_start_turn" => "swarm-msg-mode-if-idle",
        "interrupt_and_restart" => "swarm-msg-mode-interrupt",
        _ => return None,
    };
    Some(i18n::t_simple(lang, key).into_owned())
}

/// The lines the tool modal shows for a message: who, to whom, how, what
/// became of it, and the whole text.
pub(crate) fn modal_lines(
    lang: &unic_langid::LanguageIdentifier,
    tool: &ToolExecution,
) -> Vec<String> {
    let arg = |k: &str| tool.args.get(k).and_then(|v| v.as_str()).unwrap_or("");
    let from = ["sender_name", "sender_id"]
        .iter()
        .map(|k| arg(k))
        .find(|v| !v.is_empty())
        .unwrap_or("");
    let to = ["session_id", "target_session_id"]
        .iter()
        .map(|k| arg(k))
        .find(|v| !v.is_empty())
        .unwrap_or("");
    let t = |key: &str| i18n::t_simple(lang, key).into_owned();
    let mut lines = Vec::new();
    if !from.is_empty() {
        lines.push(format!("{}: {}", t("swarm-msg-from"), from));
    }
    if !to.is_empty() {
        lines.push(format!("{}: {}", t("swarm-msg-to"), to));
    }
    if let Some(mode) = mode_label(lang, &tool.args) {
        lines.push(format!("{}: {}", t("swarm-msg-mode"), mode));
    }
    if let Some(result) = &tool.result {
        let state = result
            .error
            .as_deref()
            .filter(|e| !e.is_empty())
            .unwrap_or(&result.output);
        lines.push(format!("{}: {}", t("swarm-msg-state"), state.trim()));
    }
    lines.push(String::new());
    lines.extend(arg("message").lines().map(str::to_string));
    lines
}

/// A message that reached this session's mailbox, drawn as the same card the
/// sender's call gets. `None` for events that are not messages: lifecycle news
/// has its own paths.
pub(crate) fn delivered_message(
    lang: &unic_langid::LanguageIdentifier,
    event: &AgentEventEnvelope,
) -> Option<ChatMessage> {
    if event.kind != blazer_core::AgentEventKind::Message {
        return None;
    }
    let sender_id = event
        .from
        .session_id
        .as_ref()
        .map(|id| id.to_string())
        .unwrap_or_default();
    let sender_name = match (&event.from.kind, event.from.display_name.as_deref()) {
        (_, Some(name)) if !name.is_empty() => {
            blazer_core::subagent_name::display_name(name)
        }
        (EndpointKind::User, _) => "user".to_string(),
        _ => sender_id.chars().take(8).collect(),
    };
    let wake = event.wake_policy.as_str();
    let tool = ToolExecution {
        id: format!("delivered-{}", event.event_id),
        tool_name: "swarm_message".into(),
        args: serde_json::json!({
            "sender_id": sender_id,
            "sender_name": sender_name,
            "target_session_id": event.to_session_id.to_string(),
            "message": event.body,
            "description": event.description,
            "wake_policy": wake,
        }),
        status: ToolStatus::Success { duration_ms: 0 },
        result: Some(ToolExecutionResult {
            success: true,
            output: i18n::t_simple(lang, "swarm-msg-delivered").into_owned(),
            error: None,
            metadata: ToolMetadata::default(),
        }),
    };
    Some(ChatMessage {
        id: event.event_id.to_string(),
        role: MessageRole::Assistant,
        content: String::new(),
        thinking: None,
        tools: vec![tool],
        attachments: vec![],
        kind: None,
        timestamp: event.created_at,
    })
}

#[cfg(test)]
mod tests {
    use crate::tui::render::render_chat_area;
    use crate::tui::theme::Theme;
    use crate::tui::{App, AppModal};
    use blazer_common::{ChatMessage, MessageRole};
    use blazer_core::{AgentMessage, SessionEntry};
    use ratatui::{backend::TestBackend, Terminal};

    const TEXT: &str = "revisa el parser de relay.rs antes de seguir con las pruebas";

    fn envelope(
        to: &blazer_core::AgentSessionId,
        from: &blazer_core::AgentSessionId,
        policy: blazer_core::WakePolicy,
        body: &str,
    ) -> blazer_core::AgentEventEnvelope {
        blazer_core::AgentEventEnvelope {
            version: 1,
            event_id: blazer_core::AgentEventId::new(),
            swarm_id: None,
            from: blazer_core::AgentEndpoint {
                kind: blazer_core::EndpointKind::Agent,
                session_id: Some(from.clone()),
                display_name: Some("coordinador".into()),
                role: Some("coordinator".into()),
            },
            to_session_id: to.clone(),
            kind: blazer_core::AgentEventKind::Message,
            body: body.into(),
            description: None,
            correlation_id: None,
            reason: None,
            wake_policy: policy,
            created_at: chrono::Utc::now(),
            sequence: 1,
        }
    }

    fn screen(app: &mut App, width: u16, height: u16) -> String {
        let theme = Theme::default();
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal
            .draw(|f| render_chat_area(f, f.area(), app, &theme))
            .unwrap();
        terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect()
    }

    fn member_panel(app: &mut App) -> (String, blazer_core::AgentSessionId) {
        let parent = app.active_session_id.clone().expect("default session");
        let child = blazer_core::AgentSessionId::new();
        app.handle_session_agent_message(
            &parent,
            AgentMessage::SwarmMemberAdded {
                session_id: child.to_string(),
                agent_type: "explore".into(),
                objective: "do the thing".into(),
                name: None,
                label: None,
            },
        );
        app.active_session_id = Some(child.to_string());
        (parent, child)
    }

    /// A reminder drained by a member reaches its panel as a card with the
    /// sender, the text and what happened to it, not as a bare tag.
    #[test]
    fn a_reminder_between_agents_shows_sender_text_and_state() {
        let mut app = App::default();
        let (parent, child) = member_panel(&mut app);
        let from: blazer_core::AgentSessionId = parent.parse().unwrap();
        let event = envelope(&child, &from, blazer_core::WakePolicy::NeverWake, TEXT);
        app.handle_session_agent_message(
            child.as_str(),
            AgentMessage::SwarmEvent {
                event,
                status: blazer_core::AgentLifecycleStatus::Running,
            },
        );

        let shown = screen(&mut app, 100, 16);
        assert!(shown.contains("revisa el parser"), "text missing: {shown}");
        // The sender reads as a name, capitalised like every other panel.
        assert!(shown.contains("Coordinador"), "sender missing: {shown}");
        assert!(shown.contains("Entregado"), "state missing: {shown}");
        assert!(
            !shown.contains("<agent_event"),
            "raw tag on screen: {shown}"
        );
    }

    /// The same message after the session is reopened from its file.
    #[test]
    fn a_reminder_survives_reopening_the_session() {
        let to = blazer_core::AgentSessionId::new();
        let from = blazer_core::AgentSessionId::new();
        let entries = vec![SessionEntry::AgentEvent {
            event: envelope(&to, &from, blazer_core::WakePolicy::NeverWake, TEXT),
            ts: "2026-11-05T10:00:00Z".into(),
        }];
        let messages =
            App::session_entries_to_chat_messages(&entries, &crate::tui::i18n::lang_es());
        assert_eq!(messages.len(), 1, "the delivered message is in the chat");

        let mut app = App::default();
        app.active_session_mut().unwrap().messages = messages;
        let shown = screen(&mut app, 100, 16);
        assert!(shown.contains("revisa el parser"), "text missing: {shown}");
        assert!(shown.contains("Entregado"), "state missing: {shown}");
    }

    fn sent_card(message: &str) -> ChatMessage {
        let mut card = ChatMessage::new_user(String::new());
        card.role = MessageRole::Assistant;
        card.tools.push(blazer_common::ToolExecution {
            id: "t1".into(),
            tool_name: "swarm_message".into(),
            args: serde_json::json!({
                "sender_id": "aaaaaaaa-1",
                "target_session_id": "bbbbbbbb-2",
                "message": message,
                "delivery": "reminder",
            }),
            status: blazer_common::ToolStatus::Success { duration_ms: 0 },
            result: Some(blazer_common::ToolExecutionResult {
                success: true,
                output: "Reminder queued for member".into(),
                error: None,
                metadata: Default::default(),
            }),
        });
        card
    }

    /// The row of the tool the coordinator used says what was sent, and the
    /// card opens to the whole text.
    #[test]
    fn the_sending_row_shows_the_text_and_opens_to_all_of_it() {
        let long = format!("{TEXT} {}", "y luego otra cosa más. ".repeat(20));
        let card = sent_card(&long);
        let tool = card.tools[0].clone();
        let mut app = App::default();
        app.active_session_mut().unwrap().messages.push(card);
        let shown = screen(&mut app, 100, 10);
        assert!(
            shown.contains("revisa el parser"),
            "row without text: {shown}"
        );

        app.open_tool_modal(&tool);
        let Some(AppModal::Tool(modal)) = &app.modal else {
            panic!("the card opens the tool modal");
        };
        let all = modal.output_lines.join("\n");
        assert!(all.contains(long.trim()), "full text missing: {all}");
        assert!(
            all.contains("aaaaaaaa") && all.contains("bbbbbbbb"),
            "{all}"
        );
        assert!(all.contains("reminder"), "mode missing: {all}");
    }
}
