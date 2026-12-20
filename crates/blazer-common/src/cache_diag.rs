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
    /// `(section name, hash)` for each section of the system prompt: what the
    /// log names when the head moves, without quoting any content.
    system_sections: Vec<(String, u64)>,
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

/// The sections of a system prompt, as `(name, hash)` pairs.
///
/// A section starts at a Markdown heading or at one of the block openers the
/// prompt is assembled from — the memory block, a server's MCP guide, the
/// TUI's command list, the date line — so a change is attributed to the block
/// that moved and not to whatever heading happens to precede it. Only names
/// and hashes are kept: the log can say which part moved without quoting any
/// of its content.
fn system_sections(system: &str) -> Vec<(String, u64)> {
    let mut sections: Vec<(String, u64)> = Vec::new();
    let mut start = 0usize;
    let mut name = "identity".to_string();
    let mut offset = 0usize;
    for line in system.split_inclusive('\n') {
        if let Some(opener) = section_opener(line) {
            if offset > start {
                sections.push((name, hash_of(&system[start..offset])));
            }
            name = opener;
            start = offset;
        }
        offset += line.len();
    }
    if start < system.len() {
        sections.push((name, hash_of(&system[start..])));
    }
    sections
}

/// The name of the section a line opens, when it opens one.
///
/// Headings name themselves. The blocks the prompt is assembled from that
/// carry no heading of their own are named by what opens them, so a changed
/// memory block says «memory» instead of the heading it happens to follow. A
/// server's guide names the server, which is what somebody debugging a lost
/// cache needs to know. Names are truncated and never carry a section's body.
fn section_opener(line: &str) -> Option<String> {
    let trimmed = line.trim_start();
    // A Markdown heading: `#`..`######` followed by a space or the end.
    let hashes = trimmed.chars().take_while(|c| *c == '#').count();
    if (1..=6).contains(&hashes) {
        let rest = &trimmed[hashes..];
        if rest.is_empty() || rest.starts_with(' ') {
            let title = rest.trim();
            return Some(if title.is_empty() {
                "heading".to_string()
            } else {
                truncate_name(title)
            });
        }
    }
    const OPENERS: &[(&str, &str)] = &[
        ("Instructions from ", "memory: instructions file"),
        ("Memory files are available", "memory: notes index"),
        ("Project memory:", "memory: project"),
        ("Commands the person can type", "tui: command list"),
        ("Órdenes que la persona puede escribir", "tui: command list"),
        ("Current local date:", "runtime: date"),
    ];
    for (opener, name) in OPENERS {
        if trimmed.starts_with(opener) {
            return Some(name.to_string());
        }
    }
    if let Some(rest) = trimmed.strip_prefix("<mcp_instructions server=\"") {
        let server = rest.split('"').next().unwrap_or("?");
        return Some(format!("mcp instructions: {}", truncate_name(server)));
    }
    None
}

fn truncate_name(name: &str) -> String {
    const MAX: usize = 64;
    if name.chars().count() <= MAX {
        name.to_string()
    } else {
        format!("{}…", name.chars().take(MAX - 1).collect::<String>())
    }
}

/// The names of the sections that differ between two prompts: changed, added
/// or removed. Names only, never content.
fn changed_sections(previous: &[(String, u64)], now: &[(String, u64)]) -> Vec<String> {
    let mut changed = Vec::new();
    for (name, hash) in now {
        match previous.iter().find(|(before, _)| before == name) {
            Some((_, before)) if before != hash => changed.push(name.clone()),
            None => changed.push(format!("{name} (added)")),
            _ => {}
        }
    }
    for (name, _) in previous {
        if !now.iter().any(|(after, _)| after == name) {
            changed.push(format!("{name} (removed)"));
        }
    }
    changed
}

