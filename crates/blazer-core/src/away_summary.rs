use blazer_common::{ChatMessage, MessageRole, Session};
use chrono::{DateTime, Duration, Utc};

pub const AWAY_SUMMARY_PREFIX: &str = "Resumen al volver:";
const DEFAULT_IDLE_THRESHOLD_MINUTES: i64 = 10;
const RECENT_MESSAGE_WINDOW: usize = 12;
const RECENT_SYSTEM_MESSAGE_WINDOW: usize = 16;

pub fn build_away_summary(
    session: &Session,
    messages: &[ChatMessage],
    now: DateTime<Utc>,
) -> Option<String> {
    if messages.is_empty() {
        return None;
    }

    let idle_for = now.signed_duration_since(session.updated_at);
    if idle_for < Duration::minutes(DEFAULT_IDLE_THRESHOLD_MINUTES) {
        return None;
    }

    let recent = messages
        .iter()
        .filter(|message| !matches!(message.role, MessageRole::System))
        .rev()
        .take(RECENT_MESSAGE_WINDOW)
        .collect::<Vec<_>>();
    if recent.is_empty() {
        return None;
    }

    let task = infer_high_level_task(session, &recent)?;
    let user_checkpoint = infer_user_checkpoint(&recent);
    let assistant_checkpoint = infer_assistant_checkpoint(&recent);
    let next_step = infer_next_step(&recent)?;
    let workspace_note = infer_recent_workspace_changes(messages);

    let mut parts = vec![format!(
        "{AWAY_SUMMARY_PREFIX} Llevabas fuera {}.",
        humanize_duration(idle_for)
    )];
    parts.push(task);
    if let Some(user_checkpoint) = user_checkpoint {
        parts.push(user_checkpoint);
    }
    if let Some(assistant_checkpoint) = assistant_checkpoint {
        parts.push(assistant_checkpoint);
    }
    parts.push(next_step);
    if let Some(workspace_note) = workspace_note {
        parts.push(workspace_note);
    }

    Some(parts.join(" "))
}

fn infer_high_level_task(session: &Session, recent: &[&ChatMessage]) -> Option<String> {
    session
        .preview
        .as_deref()
        .map(normalize_inline_text)
        .filter(|value| !value.is_empty())
        .map(|value| format!("Objetivo activo: {}.", truncate_text(&value, 160)))
        .or_else(|| {
            recent
                .iter()
                .rev()
                .find(|message| matches!(message.role, MessageRole::User))
                .map(|message| normalize_inline_text(&message.content))
                .filter(|value| !value.is_empty())
                .map(|value| format!("Objetivo activo: {}.", truncate_text(&value, 160)))
        })
}

fn infer_user_checkpoint(recent: &[&ChatMessage]) -> Option<String> {
    recent
        .iter()
        .rev()
        .find(|message| matches!(message.role, MessageRole::User))
        .map(|message| normalize_inline_text(&message.content))
        .filter(|value| !value.is_empty())
        .map(|value| format!("Último pedido del usuario: {}.", truncate_text(&value, 140)))
}

fn infer_assistant_checkpoint(recent: &[&ChatMessage]) -> Option<String> {
    let assistant = recent
        .iter()
        .find(|message| matches!(message.role, MessageRole::Assistant))?;

    let tool_names = assistant
        .tools
        .iter()
        .map(|tool| tool.tool_name.as_str())
        .collect::<Vec<_>>();
    let content = normalize_inline_text(&assistant.content);

    match (!tool_names.is_empty(), content.is_empty()) {
        (true, false) => Some(format!(
            "Último movimiento del asistente: {} y dejó este punto útil: {}.",
            summarize_tool_names(&tool_names),
            truncate_text(&content, 140)
        )),
        (true, true) => Some(format!(
            "Último movimiento del asistente: {}.",
            summarize_tool_names(&tool_names)
        )),
        (false, false) => Some(format!(
            "Último punto útil del asistente: {}.",
            truncate_text(&content, 140)
        )),
        (false, true) => None,
    }
}

