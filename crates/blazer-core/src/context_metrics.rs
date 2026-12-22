use crate::{estimate_conversation_tokens, estimate_tokens, SessionEntry};
use serde::{Deserialize, Serialize};

/// The ONE place compaction levels are decided. Surfaces and the agent both
/// call this instead of constructing their own thresholds. Thresholds are
/// constants — no drift between the header, the ladder and the decision.
///
/// Resumen (Auto): 90%. Poda de resultados de herramientas (Micro): 93%, only
/// once the resumen was not enough. Emergencia: 97%, or whenever the provider
/// itself says the request does not fit (see `auto_compaction_fits`). Moved
/// ahead of `DEFAULT_AUTO_COMPACT_THRESHOLD_PCT` so that constant can be
/// defined IN TERMS OF `AUTO_PCT` instead of drifting from it.
pub const AUTO_PCT: f32 = 0.90;
/// Pruning is the SECOND rung, so its threshold sits ABOVE `AUTO_PCT`: we only
/// truncate tool results once a real summary has already been tried and the
/// context is still too big. See [`CompactionLevel`] for why this departs from
/// the DeepSeek "cheapest first" ordering.
pub const MICRO_PCT: f32 = 0.93;
pub const EMERGENCY_PCT: f32 = 0.97;

/// Room the compaction REQUEST needs beyond the summary itself: the
/// `COMPACTION_PROMPT` system message plus the per-entry framing the transcript
/// is rendered with. Deliberately generous — misjudging this low costs a
/// guaranteed-to-overflow round trip at the worst possible moment.
pub const COMPACTION_PROMPT_OVERHEAD_TOKENS: usize = 1_536;

/// Shared auto-compaction threshold for all surfaces. Single source: the SAME
/// number the ladder decides on (`AUTO_PCT`), not a separately maintained
/// constant — the header, `CompactionConfig::trigger_threshold()` and the
/// decision itself must never show three different numbers again.
pub const DEFAULT_AUTO_COMPACT_THRESHOLD_PCT: f32 = AUTO_PCT;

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
            SessionEntry::SkillLoaded { .. }
            | SessionEntry::SkillUnloaded { .. }
            | SessionEntry::Coauthor { .. } => vec![],
            // The wire copy of a turn whose messages are already counted above.
            SessionEntry::TurnStart { .. } | SessionEntry::WireTurn { .. } => vec![],
            SessionEntry::User { content, .. } => vec![("user".to_string(), content.clone())],
            SessionEntry::Assistant { content, .. } => {
                vec![("assistant".to_string(), content.clone())]
            }
            SessionEntry::AgentEvent { event, .. } => {
                vec![("user".to_string(), event.project_for_model())]
            }
            SessionEntry::Compaction { summary, .. } => vec![(
                "user".to_string(),
                crate::compaction::session_summary_message(summary),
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
            | SessionEntry::LlmCallUsage { .. }
            | SessionEntry::ReviewDecision { .. }
            | SessionEntry::SessionMeta { .. }
            | SessionEntry::CompactionLink { .. }
            // A failed turn's card is a sentence for the person; the model
            // never received it and it costs no context.
            | SessionEntry::TurnFailed { .. }
            // The cut, already applied by `apply_rewinds` when the entries
            // came from the file: it carries no words of its own.
            | SessionEntry::Rewind { .. }
            | SessionEntry::CompactionUndo { .. } => vec![],
        })
        .collect()
}

/// The part of a session the model still sees: the last compaction marker
/// (its summary stands in for everything above it) and what follows. The
/// history loader starts here too (`AgentBuilder`), so a measurement that
/// counted from the first line read a 21k-token session as 590k.
fn since_last_compaction(entries: &[SessionEntry]) -> &[SessionEntry] {
    let start = crate::session::last_compaction_index(entries).unwrap_or(0);
    &entries[start..]
}

