use chrono::{DateTime, Duration, Utc};
use codex_common::{ChatMessage, MessageRole, Session};

pub const AWAY_SUMMARY_PREFIX: &str = "Resumen al volver:";
const DEFAULT_IDLE_THRESHOLD_MINUTES: i64 = 10;
const RECENT_MESSAGE_WINDOW: usize = 12;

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
    let next_step = infer_next_step(&recent)?;

    Some(format!(
        "{AWAY_SUMMARY_PREFIX} {task} Llevabas fuera {idle}. {next_step}",
        idle = humanize_duration(idle_for)
    ))
}

fn infer_high_level_task(session: &Session, recent: &[&ChatMessage]) -> Option<String> {
    session
        .preview
        .as_deref()
        .map(normalize_inline_text)
        .filter(|value| !value.is_empty())
        .map(|value| format!("Estabas trabajando en: {}.", truncate_text(&value, 120)))
        .or_else(|| {
            recent
                .iter()
                .rev()
                .find(|message| matches!(message.role, MessageRole::User))
                .map(|message| normalize_inline_text(&message.content))
                .filter(|value| !value.is_empty())
                .map(|value| format!("Estabas con esta petición: {}.", truncate_text(&value, 120)))
        })
}

fn infer_next_step(recent: &[&ChatMessage]) -> Option<String> {
    let last = recent.first()?;

    match last.role {
        MessageRole::User => {
            let content = normalize_inline_text(&last.content);
            if content.is_empty() {
                Some("Siguiente paso probable: retomar desde la última petición pendiente.".into())
            } else {
                Some(format!(
                    "Siguiente paso probable: responder o ejecutar {}.",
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
                    "Último movimiento: {}. Siguiente paso: revisar ese resultado y seguir desde ahí.",
                    summarize_tool_names(&tool_names)
                ))
            } else {
                let content = normalize_inline_text(&last.content);
                if content.is_empty() {
                    Some("Siguiente paso probable: continuar desde la última respuesta del asistente.".into())
                } else {
                    Some(format!(
                        "Último punto útil: {}.",
                        truncate_text(&content, 110)
                    ))
                }
            }
        }
        MessageRole::System => None,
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
    use chrono::TimeZone;
    use codex_common::{ToolExecution, ToolExecutionResult, ToolMetadata, ToolStatus};

    fn sample_session(updated_at: DateTime<Utc>) -> Session {
        Session {
            id: "session-1".into(),
            name: "Blazer Session".into(),
            preview: Some("migrar el formatter de la TUI".into()),
            mode: "question".into(),
            workspace: ".".into(),
            created_at: updated_at,
            updated_at,
            message_count: 2,
            ephemeral: false,
        }
    }

    fn message(role: MessageRole, content: &str, timestamp: DateTime<Utc>) -> ChatMessage {
        ChatMessage {
            id: uuid::Uuid::new_v4().to_string(),
            role,
            content: content.into(),
            thinking: None,
            tools: Vec::new(),
            timestamp,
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
}
