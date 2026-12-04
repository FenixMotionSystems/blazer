//! Why a prompt cache was lost, from our side of the wire.
//!
//! Providers cache by **prefix**: the longest run of identical leading content
//! (tools, then system prompt, then messages) is read back cheaply, and
//! everything after the first difference is billed fresh. A turn that loses
//! its cache therefore has exactly two possible stories:
//!
//! 1. *We* changed something early in the request (an edited system prompt, a
//!    tool result that was pruned, a message that disappeared in a
//!    compaction). The prefix differs from the previous call's and the first
//!    difference says where.
//! 2. *They* dropped it. The prefix is byte-identical to the previous call's
//!    and the cache still missed: it expired or was evicted on their side.
//!
//! This module fingerprints a request and compares it with the previous one so
//! the two stories can be told apart in a log line, instead of guessed at from a
//! CSV after the fact.

use serde::{Deserialize, Serialize};
use std::hash::{Hash, Hasher};

/// One request, reduced to hashes in cache order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PromptFingerprint {
    tools: u64,
    system: u64,
    /// `(role, hash of the whole serialized message)`.
    messages: Vec<(String, u64)>,
}

fn hash_of(text: &str) -> u64 {
    // `DefaultHasher::new()` is SipHash with fixed keys: deterministic inside a
    // process, which is all a comparison between two calls needs.
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

impl PromptFingerprint {
    /// `tools` and each message are whatever stable serialization the caller
    /// has (JSON works); only equality between two calls matters.
    pub fn new(tools: &str, system: &str, messages: &[(String, String)]) -> Self {
        Self {
            tools: hash_of(tools),
            system: hash_of(system),
            messages: messages
                .iter()
                .map(|(role, body)| (role.clone(), hash_of(body)))
                .collect(),
        }
    }

    /// One request reduced to hashes in cache order: `tools`, `system`, then
    /// each message.
    ///
    /// Lives here, next to the comparison, because two surfaces now fingerprint
    /// the same request: the agent loop (whose line is the client's book) and
    /// the server's relay (which is the one that speaks to the provider when a
    /// TUI sits in server mode, so it is the one that can say what the provider
    /// was given). Two implementations of "what does the prefix look like"
    /// would drift, and a diagnosis you cannot compare across the two sides is
    /// not a diagnosis.
    pub fn of_input(input: &crate::llm::ChatInput) -> Self {
        let tools = input
            .tools
            .as_ref()
            .and_then(|tools| serde_json::to_string(tools).ok())
            .unwrap_or_default();
        let messages: Vec<(String, String)> = input
            .messages
            .iter()
            .map(|m| {
                (
                    m.role.clone(),
                    serde_json::to_string(m).unwrap_or_default(),
                )
            })
            .collect();
        Self::new(&tools, &input.system, &messages)
    }

    pub fn message_count(&self) -> usize {
        self.messages.len()
    }

    /// The head of the request as two short hashes, for the log line: two
    /// calls of one conversation that print the same `tools=` and `system=`
    /// had the same head, and one that differs says which half moved.
    pub fn head_label(&self) -> String {
        format!(
            "tools={:08x} system={:08x}",
            self.tools as u32, self.system as u32
        )
    }
}

/// How a message in the shared region changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageChange {
    /// Same position, different content (a pruned or rewritten message).
    Changed,
    /// The previous request had a message here and this one does not (history
    /// was cut short, as a compaction does).
    Removed,
}

/// The first place this request stops matching the previous one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "at", rename_all = "snake_case")]
pub enum Divergence {
    Tools,
    System,
    Message {
        index: u32,
        role: String,
        change: MessageChange,
    },
}

/// What one call's prefix looked like next to the previous call's.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CacheNote {
    /// Leading messages identical to the previous request's (meaningful only
    /// when `divergence` is `None` or a message divergence).
    pub shared_messages: u32,
    pub total_messages: u32,
    /// `None`: the previous request is a prefix of this one, which is how a
    /// conversation normally grows.
    pub divergence: Option<Divergence>,
    /// Milliseconds since the previous call started, when known.
    pub gap_ms: Option<u64>,
}