/// Estimate context usage for a set of session entries, optionally including
/// the next user input that is about to be sent.
pub fn estimate_context_window_tokens(
    entries: &[SessionEntry],
    next_user_input: Option<&str>,
    system_prompt: Option<&str>,
) -> usize {
    let entries = since_last_compaction(entries);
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

/// What the estimator says a request costs, over exactly the scope one prompt
/// token count covers: the system prompt as it will be sent, every message as
/// it will be sent (reasoning included, when the provider gets it back), and
/// the tool schemas when they travel natively rather than inside the prompt.
///
/// One number to set beside the provider's `usage.prompt_tokens` for the same
/// call. The ratio between them is what a model's correction factor is learned
/// from (lote 116); comparing a conversation-only estimate against a whole
/// prompt would learn a factor that is wrong by the weight of the system
/// prompt — which is most of it.
///
/// `None` when the request carries images: a picture is counted in patches by
/// the provider and in nothing at all by this estimator, so a ratio learned
/// there would be about pictures, not about how the model splits text.
pub fn estimate_chat_input_tokens(input: &blazer_common::llm::ChatInput) -> Option<usize> {
    if input
        .messages
        .iter()
        .any(|message| !message.images.is_empty())
    {
        return None;
    }
    Some(estimate_request_tokens(
        &input.system,
        &input.messages,
        input.tools.as_deref(),
    ))
}

/// What a request costs by the estimator, over exactly the scope one prompt
/// token count covers: the system prompt as it will be sent, every message as
/// it will be sent (reasoning included), and the tool schemas when they
/// travel natively rather than inside the prompt.
///
/// The same computation `estimate_chat_input_tokens` does, split out so a
/// caller that has the three parts but not a whole `ChatInput` — a compaction
/// reporting what the NEXT call will read, say — measures the same scope (lote
/// 260: the «after» figure was the summary alone, 2.3k beside a next call that
/// really carried 36.1k). Like its sibling, pictures are not counted: the
/// figure is an estimate, and the surfaces that show it say so.
pub fn estimate_request_tokens(
    system: &str,
    messages: &[blazer_common::llm::ChatMessage],
    tools: Option<&[blazer_common::llm::NativeToolDef]>,
) -> usize {
    let system = estimate_tokens(system);
    let messages: usize = messages
        .iter()
        .map(|message| {
            let reasoning = message
                .reasoning_trace
                .as_ref()
                .map(|trace| estimate_tokens(&serde_json::to_string(trace).unwrap_or_default()))
                .unwrap_or(0);
            4 + estimate_tokens(&message.role) + estimate_tokens(&message.content) + reasoning
        })
        .sum();
    let tools = tools
        .map(|tools| estimate_tokens(&serde_json::to_string(tools).unwrap_or_default()))
        .unwrap_or(0);
    system + messages + tools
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
    let entries = since_last_compaction(entries);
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

/// The 3-layer context-reduction ladder, DECLARED IN THE ORDER IT IS CLIMBED.
///
/// The order is the contract, not the percentages. `Ord` is derived from this
/// declaration (`Auto < Micro < Emergency`) and [`CompactionLadder`] walks it,
/// so reordering these variants reorders the whole system — which is exactly
/// why the ordering tests compare *variants*, not numbers. A test that only
/// asserted `AUTO_PCT == 0.80` would still pass on a build that prunes first.
///
/// WHY the model call (Auto) comes BEFORE the free string surgery (Micro):
/// this deliberately departs from the "capa barata primero" ordering of the
/// DeepSeek harness (§6 of the lessons we took from it),
/// which optimises for *not paying for the model call*. We optimise for
/// FIDELITY instead. `micro_compact_entries` cuts tool results down to 500
/// chars; whatever it throws away, no summariser can ever recover. Pruning is
/// cheap to repeat, but a summary written from mutilated material is
/// irreversible. So: summarise from complete material first, prune only if that
/// was not enough. Do NOT "fix" this back to cheapest-first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompactionLevel {
    /// Auto (90%, `AUTO_PCT`): real LLM summary. FIRST rung — the only layer
    /// that compresses with understanding, so it must see the material whole.
    Auto,
    /// Micro (93%, `MICRO_PCT`): truncate verbose tool results in place. No LLM
    /// call. SECOND rung — it only runs when a summary was not enough.
    Micro,
    /// Emergency (97%, `EMERGENCY_PCT`): no LLM. Discard all but the last N
    /// messages. Always the LAST rung: it is the only layer that cannot fail,
    /// so nothing may run after it and nothing may make it unreachable.
    Emergency,
}

/// Configurable thresholds for the 3-layer ladder.
///
/// INVARIANT: `auto_pct <= micro_pct <= emergency_pct`. The percentages must
/// rise in the ladder's own order (see [`CompactionLevel`]) — they say how far
/// up the ladder we are, they do not decide the order.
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
            // SECOND rung, and deliberately ABOVE auto_pct: pruning is the
            // later, more desperate layer now, not the cheap early one.
            // Pruning here is a reaction to "the summary was not enough",
            // never a routine first move. Same single source as the ladder
            // (`MICRO_PCT`) — no separately maintained number.
            micro_pct: MICRO_PCT,
            // FIRST rung. See `auto_compaction_fits`/`effective_auto_trigger_tokens`,
            // which fire the summariser call EARLIER than this nominal number on
            // small windows where waiting until it would leave no room for the
            // request itself.
            auto_pct: AUTO_PCT,
            // Last rung: leaves headroom for the model's own think + the
            // compaction summary it generates.
            emergency_pct: EMERGENCY_PCT,
            emergency_keep_messages: 10,
            micro_prune_threshold_chars: 1_500,
            micro_prune_target_chars: 500,
            // The largest installed skill body measured 32.4 KB and `skill_read`
            // prepends a file tree, so 40 000 chars carries every one of them
            // whole. It is a ceiling, not an exemption: beyond it a body is cut
            // like any other result, keeping 30 K head + 10 K tail.
            //
            // Re-examined when pruning became the SECOND rung (it was designed
            // in a3c21a6a when pruning ran first, at 75%) and deliberately
            // KEPT. The carve-out was never justified by "pruning is early and
            // cheap": it exists because a `skill_read` body is the contract the
            // model is mid-execution of, and cutting its middle out leaves the
            // model working from rules it no longer has — which is just as true
            // at 85% as at 75%, and harder to notice under load. The real cost
            // (one pinned body is ~10k of the ~30k tokens still free at 85% of
            // a 200k window) is bounded by the two limits above plus the
            // one-live-read-per-contract rule. And the escape hatch survives:
            // by the time this rung runs, Auto has already summarised the body
            // WITH understanding, and neither Auto nor Emergency honours the
            // carve-out — so no skill body is immortal.
            micro_prune_contract_target_chars: 40_000,
            micro_prune_oldest_fraction: 0.5,
        }
    }
}

/// The deepest rung whose threshold `ratio` has crossed, walked in LADDER
/// order.
///
/// This replaced an if/else chain ordered by descending percentage. That chain
/// silently encoded "the cheapest layer has the lowest percentage": with the
/// fidelity-first order (auto 0.80 < micro 0.85) it returned `Auto` for every
/// ratio in 0.80..0.95 and `Micro` became unreachable. Walking the ladder makes
/// the ORDER the thing that decides and the percentages merely say how far up
/// we are, so the two can never disagree again.
fn deepest_rung(ratio: f32, auto: f32, micro: f32, emergency: f32) -> Option<CompactionLevel> {
    let mut reached = None;
    for (pct, level) in [
        (auto, CompactionLevel::Auto),
        (micro, CompactionLevel::Micro),
        (emergency, CompactionLevel::Emergency),
    ] {
        if ratio >= pct {
            reached = Some(level);
        }
    }
    reached
}