fn infer_next_step(recent: &[&ChatMessage]) -> Option<String> {
    let last = recent.first()?;

    match last.role {
        MessageRole::User => {
            let content = normalize_inline_text(&last.content);
            if content.is_empty() {
                Some("Próximo paso sugerido: retomar desde la última petición pendiente.".into())
            } else {
                Some(format!(
                    "Próximo paso sugerido: responder o ejecutar {}.",
                    truncate_text(&content, 110)
                ))
            }
        }
        MessageRole::Assistant => {
            let tool_names = last
                .tools
                .iter()
                .map(|tool| tool.tool_name.as_str())
                .collect::<Vec<_>>();

            if !tool_names.is_empty() {
                Some(format!(
                    "Próximo paso sugerido: revisar {} y seguir desde ese resultado.",
                    summarize_tool_names(&tool_names)
                ))
            } else {
                let content = normalize_inline_text(&last.content);
                if content.is_empty() {
                    Some(
                        "Próximo paso sugerido: continuar desde la última respuesta del asistente."
                            .into(),
                    )
                } else {
                    Some(format!(
                        "Próximo paso sugerido: continuar desde {}.",
                        truncate_text(&content, 110)
                    ))
                }
            }
        }
        MessageRole::System => None,
    }
}

fn infer_recent_workspace_changes(messages: &[ChatMessage]) -> Option<String> {
    let reminder = messages
        .iter()
        .filter(|message| matches!(message.role, MessageRole::System))
        .filter(|message| message.content.contains("<workspace_changes>"))
        .rev()
        .take(RECENT_SYSTEM_MESSAGE_WINDOW)
        .find_map(|message| parse_workspace_change_reminder(&message.content))?;

    let mut parts = Vec::new();
    if let Some(modified) = reminder.modified {
        parts.push(format!("modificados {modified}"));
    }
    if let Some(added) = reminder.added {
        parts.push(format!("añadidos {added}"));
    }
    if let Some(deleted) = reminder.deleted {
        parts.push(format!("borrados {deleted}"));
    }

    if parts.is_empty() {
        None
    } else {
        Some(format!("Cambios externos recientes: {}.", parts.join("; ")))
    }
}

#[derive(Default)]
struct WorkspaceChangeReminder {
    modified: Option<String>,
    added: Option<String>,
    deleted: Option<String>,
}

fn parse_workspace_change_reminder(content: &str) -> Option<WorkspaceChangeReminder> {
    if !content.contains("<workspace_changes>") {
        return None;
    }

    let mut reminder = WorkspaceChangeReminder::default();
    for line in content.lines().map(str::trim) {
        if let Some(value) = line.strip_prefix("- Modified: ") {
            reminder.modified = normalize_workspace_change_value(value);
        } else if let Some(value) = line.strip_prefix("- Added: ") {
            reminder.added = normalize_workspace_change_value(value);
        } else if let Some(value) = line.strip_prefix("- Deleted: ") {
            reminder.deleted = normalize_workspace_change_value(value);
        }
    }

    if reminder.modified.is_none() && reminder.added.is_none() && reminder.deleted.is_none() {
        None
    } else {
        Some(reminder)
    }
}

fn normalize_workspace_change_value(value: &str) -> Option<String> {
    let trimmed = normalize_inline_text(value);
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed)
    }
}

fn summarize_tool_names(tools: &[&str]) -> String {
    match tools {
        [] => "sin tools destacables".into(),
        [single] => format!("se ejecutó `{single}`"),
        [first, second] => format!("se ejecutaron `{first}` y `{second}`"),
        [first, second, rest @ ..] => {
            format!("se ejecutaron `{first}`, `{second}` y {} más", rest.len())
        }
    }
}

fn humanize_duration(duration: Duration) -> String {
    let minutes = duration.num_minutes();
    if minutes < 60 {
        return format!("{} min", minutes.max(1));
    }

    let hours = duration.num_hours();
    if hours < 24 {
        let rem_minutes = minutes - hours * 60;
        if rem_minutes == 0 {
            return format!("{} h", hours);
        }
        return format!("{} h {} min", hours, rem_minutes);
    }

    let days = duration.num_days();
    if days == 1 {
        "1 día".into()
    } else {
        format!("{} días", days)
    }
}

