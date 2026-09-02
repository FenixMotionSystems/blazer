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
    /// Percent of the FULL max context in use — the number a header should
    /// display. Distinct from `auto_compact_percent_of_threshold` (percent of
    /// the 82% compaction threshold): showing that one under the same "%"
    /// label made 169k/1M read as 21% instead of 17%. serde(default) so
    /// pre-field payloads still deserialize.
    #[serde(default)]
    pub percent_of_max: usize,
    pub last_response_tokens_used: Option<usize>,
}

/// Convert persisted session entries into user/assistant pairs suitable for
/// context estimation and compaction heuristics.
pub fn session_entries_to_context_pairs(entries: &[SessionEntry]) -> Vec<(String, String)> {
    entries
        .iter()
        .flat_map(|entry| match entry {
            // Not conversation: it costs no context and must not be counted.
            SessionEntry::SkillLoaded { .. } => vec![],
            SessionEntry::User { content, .. } => vec![("user".to_string(), content.clone())],
            SessionEntry::Assistant { content, .. } => {
                vec![("assistant".to_string(), content.clone())]
            }
            SessionEntry::AgentEvent { event, .. } => {
                vec![("user".to_string(), event.project_for_model())]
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
            | SessionEntry::Migration { .. }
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
        percent_of_max: ((estimated_context_tokens as f32 / max_context_tokens as f32) * 100.0)
            .round() as usize,
        last_response_tokens_used: last_response_tokens_used.filter(|value| *value > 0),
    }
}

/// The 3-level compaction scale. Higher levels are more aggressive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompactionLevel {
    /// Micro (75%): prune verbose tool outputs in-place. No LLM call.
    Micro,
    /// Auto (90%): full LLM summary. Existing behavior.
    Auto,
    /// Emergency (97%): no LLM. Discard all but the last N messages.
    Emergency,
}

/// Configurable thresholds for 3-level compaction.
#[derive(Debug, Clone)]
pub struct CompactionThresholds {
    pub micro_pct: f32,
    pub auto_pct: f32,
    pub emergency_pct: f32,
    pub emergency_keep_messages: usize,
    pub micro_prune_threshold_chars: usize,
    pub micro_prune_target_chars: usize,
    /// Target for tool results the agent is GOVERNED BY rather than informed by
    /// (see `is_governing_tool_result` in `compaction.rs`). A `skill_read` body
    /// is the contract the model is mid-execution of, and cutting it to 500
    /// chars deletes the middle — the rules — while the model keeps working.
    pub micro_prune_contract_target_chars: usize,
    pub micro_prune_oldest_fraction: f32,
}

impl Default for CompactionThresholds {
    fn default() -> Self {
        Self {
            micro_pct: 0.75,
            // TUI / idle path (compaction fired when the user is talking, not mid
            // agent-loop): full LLM compaction at 78%. The agent's own mid-loop
            // compaction uses CompactionConfig at 90% ("sí o sí") instead.
            auto_pct: 0.78,
            // 95% leaves ~5% headroom (≈13k tokens at 256k) for the model's own
            // think + the compaction summary it generates.
            emergency_pct: 0.95,
            emergency_keep_messages: 10,
            micro_prune_threshold_chars: 1_500,
            micro_prune_target_chars: 500,
            // The largest installed skill body measured 32.4 KB and `skill_read`
            // prepends a file tree, so 40 000 chars carries every one of them
            // whole. It is a ceiling, not an exemption: beyond it a body is cut
            // like any other result, keeping 30 K head + 10 K tail.
            micro_prune_contract_target_chars: 40_000,
            micro_prune_oldest_fraction: 0.5,
        }
    }
}

/// Determine which compaction level is needed, if any.
pub fn check_compaction_level(
    current_tokens: usize,
    max_tokens: usize,
    thresholds: &CompactionThresholds,
) -> Option<CompactionLevel> {
    if max_tokens == 0 {
        return None;
    }
    let ratio = current_tokens as f32 / max_tokens as f32;
    if ratio >= thresholds.emergency_pct {
        Some(CompactionLevel::Emergency)
    } else if ratio >= thresholds.auto_pct {
        Some(CompactionLevel::Auto)
    } else if ratio >= thresholds.micro_pct {
        Some(CompactionLevel::Micro)
    } else {
        None
    }
}

#[cfg(test)]
mod compaction_level_tests {
    use super::*;

    #[test]
    fn compaction_level_none_when_below_micro() {
        let level = check_compaction_level(7_000, 10_000, &CompactionThresholds::default());
        assert_eq!(level, None);
    }

    #[test]
    fn compaction_level_micro_at_75_pct() {
        let level = check_compaction_level(7_600, 10_000, &CompactionThresholds::default());
        assert_eq!(level, Some(CompactionLevel::Micro));
    }

    #[test]
    fn compaction_level_auto_at_90_pct() {
        let level = check_compaction_level(9_100, 10_000, &CompactionThresholds::default());
        assert_eq!(level, Some(CompactionLevel::Auto));
    }

    #[test]
    fn compaction_level_emergency_at_97_pct() {
        let level = check_compaction_level(9_750, 10_000, &CompactionThresholds::default());
        assert_eq!(level, Some(CompactionLevel::Emergency));
    }

    #[test]
    fn compaction_thresholds_default_values() {
        let t = CompactionThresholds::default();
        assert_eq!(t.micro_pct, 0.75);
        assert_eq!(t.auto_pct, 0.78);
        assert_eq!(t.emergency_pct, 0.95);
    }
}

// ---------------------------------------------------------------------------
// Task 10 — single compaction-level owner
// ---------------------------------------------------------------------------

/// The ONE place compaction levels are decided. Surfaces and the agent both
/// call this instead of constructing their own thresholds. Thresholds are
/// constants — no more 0.78 / 0.82 / 0.90 drift.
pub const AUTO_PCT: f32 = 0.80;
pub const EMERGENCY_PCT: f32 = 0.95;

pub fn compaction_level_for(current_tokens: usize, window_tokens: usize) -> Option<CompactionLevel> {
    if window_tokens == 0 {
        return None;
    }
    let ratio = current_tokens as f32 / window_tokens as f32;
    if ratio >= EMERGENCY_PCT {
        Some(CompactionLevel::Emergency)
    } else if ratio >= AUTO_PCT {
        Some(CompactionLevel::Auto)
    } else {
        None
    }
}

#[cfg(test)]
mod compaction_level_for_tests {
    use super::*;

    #[test]
    fn below_80_pct_returns_none() {
        assert_eq!(compaction_level_for(7_900, 10_000), None);
    }

    #[test]
    fn at_80_pct_returns_auto() {
        assert_eq!(compaction_level_for(8_000, 10_000), Some(CompactionLevel::Auto));
    }

    #[test]
    fn at_94_9_pct_still_auto() {
        assert_eq!(compaction_level_for(9_490, 10_000), Some(CompactionLevel::Auto));
    }

    #[test]
    fn at_95_pct_returns_emergency() {
        assert_eq!(compaction_level_for(9_500, 10_000), Some(CompactionLevel::Emergency));
    }

    #[test]
    fn zero_window_returns_none() {
        assert_eq!(compaction_level_for(5_000, 0), None);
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
                kind: None,
            },
            SessionEntry::Assistant {
                content: "hola, ¿qué necesitas?".into(),
                ts: "2026-01-01T00:00:02Z".into(),
                thinking: None,
                input_tokens: None,
                output_tokens: None,
                model: None,
                provider: None,
                kind: None,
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

    // Live UX bug (2026-07-06): the header "%" meant two different things —
    // the real-count path showed % of the full max context, the estimated
    // path showed % of the 82% compaction THRESHOLD (169k/1M rendered as 21%
    // instead of 17%). percent_of_max is the single consistent denominator.
    #[test]
    fn percent_of_max_uses_the_full_context_as_denominator() {
        let metrics = compute_context_window_metrics(
            &demo_entries(),
            1_000_000,
            None,
            None,
            DEFAULT_AUTO_COMPACT_THRESHOLD_PCT,
            None,
        );
        let expected =
            ((metrics.estimated_context_tokens as f32 / 1_000_000.0) * 100.0).round() as usize;
        assert_eq!(metrics.percent_of_max, expected);
        // The threshold-relative number is always the larger of the two
        // (same numerator, smaller denominator) — they must not be conflated.
        assert!(metrics.auto_compact_percent_of_threshold >= metrics.percent_of_max);
    }

    #[test]
    fn metrics_deserialize_without_percent_of_max_for_old_payloads() {
        let old = r#"{
            "estimated_context_tokens": 170000,
            "max_context_tokens": 1000000,
            "remaining_context_tokens": 830000,
            "estimated_system_prompt_tokens": 0,
            "estimated_tool_tokens": 0,
            "auto_compact_threshold_tokens": 820000,
            "auto_compact_percent_of_threshold": 21,
            "last_response_tokens_used": null
        }"#;
        let metrics: super::ContextWindowMetrics = serde_json::from_str(old).unwrap();
        assert_eq!(metrics.percent_of_max, 0, "old payloads default to 0");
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