/// Determine how far up the ladder the context has climbed, if at all.
/// Note this is the DEEPEST rung reached, not the rung to run next — climbing
/// starts at the bottom. [`CompactionLadder`] is what decides what to run.
pub fn check_compaction_level(
    current_tokens: usize,
    max_tokens: usize,
    thresholds: &CompactionThresholds,
) -> Option<CompactionLevel> {
    if max_tokens == 0 {
        return None;
    }
    let ratio = current_tokens as f32 / max_tokens as f32;
    deepest_rung(
        ratio,
        thresholds.auto_pct,
        thresholds.micro_pct,
        thresholds.emergency_pct,
    )
}

#[cfg(test)]
mod compaction_level_tests {
    use super::*;

    #[test]
    fn compaction_level_none_when_below_auto() {
        let level = check_compaction_level(7_000, 10_000, &CompactionThresholds::default());
        assert_eq!(level, None);
    }

    // 86% used to mean "prune" under the old 80/85/95 numbers. Under the new
    // 90/93/97 thresholds nothing happens there at all: the first rung is the
    // LLM summary, and it waits for 90%.
    #[test]
    fn compaction_level_none_at_86_pct_because_pruning_no_longer_leads() {
        let level = check_compaction_level(8_600, 10_000, &CompactionThresholds::default());
        assert_eq!(level, None);
    }

    #[test]
    fn compaction_level_auto_at_90_pct() {
        let level = check_compaction_level(9_000, 10_000, &CompactionThresholds::default());
        assert_eq!(level, Some(CompactionLevel::Auto));
    }

    #[test]
    fn compaction_level_micro_at_93_pct() {
        let level = check_compaction_level(9_300, 10_000, &CompactionThresholds::default());
        assert_eq!(level, Some(CompactionLevel::Micro));
    }

    #[test]
    fn compaction_level_emergency_at_97_pct() {
        let level = check_compaction_level(9_750, 10_000, &CompactionThresholds::default());
        assert_eq!(level, Some(CompactionLevel::Emergency));
    }

    #[test]
    fn compaction_thresholds_default_values() {
        let t = CompactionThresholds::default();
        assert_eq!(t.auto_pct, 0.90);
        assert_eq!(t.micro_pct, 0.93);
        assert_eq!(t.emergency_pct, 0.97);
    }

    // The ORDER, not the numbers. Whoever "fixes" these back to cheapest-first
    // (prune below compact) fails here even if they keep 0.90/0.93 somewhere.
    #[test]
    fn thresholds_rise_in_ladder_order_summary_before_prune() {
        let t = CompactionThresholds::default();
        assert!(
            t.auto_pct < t.micro_pct,
            "compaction must fire BEFORE pruning: a summary can only be written \
             from material pruning has not eaten yet"
        );
        assert!(
            t.micro_pct < t.emergency_pct,
            "emergency stays the last resort"
        );
    }
}

// ---------------------------------------------------------------------------
// Task 10 — single compaction-level owner
// ---------------------------------------------------------------------------

/// How far up the ladder the context has climbed. This is a MEASUREMENT, not
/// an instruction: climbing always starts at the bottom rung, so a context at
/// 87% reports `Micro` but still gets `Auto` run on it first. Use
/// [`CompactionLadder`] to decide what to actually run.
pub fn compaction_level_for(
    current_tokens: usize,
    window_tokens: usize,
) -> Option<CompactionLevel> {
    if window_tokens == 0 {
        return None;
    }
    let ratio = current_tokens as f32 / window_tokens as f32;
    deepest_rung(ratio, AUTO_PCT, MICRO_PCT, EMERGENCY_PCT)
}

/// Whether an LLM compaction can physically be attempted.
///
/// The summariser sends the transcript it is compacting as ONE user message and
/// still needs room for the summary it writes, so its request is roughly
/// `current + summary_reserve + prompt overhead`. When that does not fit, the
/// call is not "expensive", it is impossible — and firing it anyway burns a
/// round trip, returns an error, and leaves the context exactly as over-full as
/// before. This matters far more now that Auto is the FIRST rung: nothing has
/// pruned the transcript down before it any more.
pub fn auto_compaction_fits(
    current_tokens: usize,
    window_tokens: usize,
    summary_reserve_tokens: usize,
) -> bool {
    if window_tokens == 0 {
        return false;
    }
    current_tokens
        .saturating_add(summary_reserve_tokens)
        .saturating_add(COMPACTION_PROMPT_OVERHEAD_TOKENS)
        <= window_tokens
}

/// The effective Auto trigger, in tokens: the SMALLER of the nominal
/// `AUTO_PCT` threshold and the latest point at which the summariser request
/// could still fit (`window - reserve - overhead`).
///
/// On a big window the nominal number wins and this is a no-op. On a SMALL
/// window, waiting for the nominal 90% could mean the summary request no
/// longer fits by the time we get there — `auto_compaction_fits` would then
/// refuse the call and the ladder would fall straight through to Micro,
/// pruning material a summariser never saw. Firing Auto at this earlier point
/// instead keeps the fidelity-first order intact: summarise first, always.
pub fn effective_auto_trigger_tokens(window_tokens: usize, summary_reserve_tokens: usize) -> usize {
    let nominal = ((window_tokens as f32) * AUTO_PCT).round() as usize;
    let latest_that_fits = window_tokens
        .saturating_sub(summary_reserve_tokens)
        .saturating_sub(COMPACTION_PROMPT_OVERHEAD_TOKENS);
    nominal.min(latest_that_fits)
}