fn normalize_inline_text(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn truncate_text(text: &str, max_chars: usize) -> String {
    let mut chars = text.chars();
    let preview = chars.by_ref().take(max_chars).collect::<String>();
    if chars.next().is_some() {
        format!("{preview}…")
    } else {
        preview
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use blazer_common::{ToolExecution, ToolExecutionResult, ToolMetadata, ToolStatus};
    use chrono::TimeZone;

    fn sample_session(updated_at: DateTime<Utc>) -> Session {
        Session {
            id: "session-1".into(),
            name: "Blazer Session".into(),
            preview: Some("migrar el formatter de la TUI".into()),
            mode: "question".into(),
            workspace: ".".into(),
            agent_slug: None,
            created_at: updated_at,
            updated_at,
            message_count: 2,
            ephemeral: false,
            origin: None,
            machine: None,
            connected: None,
            state: None,
            model: None,
        }
    }

    fn message(role: MessageRole, content: &str, timestamp: DateTime<Utc>) -> ChatMessage {
        ChatMessage {
            id: uuid::Uuid::new_v4().to_string(),
            role,
            content: content.into(),
            thinking: None,
            tools: Vec::new(),
            attachments: Vec::new(),
            timestamp,
            kind: None,
        }
    }

    #[test]
    fn skips_recent_sessions() {
        let now = Utc.with_ymd_and_hms(2026, 4, 12, 18, 0, 0).unwrap();
        let session = sample_session(now - Duration::minutes(5));
        let messages = vec![message(MessageRole::User, "hola", session.updated_at)];
        assert!(build_away_summary(&session, &messages, now).is_none());
    }

    #[test]
    fn builds_summary_for_idle_session() {
        let now = Utc.with_ymd_and_hms(2026, 4, 12, 18, 0, 0).unwrap();
        let session = sample_session(now - Duration::minutes(48));
        let messages = vec![
            message(
                MessageRole::User,
                "quiero mejorar el formatter markdown y el rendering de tablas",
                session.updated_at - Duration::minutes(2),
            ),
            message(
                MessageRole::Assistant,
                "He revisado el renderer actual y faltan tablas.",
                session.updated_at,
            ),
        ];

        let summary = build_away_summary(&session, &messages, now).unwrap();
        assert!(summary.starts_with(AWAY_SUMMARY_PREFIX));
        assert!(summary.contains("48 min"));
        assert!(summary.contains("Objetivo activo"));
        assert!(summary.contains("Último pedido del usuario"));
        assert!(summary.contains("Último punto útil del asistente"));
    }

    #[test]
    fn mentions_recent_tools_when_present() {
        let now = Utc.with_ymd_and_hms(2026, 4, 12, 18, 0, 0).unwrap();
        let session = sample_session(now - Duration::minutes(30));
        let mut assistant = message(MessageRole::Assistant, "", session.updated_at);
        assistant.tools.push(ToolExecution {
            id: "tool-1".into(),
            tool_name: "read_file".into(),
            args: serde_json::json!({ "path": "README.md" }),
            status: ToolStatus::Success { duration_ms: 12 },
            result: Some(ToolExecutionResult {
                success: true,
                output: "content".into(),
                error: None,
                metadata: ToolMetadata {
                    duration_ms: 12,
                    bytes_read: None,
                    bytes_written: None,
                    files_affected: vec!["README.md".into()],
                },
            }),
        });

        let summary = build_away_summary(&session, &[assistant], now).unwrap();
        assert!(summary.contains("`read_file`"));
    }

    #[test]
    fn mentions_recent_workspace_changes_when_present() {
        let now = Utc.with_ymd_and_hms(2026, 4, 12, 18, 0, 0).unwrap();
        let session = sample_session(now - Duration::minutes(30));
        let messages = vec![
            message(
                MessageRole::User,
                "quiero revisar el estado del proyecto",
                session.updated_at - Duration::minutes(3),
            ),
            ChatMessage {
                id: uuid::Uuid::new_v4().to_string(),
                role: MessageRole::System,
                content: "<workspace_changes>\n- Modified: crates/blazer-client/src/tui/mod.rs, README.md\n- Added: docs/notes.md\nAdjust your reasoning to the updated workspace before acting again.\n</workspace_changes>".into(),
                thinking: None,
                tools: Vec::new(),
                attachments: Vec::new(),
                timestamp: session.updated_at,
                kind: None,
            },
        ];

        let summary = build_away_summary(&session, &messages, now).unwrap();
        assert!(summary.contains("Cambios externos recientes"));
        assert!(summary.contains("crates/blazer-client/src/tui/mod.rs"));
        assert!(summary.contains("docs/notes.md"));
    }
}
