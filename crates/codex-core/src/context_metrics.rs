use crate::{estimate_conversation_tokens, estimate_tokens, SessionEntry};
use serde::{Deserialize, Serialize};

/// Shared auto-compaction threshold for all surfaces.
pub const DEFAULT_AUTO_COMPACT_THRESHOLD_PCT: f32 = 0.82;

/// Shared, surface-agnostic view of the current context window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextWindowMetrics {
    pub estimated_context_tokens: usize,
    pub max_context_tokens: usize,
    pub remaining_context_tokens: usize,
    pub estimated_system_prompt_tokens: usize,
    pub estimated_tool_tokens: usize,
    pub auto_compact_threshold_tokens: usize,
    pub auto_compact_percent_of_threshold: usize,
    pub last_response_tokens_used: Option<usize>,
}

/// Convert persisted session entries into user/assistant pairs suitable for
/// context estimation and compaction heuristics.
pub fn session_entries_to_context_pairs(entries: &[SessionEntry]) -> Vec<(String, String)> {
    entries
        .iter()
        .flat_map(|entry| match entry {
            SessionEntry::User { content, .. } => vec![("user".to_string(), content.clone())],
            SessionEntry::Assistant { content, .. } => {
                vec![("assistant".to_string(), content.clone())]
            }
            SessionEntry::Compaction { summary, .. } => vec![(
                "user".to_string(),
                format!("[Session summary]\n{}", summary),
            )],
            SessionEntry::ToolCall {
                name, args, result, ..
            } => {
                let args_json =
                    serde_json::to_string(args).unwrap_or_else(|_| "{\"error\":\"args\"}".into());
                vec![
                    (
                        "assistant".to_string(),
                        format!("[tool_call:{}]\n{}", name, args_json),
                    ),
                    (
                        "tool".to_string(),
                        format!("[tool_result:{}]\n{}", name, result),
                    ),
                ]
            }
            SessionEntry::Attachment { .. }
            | SessionEntry::Artifact { .. }
            | SessionEntry::SessionStart { .. }
            | SessionEntry::SessionMeta { .. }
            | SessionEntry::CompactionLink { .. } => vec![],
        })
        .collect()
}

/// Estimate context usage for a set of session entries, optionally including
/// the next user input that is about to be sent.
pub fn estimate_context_window_tokens(
    entries: &[SessionEntry],
    next_user_input: Option<&str>,
    system_prompt: Option<&str>,
) -> usize {
    let system_prompt_tokens = system_prompt
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|prompt| estimate_conversation_tokens(&[("system".to_string(), prompt.to_string())]))
        .unwrap_or(0);

    let mut pairs = session_entries_to_context_pairs(entries);
    if let Some(input) = next_user_input
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        pairs.push(("user".to_string(), input.to_string()));
    }
    system_prompt_tokens + estimate_conversation_tokens(&pairs)
}

/// Build a reusable context/token summary that any UI can display in its own
/// preferred format.
pub fn compute_context_window_metrics(
    entries: &[SessionEntry],
    max_context_tokens: usize,
    next_user_input: Option<&str>,
    system_prompt: Option<&str>,
    auto_compact_threshold_pct: f32,
    last_response_tokens_used: Option<usize>,
) -> ContextWindowMetrics {
    let estimated_system_prompt_tokens = system_prompt
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(estimate_tokens)
        .unwrap_or(0);
    let estimated_tool_tokens = entries
        .iter()
        .filter_map(|entry| match entry {
            SessionEntry::ToolCall {
                name, args, result, ..
            } => Some(
                estimate_tokens(name)
                    + estimate_tokens(&serde_json::to_string(args).unwrap_or_default())
                    + estimate_tokens(result),
            ),
            _ => None,
        })
        .sum();
    let estimated_context_tokens =
        estimate_context_window_tokens(entries, next_user_input, system_prompt);
    let max_context_tokens = max_context_tokens.max(1);
    let auto_compact_threshold_tokens =
        ((max_context_tokens as f32) * auto_compact_threshold_pct).round() as usize;
    let auto_compact_percent_of_threshold = if auto_compact_threshold_tokens == 0 {
        0
    } else {
        ((estimated_context_tokens as f32 / auto_compact_threshold_tokens as f32) * 100.0).round()
            as usize
    };

    ContextWindowMetrics {
        estimated_context_tokens,
        max_context_tokens,
        remaining_context_tokens: max_context_tokens.saturating_sub(estimated_context_tokens),
        estimated_system_prompt_tokens,
        estimated_tool_tokens,
        auto_compact_threshold_tokens,
        auto_compact_percent_of_threshold,
        last_response_tokens_used: last_response_tokens_used.filter(|value| *value > 0),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        compute_context_window_metrics, estimate_context_window_tokens,
        session_entries_to_context_pairs, DEFAULT_AUTO_COMPACT_THRESHOLD_PCT,
    };
    use crate::SessionEntry;

    fn demo_entries() -> Vec<SessionEntry> {
        vec![
            SessionEntry::SessionStart {
                session_id: "demo".into(),
                project_dir: Some("/tmp/demo".into()),
                ts: "2026-01-01T00:00:00Z".into(),
            },
            SessionEntry::User {
                content: "hola".into(),
                ts: "2026-01-01T00:00:01Z".into(),
            },
            SessionEntry::Assistant {
                content: "hola, ¿qué necesitas?".into(),
                ts: "2026-01-01T00:00:02Z".into(),
                thinking: None,
                input_tokens: None,
                output_tokens: None,
                model: None,
                provider: None,
            },
            SessionEntry::Compaction {
                summary: "Resumen denso".into(),
                part: 1,
                ts: "2026-01-01T00:00:03Z".into(),
            },
            SessionEntry::ToolCall {
                name: "read_file".into(),
                args: serde_json::json!({"path":"README.md"}),
                result: "…".into(),
                ts: "2026-01-01T00:00:04Z".into(),
            },
        ]
    }

    #[test]
    fn session_entries_are_reduced_to_context_pairs() {
        let pairs = session_entries_to_context_pairs(&demo_entries());
        assert_eq!(pairs.len(), 5);
        assert_eq!(pairs[0].0, "user");
        assert_eq!(pairs[1].0, "assistant");
        assert!(pairs[2].1.contains("[Session summary]"));
        assert!(pairs[3].1.contains("[tool_call:read_file]"));
        assert!(pairs[4].1.contains("[tool_result:read_file]"));
    }

    #[test]
    fn context_window_estimate_can_include_next_user_input() {
        let entries = demo_entries();
        let without_next = estimate_context_window_tokens(&entries, None, None);
        let with_next = estimate_context_window_tokens(&entries, Some("haz una prueba"), None);
        assert!(with_next > without_next);
    }

    #[test]
    fn context_window_metrics_report_threshold_progress() {
        let metrics = compute_context_window_metrics(
            &demo_entries(),
            32_768,
            Some("continua"),
            Some("system prompt"),
            DEFAULT_AUTO_COMPACT_THRESHOLD_PCT,
            Some(321),
        );
        assert_eq!(metrics.max_context_tokens, 32_768);
        assert!(metrics.estimated_context_tokens > 0);
        assert!(metrics.estimated_system_prompt_tokens > 0);
        assert!(metrics.estimated_tool_tokens > 0);
        assert!(metrics.auto_compact_threshold_tokens > 0);
        assert_eq!(metrics.last_response_tokens_used, Some(321));
    }
}