/// Drives ONE context-reduction attempt up the ladder.
///
/// Callers loop: measure, `next_step`, run that rung, measure again, repeat
/// until `None`. Three properties make that loop safe:
///
/// 1. **Order.** The first rung is always `Auto` (summarise from complete
///    material), then `Micro` (prune), then `Emergency`. Never the reverse.
/// 2. **Fall-through is explicit.** A rung is offered only when a FRESH
///    measurement still says the context has climbed that far — so `Micro`
///    runs precisely when compaction ran and was not enough.
/// 3. **It cannot ping-pong.** Each rung is handed out at most once per
///    attempt and only ever upward, so the loop terminates in at most three
///    iterations even if a rung fails or frees nothing. A failed rung counts
///    as spent: a broken summariser is never retried inside the same turn.
#[derive(Debug, Clone)]
pub struct CompactionLadder {
    summary_reserve_tokens: usize,
    last: Option<CompactionLevel>,
    /// Set when this climb follows a provider REFUSAL (`ContextOverflow`), and
    /// holds what the summariser request itself would carry — the part of the
    /// history being replaced, rendered as text, without the system prompt, the
    /// tools or the kept tail. `None` for every other climb.
    refused_summary_tokens: Option<usize>,
}

impl CompactionLadder {
    /// `summary_reserve_tokens` is the caller's real output budget for the
    /// summariser call (`COMPACTION_RESPONSE_MAX_TOKENS` for the TUI,
    /// `compaction_budget(max_output)` for the agent) — passed in rather than
    /// assumed, because assuming the 8k ceiling on a 32k window would skip
    /// compactions that actually fit.
    pub fn new(summary_reserve_tokens: usize) -> Self {
        Self {
            summary_reserve_tokens,
            last: None,
            refused_summary_tokens: None,
        }
    }

    /// The provider has just REFUSED this conversation for size, so its own
    /// measurement is a number somebody else already contradicted. What may
    /// still fit is not the conversation but the SUMMARY REQUEST: it carries
    /// the material being replaced as one text prompt — no system prompt, no
    /// tool list, no kept tail — and is usually a fraction of what was sent.
    ///
    /// `summary_request_tokens` is that request's cost. Until the summary has
    /// answered, the climb stops trusting the measurement (see `next_step`).
    pub fn after_refusal(mut self, summary_request_tokens: usize) -> Self {
        self.refused_summary_tokens = Some(summary_request_tokens);
        self
    }

    /// Report what the summariser rung produced. A summary answers the refusal
    /// — what is still too big is an ordinary measurement question again, and
    /// pruning it now would throw away the summary that just replaced it. No
    /// summary leaves the refusal standing, so the next rung is the prune a
    /// refusal has always got.
    pub fn note_summary_outcome(&mut self, produced: bool) {
        if produced {
            self.refused_summary_tokens = None;
        }
    }

    /// The rung already spent, if any. For tests and for surfaces that report
    /// what they did.
    pub fn last_step(&self) -> Option<CompactionLevel> {
        self.last
    }

    /// One rung of a climb that follows a refusal: summarise once if the
    /// summary request can still fit, prune otherwise (or once the summary has
    /// come back with nothing). Two rungs at most, and the prune is never
    /// skipped because our own count disagrees with the provider's.
    fn next_step_after_refusal(&mut self, window_tokens: usize) -> Option<CompactionLevel> {
        let summary_tokens = self.refused_summary_tokens?;
        if self.last.is_none()
            && auto_compaction_fits(summary_tokens, window_tokens, self.summary_reserve_tokens)
        {
            self.last = Some(CompactionLevel::Auto);
            return Some(CompactionLevel::Auto);
        }
        if self.last == Some(CompactionLevel::Emergency) {
            return None;
        }
        self.last = Some(CompactionLevel::Emergency);
        Some(CompactionLevel::Emergency)
    }

    /// The next rung to run for a fresh measurement, or `None` when this
    /// attempt is done. On a climb started with `after_refusal` the measurement
    /// is not consulted until the summary has answered: `current_tokens` is a
    /// number the provider has already contradicted.
    pub fn next_step(
        &mut self,
        current_tokens: usize,
        window_tokens: usize,
    ) -> Option<CompactionLevel> {
        if window_tokens == 0 {
            return None;
        }
        // A refused conversation is decided by what the summariser request can
        // carry, not by our own count: the provider has already said the count
        // is wrong. See `after_refusal`.
        if self.refused_summary_tokens.is_some() {
            return self.next_step_after_refusal(window_tokens);
        }
        let deepest = compaction_level_for(current_tokens, window_tokens);
        // Below the nominal Auto threshold but already past the point where a
        // summary request could still fit on THIS window (small windows only
        // — see `effective_auto_trigger_tokens`): authorise a rung now,
        // before the nominal 90%/93% bands are reached, rather than let the
        // ladder discover later that Auto no longer fits and have nothing
        // authorised to fall back to.
        let past_early_trigger = current_tokens
            >= effective_auto_trigger_tokens(window_tokens, self.summary_reserve_tokens);
        let deepest = match deepest {
            // Already past the point where Auto could still fit: authorise
            // Micro directly, the free layer, so a tiny window is never left
            // with "Auto offered but impossible" and nothing else allowed.
            None if past_early_trigger
                && !auto_compaction_fits(
                    current_tokens,
                    window_tokens,
                    self.summary_reserve_tokens,
                ) =>
            {
                Some(CompactionLevel::Micro)
            }
            None if past_early_trigger => Some(CompactionLevel::Auto),
            other => other,
        };
        let deepest = deepest?;

        // Emergency is entered DIRECTLY, skipping the rungs below it. Two
        // reasons, and both are about the turn that has to happen next:
        // at >=95% there is no room to send the transcript to a summariser
        // (`auto_compaction_fits` is false by construction on any sane
        // reserve), and pruning first could leave us at 94% — under the window
        // but with no room for the model's ANSWER, which is not a state worth
        // preserving history for. Emergency's job is to make the next turn
        // possible, not to be gentle.
        if deepest == CompactionLevel::Emergency {
            if self.last == Some(CompactionLevel::Emergency) {
                // It is deterministic: running it twice yields the same result.
                return None;
            }
            self.last = Some(CompactionLevel::Emergency);
            return Some(CompactionLevel::Emergency);
        }

        let mut candidate = match self.last {
            None => CompactionLevel::Auto,
            Some(CompactionLevel::Auto) => CompactionLevel::Micro,
            Some(CompactionLevel::Micro) | Some(CompactionLevel::Emergency) => return None,
        };

        // A summariser call that cannot fit is not attempted; we fall through
        // to the free layer instead of burning a round trip on a certain error.
        if candidate == CompactionLevel::Auto
            && !auto_compaction_fits(current_tokens, window_tokens, self.summary_reserve_tokens)
        {
            candidate = CompactionLevel::Micro;
        }

        // Never climb past what the measurement authorises: 82% is the Auto
        // band, and pruning there would be exactly the mistake this reordering
        // exists to remove.
        if candidate > deepest {
            return None;
        }
        self.last = Some(candidate);
        Some(candidate)
    }
}