/// Compare `now` with the request before it. `None` when there is no earlier
/// request (the first call of a session has nothing to compare with).
pub fn compare(previous: Option<&PromptFingerprint>, now: &PromptFingerprint) -> Option<CacheNote> {
    let previous = previous?;
    let total_messages = now.messages.len() as u32;
    let note = |shared: usize, divergence: Option<Divergence>| CacheNote {
        shared_messages: shared as u32,
        total_messages,
        divergence,
        gap_ms: None,
    };
    if previous.tools != now.tools {
        return Some(note(0, Some(Divergence::Tools)));
    }
    if previous.system != now.system {
        return Some(note(0, Some(Divergence::System)));
    }
    let mut shared = 0usize;
    for (before, after) in previous.messages.iter().zip(now.messages.iter()) {
        if before == after {
            shared += 1;
        } else {
            return Some(note(
                shared,
                Some(Divergence::Message {
                    index: shared as u32,
                    role: before.0.clone(),
                    change: MessageChange::Changed,
                }),
            ));
        }
    }
    if previous.messages.len() > now.messages.len() {
        let gone = &previous.messages[now.messages.len()];
        return Some(note(
            shared,
            Some(Divergence::Message {
                index: shared as u32,
                role: gone.0.clone(),
                change: MessageChange::Removed,
            }),
        ));
    }
    Some(note(shared, None))
}

/// What to say about a call, given its measured cache use.
#[derive(Clone, Debug, PartialEq)]
pub enum Verdict {
    /// Nothing worth saying.
    Fine,
    /// The cache dropped and the prefix changed: ours to fix.
    LostAfterOurChange(Divergence),
    /// The cache dropped and the prefix is identical: the provider's doing.
    LostWithSamePrefix { gap_ms: Option<u64> },
    /// The cache dropped on a call with no earlier call in this run to compare
    /// against — the first one after the session was reopened. Whose doing it
    /// was cannot be known; the time since the previous call usually explains
    /// it (providers keep a cache for minutes).
    LostAfterReopen { gap_ms: Option<u64> },
}

/// What the provider itself answered about the cache of one call
/// (`prompt_cache_diagnostics`, GPT-5.6 and later).
///
/// This is the provider's own account of a miss, and it outranks anything
/// inferred from our side of the wire: `tools_changed` says the tool list moved,
/// `model_changed` says the model did, and `cache_hit` with a small reusable
/// prefix says the cut is where the provider chose to put the cache point.
/// It is only asked for, never acted on (`prompt_cache_options.
/// comparison_response_id` requests a diagnosis and changes no caching
/// behaviour), which is why it belongs in the book next to the reply it
/// explains.
///
/// Every field but `kind` is optional: the docs print `reason` only when a miss
/// has one, and a restricted endpoint has not always sent the token counts.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderCacheDiagnostics {
    /// `cache_hit`, `cache_miss`, `comparison_response_not_found` or
    /// `unavailable`.
    #[serde(rename = "type")]
    pub kind: String,
    /// Why it missed, when the provider says: `model_changed`,
    /// `prompt_cache_key_changed`, `service_tier_changed`, `tools_changed`,
    /// `text_format_changed`, `reasoning_effort_changed`, `verbosity_changed`,
    /// `context_compacted`, `input_changed`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Prompt tokens this call had to read fresh against the compared response.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_missed_tokens: Option<u64>,
    /// Tokens of the compared response that could have been reused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comparison_reusable_tokens: Option<u64>,
    /// Tokens written into the cache, when the provider counts the write side
    /// apart from the read side (`input_tokens_details.cache_write_tokens`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_tokens: Option<u64>,
}

impl ProviderCacheDiagnostics {
    /// One line for a log: the type, the reason when there is one, and the two
    /// token counts that make the answer readable next to `cached=`/`input=`.
    pub fn describe(&self) -> String {
        let mut line = format!("type={}", self.kind);
        if let Some(reason) = self.reason.as_deref() {
            line.push_str(&format!(" reason={reason}"));
        }
        if let Some(missed) = self.cache_missed_tokens {
            line.push_str(&format!(" cache_missed_tokens={missed}"));
        }
        if let Some(reusable) = self.comparison_reusable_tokens {
            line.push_str(&format!(" comparison_reusable_tokens={reusable}"));
        }
        if let Some(written) = self.cache_write_tokens {
            line.push_str(&format!(" cache_write_tokens={written}"));
        }
        line
    }
}