impl PromptFingerprint {
    /// `tools` and each message are whatever stable serialization the caller
    /// has (JSON works); only equality between two calls matters.
    pub fn new(tools: &str, system: &str, messages: &[(String, String)]) -> Self {
        Self {
            tools: hash_of(tools),
            system: hash_of(system),
            system_sections: system_sections(system),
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
    System {
        /// The sections of the system prompt that differ from the previous
        /// call's, by name only. Empty in entries written before the sections
        /// existed.
        #[serde(default)]
        sections: Vec<String>,
    },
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
        return Some(note(
            0,
            Some(Divergence::System {
                sections: changed_sections(&previous.system_sections, &now.system_sections),
            }),
        ));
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

/// The system-prompt sections behind the most recent attributable cache loss.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LastCacheLoss {
    pub id: String,
    /// RFC 3339, as stamped in the ledger (UTC).
    pub ts: String,
    /// Section names only, never prompt content.
    pub sections: Vec<String>,
    /// Fresh prompt tokens. The provider's `cache_missed_tokens` wins; when it
    /// is absent, `input_tokens - cached_input_tokens` is only an estimate of
    /// the fresh input, not a provider-reported reread count.
    pub reread_tokens: Option<u64>,
    #[serde(default)]
    pub reread_tokens_estimated: bool,
}

/// Find the latest cache drop caused by an identified system-prompt section,
/// comparing calls only within their own session. Other kinds of cache loss
/// stay in the per-call report: a ratio drop alone does not prove who caused it.
pub fn last_cache_loss(entries: &[crate::ledger::LedgerEntry]) -> Option<LastCacheLoss> {
    let mut ordered: Vec<_> = entries.iter().collect();
    ordered.sort_by(|a, b| {
        let a_ts = chrono::DateTime::parse_from_rfc3339(&a.ts).ok();
        let b_ts = chrono::DateTime::parse_from_rfc3339(&b.ts).ok();
        match (a_ts, b_ts) {
            (Some(a), Some(b)) => a.cmp(&b),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => std::cmp::Ordering::Equal,
        }
    });
    let mut previous_hits: std::collections::HashMap<&str, f64> =
        std::collections::HashMap::new();
    let mut last = None;

    for entry in ordered {
        let session = entry.session_id.as_str();
        let sections = match verdict(
            entry.hit_rate(),
            previous_hits.get(session).copied(),
            entry.cache.as_ref(),
            None,
        ) {
            Verdict::LostAfterOurChange(Divergence::System { sections })
                if !sections.is_empty() =>
            {
                Some(sections)
            }
            _ => None,
        };
        if let Some(sections) = sections {
            let reported = entry
                .cache_diagnostics
                .as_ref()
                .and_then(|d| d.cache_missed_tokens);
            let estimated = entry.cached_input_tokens.map(|cached| {
                entry
                    .input_tokens
                    .saturating_sub(cached.min(entry.input_tokens))
            });
            let reread_tokens = reported.or(estimated);
            last = Some(LastCacheLoss {
                id: entry.id.clone(),
                ts: entry.ts.clone(),
                sections,
                reread_tokens,
                reread_tokens_estimated: reported.is_none() && reread_tokens.is_some(),
            });
        }
        if let Some(hit) = entry.hit_rate() {
            previous_hits.insert(session, hit);
        }
    }
    last
}

/// One line for the log.
pub fn describe(note: &CacheNote) -> String {
    let place = match &note.divergence {
        None => "prefix intact".to_string(),
        Some(Divergence::Tools) => "tool definitions changed".to_string(),
        Some(Divergence::System { sections }) => {
            if sections.is_empty() {
                "system prompt changed".to_string()
            } else {
                format!("system prompt changed (sections: {})", sections.join(", "))
            }
        }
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

    fn ledger_entry(
        id: &str,
        session: &str,
        ts: &str,
        input: u64,
        cached: u64,
        divergence: Option<Divergence>,
        missed: Option<u64>,
    ) -> crate::ledger::LedgerEntry {
        crate::ledger::LedgerEntry {
            user: None,
            id: id.into(),
            ts: ts.into(),
            surface: "tui".into(),
            session_id: session.into(),
            subagent: false,
            parent_session: None,
            provider: "p".into(),
            model: "m".into(),
            modality: crate::ledger::Modality::Llm,
            units: None,
            unit: None,
            endpoint: None,
            input_tokens: input,
            cached_input_tokens: Some(cached),
            cache_write_tokens: None,
            output_tokens: 1,
            latency_ms: None,
            cost_usd: None,
            cost_source: crate::ledger::CostSource::Unknown,
            cache: Some(CacheNote {
                shared_messages: 0,
                total_messages: 1,
                divergence,
                gap_ms: None,
            }),
            cache_diagnostics: missed.map(|missed| ProviderCacheDiagnostics {
                kind: "cache_miss".into(),
                reason: None,
                cache_missed_tokens: Some(missed),
                comparison_reusable_tokens: None,
                cache_write_tokens: None,
            }),
        }
    }

    fn system_loss(
        id: &str,
        session: &str,
        ts: &str,
        cached: u64,
        sections: &[&str],
        missed: Option<u64>,
    ) -> crate::ledger::LedgerEntry {
        ledger_entry(
            id,
            session,
            ts,
            12_000,
            cached,
            Some(Divergence::System {
                sections: sections.iter().map(|section| (*section).into()).collect(),
            }),
            missed,
        )
    }

    #[test]
    fn cost_finds_the_latest_section_loss_and_marks_estimated_tokens() {
        let entries = vec![
            ledger_entry(
                "before",
                "s",
                "2026-12-20T14:00:00Z",
                10_000,
                9_900,
                None,
                None,
            ),
            system_loss(
                "first",
                "s",
                "2026-12-20T14:10:00Z",
                6_000,
                &["memory: project"],
                None,
            ),
            system_loss(
                "latest",
                "s",
                "2026-12-20T14:35:42Z",
                600,
                &["memory: project", "runtime: date"],
                Some(11_400),
            ),
        ];

        let loss = last_cache_loss(&entries).unwrap();
        assert_eq!(loss.id, "latest");
        assert_eq!(
            loss.sections,
            vec!["memory: project".to_string(), "runtime: date".to_string()]
        );
        assert_eq!(loss.reread_tokens, Some(11_400));
        assert!(!loss.reread_tokens_estimated);

        let mut without_diagnostics = entries;
        without_diagnostics[2].cache_diagnostics = None;
        let loss = last_cache_loss(&without_diagnostics).unwrap();
        assert_eq!(loss.reread_tokens, Some(11_400));
        assert!(loss.reread_tokens_estimated);
    }

    #[test]
    fn cost_compares_sessions_independently_and_ignores_normal_growth() {
        let growing = vec![
            ledger_entry(
                "before",
                "s",
                "2026-12-20T14:00:00Z",
                10_000,
                9_900,
                None,
                None,
            ),
            ledger_entry(
                "growth",
                "s",
                "2026-12-20T14:10:00Z",
                20_000,
                9_900,
                None,
                None,
            ),
        ];
        assert_eq!(last_cache_loss(&growing), None);

        let entries = vec![
            ledger_entry(
                "before",
                "s",
                "2026-12-20T14:00:00Z",
                10_000,
                9_900,
                None,
                None,
            ),
            system_loss(
                "other",
                "other-session",
                "2026-12-20T14:10:00Z",
                600,
                &["memory: project"],
                None,
            ),
        ];
        assert_eq!(
            last_cache_loss(&entries),
            None,
            "another session's first call has no baseline of its own"
        );

        let mut with_own_baseline = vec![ledger_entry(
            "other-before",
            "other-session",
            "2026-12-20T14:05:00Z",
            10_000,
            9_900,
            None,
            None,
        )];
        with_own_baseline.extend(entries);
        let loss = last_cache_loss(&with_own_baseline).unwrap();
        assert_eq!(loss.id, "other");
        assert_eq!(last_cache_loss(&with_own_baseline[..1]), None);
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
            Some(Divergence::System {
                sections: vec!["identity".to_string()]
            })
        );
    }

    /// Lote 259: «system prompt changed» used to say nothing about what moved,
    /// and a 97k-token cache was paid again because nobody could tell which
    /// block had changed between two turns. Now the divergence names the
    /// sections that moved — by name only, never by content.
    #[test]
    fn a_changed_system_prompt_names_the_sections_that_moved() {
        let head = "You are Blazer.\n\n## How this host works\n\n- be honest\n\n";
        let memory_a = "Instructions from /home/ana/AGENTS.md (workspace):\n\n- usa jobs=4\n\n";
        let memory_b = "Instructions from /home/ana/AGENTS.md (workspace):\n\n- usa jobs=8\n\n";
        let guide_a = "## MCP server instructions\n\n<mcp_instructions server=\"correo\">\nLee la bandeja.\n</mcp_instructions>\n";
        let guide_b = "## MCP server instructions\n\n<mcp_instructions server=\"correo\">\nLee la bandeja y la papelera.\n</mcp_instructions>\n";
        let dated_a = "## Runtime Context\nCurrent local date: 2026-12-10\n\n## Environment\nOS: linux\n";
        let dated_b = "## Runtime Context\nCurrent local date: 2026-12-11\n\n## Environment\nOS: linux\n";

        let sections_of = |before: &str, now: &str| match compare(
            Some(&fp("t", before, &[])),
            &fp("t", now, &[]),
        )
        .unwrap()
        .divergence
        {
            Some(Divergence::System { sections }) => sections,
            other => panic!("expected a system divergence with sections, got {other:?}"),
        };

        // Only the memory moved.
        assert_eq!(
            sections_of(&format!("{head}{memory_a}{guide_a}"), &format!("{head}{memory_b}{guide_a}")),
            vec!["memory: instructions file".to_string()]
        );
        // Only the connector's guide moved, and the name says which connector.
        assert_eq!(
            sections_of(&format!("{head}{memory_a}{guide_a}"), &format!("{head}{memory_a}{guide_b}")),
            vec!["mcp instructions: correo".to_string()]
        );
        // Only the date moved.
        assert_eq!(
            sections_of(dated_a, dated_b),
            vec!["runtime: date".to_string()]
        );
        // A section that appeared is named as added.
        assert_eq!(
            sections_of(head, &format!("{head}{memory_a}")),
            vec!["memory: instructions file (added)".to_string()]
        );
    }

    /// The names are structural: a secret inside a section must not reach the
    /// log through its section's name.
    #[test]
    fn section_names_never_carry_content() {
        let secret = "hunter2";
        let prompt = format!(
            "You are Blazer.\n\nInstructions from /x/AGENTS.md (workspace):\n\n- la clave es {secret}\n"
        );
        let before = PromptFingerprint::new("t", &prompt, &[]);
        for (name, _) in &before.system_sections {
            assert!(!name.contains(secret), "the name leaks content: {name}");
        }
        let after = PromptFingerprint::new("t", &prompt.replace(secret, "hunter3"), &[]);
        match compare(Some(&before), &after).unwrap().divergence {
            Some(Divergence::System { sections }) => {
                assert_eq!(sections, vec!["memory: instructions file".to_string()]);
                assert!(!sections.iter().any(|name| name.contains("hunter")));
            }
            other => panic!("expected a system divergence, got {other:?}"),
        }
    }

    /// An entry written before the sections existed still reads, and says what
    /// it always said.
    #[test]
    fn an_old_system_divergence_without_sections_still_reads() {
        let parsed: Divergence =
            serde_json::from_str(r#"{"at":"system"}"#).expect("old ledger entries still parse");
        assert_eq!(parsed, Divergence::System {
            sections: Vec::new()
        });
        let note = CacheNote {
            shared_messages: 0,
            total_messages: 5,
            divergence: Some(parsed),
            gap_ms: None,
        };
        assert_eq!(
            describe(&note),
            "system prompt changed; 0/5 messages shared with the previous call"
        );
    }

    #[test]
    fn the_log_line_names_the_sections_that_moved() {
        let note = compare(
            Some(&fp("t", "You are Blazer.\n\n## A\n\nx\n", &[])),
            &fp("t", "You are Blazer.\n\n## A\n\ny\n", &[]),
        )
        .unwrap();
        let line = describe(&note);
        assert!(
            line.contains("system prompt changed (sections: A)"),
            "{line}"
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