#[cfg(test)]
mod compaction_level_for_tests {
    use super::*;

    #[test]
    fn below_90_pct_returns_none() {
        assert_eq!(compaction_level_for(8_900, 10_000), None);
    }

    #[test]
    fn at_90_pct_returns_auto() {
        assert_eq!(
            compaction_level_for(9_000, 10_000),
            Some(CompactionLevel::Auto)
        );
    }

    #[test]
    fn at_92_9_pct_still_auto() {
        assert_eq!(
            compaction_level_for(9_290, 10_000),
            Some(CompactionLevel::Auto)
        );
    }

    #[test]
    fn at_93_pct_reaches_micro() {
        assert_eq!(
            compaction_level_for(9_300, 10_000),
            Some(CompactionLevel::Micro)
        );
    }

    #[test]
    fn at_96_9_pct_still_micro() {
        assert_eq!(
            compaction_level_for(9_690, 10_000),
            Some(CompactionLevel::Micro)
        );
    }

    #[test]
    fn at_97_pct_returns_emergency() {
        assert_eq!(
            compaction_level_for(9_700, 10_000),
            Some(CompactionLevel::Emergency)
        );
    }

    #[test]
    fn zero_window_returns_none() {
        assert_eq!(compaction_level_for(5_000, 0), None);
    }

    // The ladder order itself, independent of any percentage. This is the test
    // a "cheapest layer first" revert fails on.
    #[test]
    fn the_ladder_climbs_summary_then_prune_then_emergency() {
        assert!(CompactionLevel::Auto < CompactionLevel::Micro);
        assert!(CompactionLevel::Micro < CompactionLevel::Emergency);
    }

    #[test]
    fn thresholds_rise_with_the_ladder() {
        assert!(AUTO_PCT < MICRO_PCT);
        assert!(MICRO_PCT < EMERGENCY_PCT);
    }
}

#[cfg(test)]
mod effective_auto_trigger_tokens_tests {
    use super::*;

    #[test]
    fn big_window_uses_the_nominal_90_pct() {
        // 200k window, 8k reserve: latest-that-fits is 190_784, well above the
        // nominal 90% (180_000) — the nominal number wins.
        assert_eq!(effective_auto_trigger_tokens(200_000, 8_192), 180_000);
    }

    #[test]
    fn small_window_fires_before_the_nominal_90_pct() {
        // 32_768 window, 8_192 reserve: nominal 90% is 29_491, but the
        // summariser request (current + reserve + 1_536 overhead, the size of
        // the six-section prompt) only fits up to 23_040 — the earlier number
        // wins. The overhead grew from 1_024 on 2026-11-29 with the prompt.
        assert_eq!(effective_auto_trigger_tokens(32_768, 8_192), 23_040);
    }

    #[test]
    fn zero_window_returns_zero() {
        assert_eq!(effective_auto_trigger_tokens(0, 8_192), 0);
    }
}

#[cfg(test)]
mod compaction_ladder_tests {
    use super::*;

    /// A window big enough that `auto_compaction_fits` is never the reason a
    /// rung is skipped — these tests are about ORDER, not arithmetic.
    const WINDOW: usize = 200_000;

    fn ladder() -> CompactionLadder {
        CompactionLadder::new(8_192)
    }

    #[test]
    fn below_90_pct_nothing_runs() {
        assert_eq!(ladder().next_step(150_000, WINDOW), None);
    }

    #[test]
    fn first_rung_is_always_the_llm_summary() {
        // 91% is deep in the "prune" band, and pruning STILL does not go first.
        assert_eq!(
            ladder().next_step(182_000, WINDOW),
            Some(CompactionLevel::Auto),
            "the summariser must see the material before anything truncates it"
        );
    }

    #[test]
    fn pruning_only_follows_a_compaction_that_was_not_enough() {
        let mut ladder = ladder();
        assert_eq!(
            ladder.next_step(187_000, WINDOW),
            Some(CompactionLevel::Auto)
        );
        // Re-measured and still at 93.5%: the summary did not buy enough room.
        assert_eq!(
            ladder.next_step(187_000, WINDOW),
            Some(CompactionLevel::Micro)
        );
    }