/// A drop of more than this many percentage points against the previous call's
/// hit rate is worth a warning.
pub const DROP_THRESHOLD: f64 = 0.40;

/// `hit` and `previous_hit` are cached/input ratios in `0..=1`; `None` when the
/// provider reported no split for that call (then nothing can be said).
///
/// `gap_since_previous_ms` is the time between this call and the previous one
/// in the ledger; it is only used when there is no fingerprint comparison.
pub fn verdict(
    hit: Option<f64>,
    previous_hit: Option<f64>,
    note: Option<&CacheNote>,
    gap_since_previous_ms: Option<u64>,
) -> Verdict {
    let (Some(hit), Some(previous_hit)) = (hit, previous_hit) else {
        return Verdict::Fine;
    };
    if previous_hit - hit < DROP_THRESHOLD {
        return Verdict::Fine;
    }
    let Some(note) = note else {
        return Verdict::LostAfterReopen {
            gap_ms: gap_since_previous_ms,
        };
    };
    match &note.divergence {
        Some(divergence) => Verdict::LostAfterOurChange(divergence.clone()),
        None => Verdict::LostWithSamePrefix {
            gap_ms: note.gap_ms,
        },
    }
}

/// One line for the log.
pub fn describe(note: &CacheNote) -> String {
    let place = match &note.divergence {
        None => "prefix intact".to_string(),
        Some(Divergence::Tools) => "tool definitions changed".to_string(),
        Some(Divergence::System) => "system prompt changed".to_string(),
        Some(Divergence::Message {
            index,
            role,
            change,
        }) => format!(
            "message {index} ({role}) {}",
            match change {
                MessageChange::Changed => "changed",
                MessageChange::Removed => "was removed",
            }
        ),
    };
    format!(
        "{place}; {}/{} messages shared with the previous call",
        note.shared_messages, note.total_messages
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fp(tools: &str, system: &str, messages: &[(&str, &str)]) -> PromptFingerprint {
        let owned: Vec<(String, String)> = messages
            .iter()
            .map(|(r, b)| (r.to_string(), b.to_string()))
            .collect();
        PromptFingerprint::new(tools, system, &owned)
    }

    #[test]
    fn the_first_call_has_nothing_to_compare_with() {
        assert_eq!(compare(None, &fp("t", "s", &[("user", "hi")])), None);
    }

    #[test]
    fn a_conversation_that_only_grows_keeps_its_prefix() {
        let before = fp("t", "s", &[("user", "a"), ("assistant", "b")]);
        let now = fp(
            "t",
            "s",
            &[("user", "a"), ("assistant", "b"), ("user", "c")],
        );
        let note = compare(Some(&before), &now).unwrap();
        assert_eq!(note.divergence, None);
        assert_eq!((note.shared_messages, note.total_messages), (2, 3));
    }

    #[test]
    fn an_edited_system_prompt_is_named_as_such() {
        let before = fp("t", "s1", &[("user", "a")]);
        let now = fp("t", "s2", &[("user", "a")]);
        assert_eq!(
            compare(Some(&before), &now).unwrap().divergence,
            Some(Divergence::System)
        );
    }

    /// The log label: equal heads print equal text however the messages grow,
    /// and a moved half changes only its own field.
    #[test]
    fn the_head_label_names_which_half_moved() {
        let before = fp("t", "s", &[("user", "a")]).head_label();
        let longer = fp("t", "s", &[("user", "a"), ("assistant", "b")]).head_label();
        assert_eq!(before, longer);
        let other_tools = fp("t2", "s", &[("user", "a")]).head_label();
        let other_system = fp("t", "s2", &[("user", "a")]).head_label();
        let field = |label: &str, name: &str| {
            label
                .split_whitespace()
                .find(|part| part.starts_with(name))
                .map(str::to_string)
        };
        assert_ne!(field(&before, "tools="), field(&other_tools, "tools="));
        assert_eq!(field(&before, "system="), field(&other_tools, "system="));
        assert_ne!(field(&before, "system="), field(&other_system, "system="));
        assert_eq!(field(&before, "tools="), field(&other_system, "tools="));
    }

    #[test]
    fn changed_tool_definitions_win_over_everything_after_them() {
        let before = fp("t1", "s", &[("user", "a")]);
        let now = fp("t2", "s2", &[("user", "b")]);
        assert_eq!(
            compare(Some(&before), &now).unwrap().divergence,
            Some(Divergence::Tools)
        );
    }

    #[test]
    fn a_pruned_tool_result_is_found_at_its_position() {
        let before = fp(
            "t",
            "s",
            &[
                ("user", "a"),
                ("assistant", "call"),
                ("tool", "BIG OUTPUT"),
                ("user", "b"),
            ],
        );
        let now = fp(
            "t",
            "s",
            &[
                ("user", "a"),
                ("assistant", "call"),
                ("tool", "[elided]"),
                ("user", "b"),
            ],
        );
        let note = compare(Some(&before), &now).unwrap();
        assert_eq!(
            note.divergence,
            Some(Divergence::Message {
                index: 2,
                role: "tool".into(),
                change: MessageChange::Changed
            })
        );
        assert_eq!(note.shared_messages, 2);
    }

    #[test]
    fn a_shorter_history_reads_as_a_removal() {
        let before = fp(
            "t",
            "s",
            &[("user", "a"), ("assistant", "b"), ("user", "c")],
        );
        let now = fp("t", "s", &[("user", "a")]);
        assert_eq!(
            compare(Some(&before), &now).unwrap().divergence,
            Some(Divergence::Message {
                index: 1,
                role: "assistant".into(),
                change: MessageChange::Removed
            })
        );
    }

    #[test]
    fn a_big_drop_with_a_changed_prefix_is_our_fault() {
        let note = CacheNote {
            shared_messages: 40,
            total_messages: 90,
            divergence: Some(Divergence::Message {
                index: 40,
                role: "tool".into(),
                change: MessageChange::Changed,
            }),
            gap_ms: Some(2_000),
        };
        assert!(matches!(
            verdict(Some(0.05), Some(0.97), Some(&note), None),
            Verdict::LostAfterOurChange(_)
        ));
    }

    #[test]
    fn a_big_drop_with_an_identical_prefix_is_the_providers() {
        let note = CacheNote {
            shared_messages: 90,
            total_messages: 91,
            divergence: None,
            gap_ms: Some(900_000),
        };
        assert_eq!(
            verdict(Some(0.0), Some(0.99), Some(&note), None),
            Verdict::LostWithSamePrefix {
                gap_ms: Some(900_000)
            }
        );
    }

    #[test]
    fn small_wobbles_and_unknown_splits_say_nothing() {
        let note = CacheNote {
            shared_messages: 5,
            total_messages: 6,
            divergence: None,
            gap_ms: None,
        };
        assert_eq!(
            verdict(Some(0.80), Some(0.97), Some(&note), None),
            Verdict::Fine
        );
        assert_eq!(verdict(None, Some(0.97), Some(&note), None), Verdict::Fine);
        assert_eq!(verdict(Some(0.1), None, Some(&note), None), Verdict::Fine);
        assert_eq!(
            verdict(Some(0.1), Some(0.97), None, Some(3_000_000)),
            Verdict::LostAfterReopen {
                gap_ms: Some(3_000_000)
            },
            "no fingerprint to compare: it says so, with the time gap, instead of staying silent"
        );
        assert_eq!(
            verdict(Some(0.9), Some(0.97), None, Some(3_000_000)),
            Verdict::Fine
        );
    }

    #[test]
    fn the_log_line_says_where_it_broke() {
        let note = compare(
            Some(&fp("t", "s", &[("user", "a"), ("tool", "x")])),
            &fp("t", "s", &[("user", "a"), ("tool", "y")]),
        )
        .unwrap();
        let line = describe(&note);
        assert!(line.contains("message 1 (tool) changed"), "{line}");
    }
}