    #[test]
    fn a_compaction_that_worked_does_not_prune_afterwards() {
        let mut ladder = ladder();
        assert_eq!(
            ladder.next_step(182_000, WINDOW),
            Some(CompactionLevel::Auto)
        );
        // Re-measured at 60%: nothing else to do, and NOTHING gets truncated.
        assert_eq!(ladder.next_step(120_000, WINDOW), None);
    }

    #[test]
    fn staying_inside_the_auto_band_never_authorises_pruning() {
        let mut ladder = ladder();
        assert_eq!(
            ladder.next_step(182_000, WINDOW),
            Some(CompactionLevel::Auto)
        );
        // Still 91%: over the compaction threshold, under the prune threshold.
        // The old "cheapest first" build would have truncated tool results here.
        assert_eq!(ladder.next_step(182_000, WINDOW), None);
    }

    #[test]
    fn a_single_attempt_terminates_even_when_no_rung_frees_anything() {
        let mut ladder = ladder();
        let mut seen = Vec::new();
        // Worst case: every rung runs and the measurement never moves.
        for _ in 0..10 {
            match ladder.next_step(190_000, WINDOW) {
                Some(level) => seen.push(level),
                None => break,
            }
        }
        assert_eq!(
            seen,
            vec![CompactionLevel::Auto, CompactionLevel::Micro],
            "each rung is spent once and only ever upward — no ping-pong"
        );
    }

    #[test]
    fn a_failed_rung_is_spent_and_never_retried_in_the_same_attempt() {
        let mut ladder = ladder();
        // Caller ran Auto and it errored; the context is unchanged.
        assert_eq!(
            ladder.next_step(187_000, WINDOW),
            Some(CompactionLevel::Auto)
        );
        assert_eq!(
            ladder.next_step(187_000, WINDOW),
            Some(CompactionLevel::Micro),
            "a broken summariser must not be hammered — climb instead"
        );
        assert_eq!(ladder.next_step(187_000, WINDOW), None);
    }

    #[test]
    fn emergency_is_entered_directly_without_a_doomed_summariser_call() {
        assert_eq!(
            ladder().next_step(196_000, WINDOW),
            Some(CompactionLevel::Emergency),
            "at 98% the transcript plus its summary cannot fit — do not try"
        );
    }

    #[test]
    fn emergency_still_fires_after_the_lower_rungs_ran() {
        let mut ladder = ladder();
        assert_eq!(
            ladder.next_step(187_000, WINDOW),
            Some(CompactionLevel::Auto)
        );
        assert_eq!(
            ladder.next_step(187_000, WINDOW),
            Some(CompactionLevel::Micro)
        );
        // Spending the lower rungs must never make the last resort unreachable.
        assert_eq!(
            ladder.next_step(196_000, WINDOW),
            Some(CompactionLevel::Emergency)
        );
    }

    #[test]
    fn emergency_runs_once_and_the_attempt_ends() {
        let mut ladder = ladder();
        assert_eq!(
            ladder.next_step(196_000, WINDOW),
            Some(CompactionLevel::Emergency)
        );
        // Even if the trim was not enough (ten enormous recent entries), the
        // loop stops instead of spinning: emergency is deterministic.
        assert_eq!(ladder.next_step(196_000, WINDOW), None);
    }

    #[test]
    fn a_summariser_call_that_cannot_fit_falls_through_to_pruning() {
        // 32k window, 8k reserve: 28k transcript + 8k summary + 1k prompt is
        // 37k — over the window. Auto is impossible, so the ladder prunes —
        // even though 28k is only 85% of the window, well below the nominal
        // 90/93 bands: on THIS window the fit constraint binds first.
        let mut ladder = CompactionLadder::new(8_192);
        assert_eq!(
            ladder.next_step(28_000, 32_768),
            Some(CompactionLevel::Micro)
        );
    }

    // E2, 2026-12-01: a provider refusal used to skip the summariser and prune,
    // because "the window is full" was passed in as a measurement. What has to
    // fit is the SUMMARY REQUEST, and it is a fraction of what was refused.

    #[test]
    fn a_refusal_summarises_when_the_summary_request_still_fits() {
        // 150k of material the summariser would read, on a 200k window with an
        // 8k reserve: the request fits, so it is worth making.
        let mut ladder = CompactionLadder::new(8_192).after_refusal(150_000);
        assert_eq!(
            ladder.next_step(WINDOW, WINDOW),
            Some(CompactionLevel::Auto),
            "the refusal is answered by a summary, not by a prune"
        );
    }

    #[test]
    fn a_refusal_whose_summary_request_cannot_fit_prunes_at_once() {
        // 196k of material: the summariser would have to read more than the
        // window it is trying to get under, so there is nothing to try.
        let mut ladder = CompactionLadder::new(8_192).after_refusal(196_000);
        assert_eq!(
            ladder.next_step(WINDOW, WINDOW),
            Some(CompactionLevel::Emergency),
            "pruning is what a refusal gets when no summary can fit"
        );
    }

    #[test]
    fn a_summary_that_answered_the_refusal_leaves_the_measurement_in_charge() {
        let mut ladder = CompactionLadder::new(8_192).after_refusal(150_000);
        assert_eq!(
            ladder.next_step(WINDOW, WINDOW),
            Some(CompactionLevel::Auto)
        );
        ladder.note_summary_outcome(true);
        // The summary replaced the material and the history is small again:
        // pruning the summary that was just written would be the worst of both.
        assert_eq!(ladder.next_step(120_000, WINDOW), None);
    }

    #[test]
    fn a_summary_that_produced_nothing_still_prunes_and_then_stops() {
        let mut ladder = CompactionLadder::new(8_192).after_refusal(150_000);
        assert_eq!(
            ladder.next_step(WINDOW, WINDOW),
            Some(CompactionLevel::Auto)
        );
        ladder.note_summary_outcome(false);
        assert_eq!(
            ladder.next_step(WINDOW, WINDOW),
            Some(CompactionLevel::Emergency),
            "a failed summary must not leave a refused conversation unpruned"
        );
        assert_eq!(
            ladder.next_step(WINDOW, WINDOW),
            None,
            "the refusal climb is over: no loop of compactions"
        );
    }

    // Design point 3 (2026-09-28): Auto must fire EARLIER than 90% on small
    // windows where waiting for the nominal threshold would mean the summary
    // request no longer fits. Once past that earlier point, if Auto is
    // already impossible, Micro is authorised immediately rather than
    // leaving the ladder stuck below its nominal bands with nothing allowed.
    #[test]
    fn small_window_prunes_as_soon_as_auto_stops_fitting_even_below_90_pct() {
        let mut ladder = CompactionLadder::new(8_192);
        assert_eq!(
            ladder.next_step(26_500, 32_768),
            Some(CompactionLevel::Micro),
            "81% is below the nominal 90%, but the summariser request already \
             does not fit on this window — waiting only makes it worse"
        );
    }

    #[test]
    fn auto_compaction_fits_accounts_for_the_summary_and_the_prompt() {
        // 200k window at 80%: 160k + 8.192k + 1.024k = 169.2k. Comfortable.
        assert!(auto_compaction_fits(160_000, 200_000, 8_192));
        // Same 80% on a 32k window does not close.
        assert!(!auto_compaction_fits(26_214, 32_768, 8_192));
        // …but it does with the smaller reserve the agent actually uses.
        assert!(auto_compaction_fits(26_214, 32_768, 4_096));
    }

    #[test]
    fn zero_window_offers_no_rung() {
        assert_eq!(ladder().next_step(5_000, 0), None);
        assert!(!auto_compaction_fits(5_000, 0, 8_192));
    }
}

#[cfg(test)]
mod tests {
    use super::{
        compute_context_window_metrics, estimate_context_window_tokens, estimate_request_tokens,
        session_entries_to_context_pairs, DEFAULT_AUTO_COMPACT_THRESHOLD_PCT,
    };
    use crate::SessionEntry;

    /// Lote 260: the «after» figure of a compaction is the whole request the
    /// next call will read — system prompt, messages and native tool schemas
    /// — not the summary alone.
    #[test]
    fn a_request_estimate_counts_system_messages_and_tools_together() {
        let messages = vec![
            blazer_common::llm::ChatMessage::text("user", "hola"),
            blazer_common::llm::ChatMessage::text("assistant", "hola, ¿qué necesitas?"),
        ];
        let system_only = estimate_request_tokens("system prompt", &[], None);
        let with_messages = estimate_request_tokens("system prompt", &messages, None);
        assert!(
            with_messages > system_only,
            "the messages ride beside the system prompt"
        );
        assert_eq!(
            system_only,
            super::estimate_tokens("system prompt"),
            "with nothing else the figure is the system prompt alone"
        );
        // Native tool schemas are paid for in the same window.
        let tools = vec![blazer_common::llm::NativeToolDef {
            name: "bash".into(),
            description: "run a shell command".into(),
            parameters: serde_json::json!({"type": "object"}),
        }];
        let with_tools = estimate_request_tokens("system prompt", &messages, Some(&tools));
        assert!(
            with_tools > with_messages,
            "the tool schemas are part of what the next call reads"
        );
    }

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
                rung: None,
                trigger: None,
                report: None,
                replay_history: None,
            },
            SessionEntry::ToolCall {
                name: "read_file".into(),
                args: serde_json::json!({"path":"README.md"}),
                result: "…".into(),
                ts: "2026-01-01T00:00:04Z".into(),
            },
        ]
    }

    /// A long conversation, a compaction that replaced it, and a short tail.
    /// Shape of the live session `e39f0431` (2026-09-23): ~590k estimated over
    /// the whole file, ~2–16k since the last summary.
    fn compacted_session() -> Vec<SessionEntry> {
        let big = "palabra ".repeat(40_000);
        vec![
            SessionEntry::User {
                content: big.clone(),
                ts: "2026-01-01T00:00:01Z".into(),
                kind: None,
            },
            SessionEntry::ToolCall {
                name: "read_file".into(),
                args: serde_json::json!({"path":"big.rs"}),
                result: big,
                ts: "2026-01-01T00:00:02Z".into(),
            },
            SessionEntry::Compaction {
                summary: "Resumen denso".into(),
                part: 1,
                ts: "2026-01-01T00:00:03Z".into(),
                rung: None,
                trigger: None,
                report: None,
                replay_history: None,
            },
            SessionEntry::User {
                content: "sigue".into(),
                ts: "2026-01-01T00:00:04Z".into(),
                kind: None,
            },
        ]
    }

    // Live bug (2026-09-23): the TUI measured the whole JSONL, including every
    // turn a compaction had already replaced, so a session at ~21k real tokens
    // read as >200% of a 272k window and hit the emergency rung on every Enter.
    // A manual compaction made it WORSE: it appended a summary on top of all of
    // it. The measurement has to start where the model's history starts.
    #[test]
    fn estimate_counts_only_what_follows_the_last_compaction() {
        let entries = compacted_session();
        let since_summary = estimate_context_window_tokens(&entries[2..], None, None);
        assert_eq!(
            estimate_context_window_tokens(&entries, None, None),
            since_summary,
            "turns a compaction replaced must not be counted again"
        );
        assert!(since_summary < 100, "got {since_summary}");
    }

    #[test]
    fn header_metrics_count_only_what_follows_the_last_compaction() {
        let entries = compacted_session();
        let metrics = compute_context_window_metrics(
            &entries,
            272_000,
            None,
            None,
            DEFAULT_AUTO_COMPACT_THRESHOLD_PCT,
            None,
        );
        assert!(
            metrics.estimated_context_tokens < 100,
            "got {}",
            metrics.estimated_context_tokens
        );
        assert_eq!(
            metrics.estimated_tool_tokens, 0,
            "the tool call was compacted away"
        );
        assert_eq!(metrics.percent_of_max, 0);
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
        assert!(pairs[2].1.contains("[Session summary — "));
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

/// Lote 116: one figure, one scope, so it can be set beside the provider's own
/// count and the ratio between the two means something.
#[cfg(test)]
mod prompt_estimate_tests {
    use super::*;

    fn input(system: &str, messages: &[(&str, &str)], tools: bool) -> blazer_common::llm::ChatInput {
        blazer_common::llm::ChatInput {
            system: system.to_string(),
            messages: messages
                .iter()
                .map(|(role, content)| blazer_common::llm::ChatMessage::text(*role, *content))
                .collect(),
            tools: tools.then(|| {
                vec![blazer_common::llm::NativeToolDef::from_tool_type(
                    &blazer_common::tools::ToolType::ReadFile,
                )]
            }),
            ..Default::default()
        }
    }

    #[test]
    fn the_estimate_covers_the_whole_prompt_and_not_only_the_conversation() {
        let system = "palabra ".repeat(1_000);
        let full = estimate_chat_input_tokens(&input(&system, &[("user", "hola")], false)).unwrap();
        let without_system =
            estimate_chat_input_tokens(&input("", &[("user", "hola")], false)).unwrap();
        assert_eq!(
            full - without_system,
            estimate_tokens(&system),
            "the system prompt weighs in the figure, all of it: {full} vs {without_system}"
        );
        // And it is exactly the pieces the wire carries.
        assert_eq!(
            full,
            estimate_tokens(&system) + 4 + estimate_tokens("user") + estimate_tokens("hola")
        );
    }

    #[test]
    fn native_tool_schemas_are_counted_because_the_provider_counts_them() {
        let messages = [("user", "lee el fichero")];
        let without = estimate_chat_input_tokens(&input("se breve", &messages, false)).unwrap();
        let with = estimate_chat_input_tokens(&input("se breve", &messages, true)).unwrap();
        assert!(with > without, "the schemas travel in the request: {with} vs {without}");
    }

    #[test]
    fn a_request_with_a_picture_is_not_comparable_and_says_so() {
        let mut request = input("se breve", &[("user", "mira")], false);
        request.messages[0]
            .images
            .push(blazer_common::llm::ImageAttachment::from_path("photo.png"));
        assert_eq!(estimate_chat_input_tokens(&request), None);
    }
}

#[cfg(test)]
mod encargo_278_numbers {
    //! Encargo 278 B — with numbers, what the header's «ctx est» counts and
    //! what it misses. The header estimates
    //! `estimate_context_window_tokens(entries, None, system_prompt)`: the
    //! system prompt string plus the conversation. The request the model
    //! actually reads is `estimate_request_tokens(system, messages, tools)`:
    //! the same prompt, the same messages, AND the native tool schemas when
    //! the mode carries them on the wire. Mounted side by side, the difference
    //! is exactly the schemas (plus the pair overhead the header adds for the
    //! system role).
    use super::*;
    use crate::SessionEntry;

    #[test]
    fn the_header_estimate_misses_the_native_tool_schemas_by_exactly_their_tokens() {
        // No trailing whitespace: the header's estimator trims the prompt
        // before counting it, and the whole-request one does not.
        let system = "You are Blazer, a coding agent.".repeat(200);
        let messages = vec![
            blazer_common::llm::ChatMessage::text("user", "revisa el parser de la API"),
            blazer_common::llm::ChatMessage::text("assistant", "voy a leer el código"),
        ];
        let tools = vec![
            blazer_common::llm::NativeToolDef {
                name: "read_file".into(),
                description: "Read a file from disk and return its contents".into(),
                parameters: serde_json::json!({"type":"object","properties":{"path":{"type":"string"}}}),
            },
            blazer_common::llm::NativeToolDef {
                name: "bash".into(),
                description: "Run a shell command in the workspace".into(),
                parameters: serde_json::json!({"type":"object","properties":{"command":{"type":"string"}}}),
            },
        ];
        let whole = estimate_request_tokens(&system, &messages, Some(&tools));
        // The same conversation as SessionEntry pairs, the way the header builds it.
        let entries = vec![
            SessionEntry::User {
                content: "revisa el parser de la API".into(),
                ts: "t1".into(),
                kind: None,
            },
            SessionEntry::Assistant {
                content: "voy a leer el código".into(),
                thinking: None,
                ts: "t2".into(),
                input_tokens: None,
                output_tokens: None,
                model: None,
                provider: None,
                kind: None,
            },
        ];
        let header = estimate_context_window_tokens(&entries, None, Some(&system));
        let schema_tokens = estimate_tokens(&serde_json::to_string(&tools).unwrap());
        // Both estimators count a message identically (4 + role + content); the
        // system prompt differs only by the pair overhead the header adds.
        let pair_overhead = 4 + estimate_tokens("system");
        assert_eq!(
            whole,
            header + schema_tokens - pair_overhead,
            "the whole request is the header figure plus the schemas: \
             whole={whole} header={header} schemas={schema_tokens}"
        );
        assert!(schema_tokens > 0, "the schemas weigh something");
        // The missed share, in the terms the person saw: 12k next to 33.3k.
        let missed_pct = (schema_tokens as f64 / whole as f64) * 100.0;
        println!(
            "whole request={whole} tokens, header est={header}, \
             native schemas missed={schema_tokens} ({missed_pct:.1}%)"
        );
    }
}
