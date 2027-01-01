//! Session Compaction System
//!
//! Automatically compresses conversation history when KV cache approaches
//! capacity limits. Uses a sub-agent to generate ultra-dense summaries that
//! preserve critical context while freeing VRAM.
//!
//! # How it works
//!
//! 1. Monitor token count in conversation (estimated from message lengths)
//! 2. When tokens reach 70% of max capacity, trigger compaction
//!    - But leave margin for: current generation + user's next input
//! 3. Spawn a summarizer sub-agent (same model, volatile session)
//! 4. Replace N oldest messages with 1 dense summary message
//! 5. Save full history to disk (JSONL) as backup
//! 6. Signal UI: "compacting" → "compacted (freed ~X tokens)"
//!
//! # Handling edge cases
//!
//! - If compaction triggers MID-GENERATION: let the model finish its response
//!   first, then compact before processing next user input
//! - If user input pushes over limit: compact FIRST, then process input
//! - Summary gives MORE weight to recent messages (pending work) than old ones

use blazer_common::tx;
use serde::{Deserialize, Serialize};

// =============================================================================
// Configuration
// =============================================================================

/// Configuration for the compaction system.
/// Values should be calibrated based on actual hardware measurements.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CompactionConfig {
    /// Maximum tokens the KV cache can hold (depends on model + VRAM)
    /// This should be measured empirically on the target hardware.
    /// For a 31B Q4 model on 2x P100 (32GB): likely ~8192-16384 tokens
    pub max_context_tokens: usize,

    /// The model's max output tokens. OpenCode reserves `min(20_000, this)` off
    /// the context window for the response, instead of a proportional %.
    pub max_output_tokens: usize,

    /// Reserve this many tokens for the model's next response
    pub generation_reserve_tokens: usize,

    /// Reserve this many tokens for the user's next input
    pub user_input_reserve_tokens: usize,

    /// Number of messages to keep UNCOMPACTED (most recent)
    /// These are never included in the summary
    pub keep_recent_messages: usize,

    /// Target size for the summary (in tokens, approximate)
    pub summary_target_tokens: usize,
}

impl Default for CompactionConfig {
    fn default() -> Self {
        Self {
            // Safety default if the caller forgets context_window_tokens(). The TUI
            // now always passes the model's real window (e.g. 262k), so this is just
            // a sane floor instead of the old tiny 8192 that made compaction fire
            // absurdly early.
            max_context_tokens: 32_768,
            // OpenCode parity: min(20_000, max_output) is reserved for the response.
            max_output_tokens: 4_096,
            // Headroom for the model's think + the compaction summary it generates.
            generation_reserve_tokens: 4096,
            user_input_reserve_tokens: 512,
            keep_recent_messages: 5,
            summary_target_tokens: 300,
        }
    }
}

impl CompactionConfig {
    /// The token count at which compaction should trigger — the SAME number
    /// the agent's own decision (`check_and_trigger_compaction`) and the
    /// header derive from: `crate::context_metrics::AUTO_PCT` of the window.
    /// Single source (design point 3, 2026-09-28): this used to be a
    /// separate OpenCode-style `max_context - min(20_000, max_output)`
    /// formula that disagreed with both the ladder (80/85/95) and the header
    /// (82%) — three different "compacts at X" numbers for the same session.
    pub fn trigger_threshold(&self) -> usize {
        ((self.max_context_tokens as f32) * crate::context_metrics::AUTO_PCT).round() as usize
    }

    /// For 2x Tesla P100 (32GB total) with 31B Q4 model (~17GB)
    /// Remaining for KV cache: ~15GB → with Q4 cache: ~12K tokens
    pub fn tesla_p100_dual() -> Self {
        Self {
            max_context_tokens: 12288,
            max_output_tokens: 1_024,
            generation_reserve_tokens: 1024,
            user_input_reserve_tokens: 512,
            keep_recent_messages: 5,
            summary_target_tokens: 400,
        }
    }
}

// =============================================================================
// Token Estimation
// =============================================================================

/// Rough token estimation.
/// For English/Spanish text: ~4 chars per token (conservative).
/// For code: ~3 chars per token (more symbols).
/// This is a HEURISTIC — actual token count depends on tokenizer.
pub fn estimate_tokens(text: &str) -> usize {
    // Hybrid estimate: average of char-based and word-based
    let char_estimate = text.len() / 4;
    let word_estimate = text.split_whitespace().count() * 4 / 3;
    (char_estimate + word_estimate) / 2
}

/// Estimate total tokens in a conversation.
pub fn estimate_conversation_tokens(messages: &[(String, String)]) -> usize {
    messages
        .iter()
        .map(|(role, content)| {
            // Each message has overhead: role tokens + formatting
            let overhead = 4; // ~4 tokens for role + delimiters
            overhead + estimate_tokens(content) + estimate_tokens(role)
        })
        .sum()
}

/// The authoritative running context size for the compaction decision: the
/// provider's REAL reported prompt-token count when we have it, else the
/// char/word estimate (which undercounts code ~19%). Mirrors OpenCode, whose
/// overflow check runs off `usage.tokens.total`, using the estimate only as a
/// pre-first-response fallback. Pure — unit-tested.
pub fn reconcile_context_estimate(real_prompt_tokens: usize, current_estimate: usize) -> usize {
    if real_prompt_tokens > 0 {
        real_prompt_tokens
    } else {
        current_estimate
    }
}

// =============================================================================
// Compaction Events (for UI signaling)
// =============================================================================

/// Events emitted during compaction for the UI to display.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum CompactionEvent {
    /// Compaction is starting
    Starting {
        messages_to_compact: usize,
        estimated_tokens_before: usize,
    },
    /// Compaction completed successfully
    Completed {
        messages_compacted: usize,
        tokens_before: usize,
        tokens_after: usize,
        tokens_freed: usize,
        /// Number of summary phases (always 3 in current implementation)
        summary_phases: u8,
    },
    /// Compaction failed (should not block the user)
    Failed { reason: String },
}

// =============================================================================
// Session File Management
// =============================================================================

/// Manages the JSONL session files for compaction.
/// When compaction happens:
/// 1. Current session file is "closed" (renamed with _partN suffix)
/// 2. New session file starts with the summary as first message
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SessionFileInfo {
    /// Base path for session files (e.g., /data/matebook/cli/blazer-project/)
    pub base_path: String,
    /// Session ID (UUID)
    pub session_id: String,
    /// Current part number (increments on each compaction)
    pub current_part: u32,
}

impl SessionFileInfo {
    pub fn new(base_path: &str, session_id: &str) -> Self {
        Self {
            base_path: base_path.into(),
            session_id: session_id.into(),
            current_part: 1,
        }
    }

    /// Path to the current active session file
    pub fn current_path(&self) -> String {
        if self.current_part == 1 {
            format!("{}/session_{}.jsonl", self.base_path, self.session_id)
        } else {
            format!(
                "{}/session_{}_part{}.jsonl",
                self.base_path, self.session_id, self.current_part
            )
        }
    }

    /// Path to the full backup (all messages, never compacted)
    pub fn full_backup_path(&self) -> String {
        format!("{}/session_{}_full.jsonl", self.base_path, self.session_id)
    }

    /// Advance to next part (called during compaction)
    pub fn advance_part(&mut self) {
        self.current_part += 1;
    }
}

// =============================================================================
// Compaction Prompt Template
// =============================================================================

/// The instructions of a compaction, sent as the last user message of the
/// request (normal route) or as its system prompt (fallback route).
///
/// Six sections (2026-11-29): `<BRIEF>`, `<REQUIREMENTS>`, `<CURRENT_STATE>`,
/// `<NEXT_STEPS>`, `<FILES>` and `<EVENTS>`. The order is the reading order:
/// what is cut when the budget runs out is the end, so the long lists
/// (`<FILES>`, `<EVENTS>`) go last and the state and the next steps survive a
/// truncation. The parser searches by tag, so an old three-section summary
/// still loads.
///
/// `{summary_budget_tokens}` is substituted per request (`summary_budget`): the
/// model is told where the wall is, because the end of this very output is the
/// section that matters most.
pub const COMPACTION_PROMPT: &str = r#"You are performing a CONTEXT CHECKPOINT. Write the handoff for the assistant that will continue this same conversation with the person. Blazer keeps the person's own messages word for word beside your summary and reloads the todo list and the short loaded skills whole, but the old tool results in the kept turns are condensed to one line each — what those outputs said must come from what you write here. Everything else the next assistant knows about this work comes from your summary too. Losing the thread costs far more than a long summary, so be thorough — but put the detail where it restores what those kept parts cannot.

Output EXACTLY this XML format, in this order:

<COMPACTION>
<BRIEF>
One short paragraph: what the person is trying to get done, in which project (exact repo name and paths), and how far it is. No history here.
</BRIEF>
<REQUIREMENTS>
Everything the person said about HOW the work must be done, in their own words when they said it once: always / never, vetoes ("no, not that"), scope boundaries, preferences, conventions they imposed, and fixed facts that change the answer (versions, names, accounts, ports, environments). One bullet per rule. Write "(none)" when they stated none.
</REQUIREMENTS>
<CURRENT_STATE>
Where things stand, as labelled lines, not prose:
- Working on: what was in flight at this instant, named exactly.
- Done and verified: what is finished and HOW it was proven (test name, command, run).
- Unverified: what is written but not proven, and what would prove it.
- Waiting on the person: questions you asked and they have not answered, approvals still pending, decisions only they can take. Their open requests, quoted verbatim, unanswered.
- Do not redo: what must not be redone or re-investigated.
- Artifacts: branches with their tips, commits by hash, uncommitted changes, files, dumps and screenshots produced and where, processes still running.
</CURRENT_STATE>
<NEXT_STEPS>
What to do next, ordered and concrete enough to start without asking: the file, function or command to touch first. Point at todo items instead of copying them. "(none)" when the work is closed.
</NEXT_STEPS>
<FILES>
The files and directories the next assistant must open to continue, most important first, at most 15. One line each: path — why it matters. Never everything that was read or touched.
</FILES>
<EVENTS>
The work in chronological order, numbered. For each significant step: what was asked or found; the files, functions, types, commands and commits involved (names, paths and hashes exactly); and the outcome — for a bug, the ROOT CAUSE and the fix, for a measurement, the numbers. Every DECISION carries its WHY (the reason changes how the next step is approached: "a re-placement, not an animation"), every correction the person made ("no, not that — …"), every approach tried and dropped (so it is not tried again) and every gotcha found. Recent work in detail; older resolved work shorter but still present.
</EVENTS>
</COMPACTION>

RULES:
- Do not call any tool and do not continue the task: you are writing a report, not working.
- This request is not part of the conversation. Never attribute any of it to the person, never mention a summary, a checkpoint or a compaction, and never answer or perform anything the transcript leaves open — open requests stay pending in CURRENT_STATE, quoted.
- No code, ever: names of files, functions, types, commands and commits only.
- Copy, do not paraphrase: names, IDs, paths, versions, hashes, numbers and the person's words. If you do not know, write "unknown" — never a plausible guess.
- Drop only pleasantries and meta-commentary. Decisions, corrections, abandoned approaches and open items all stay, however long that makes it.
- The budget is {summary_budget_tokens} output tokens. If it runs short, compress the OLDEST EVENTS; never cut REQUIREMENTS, CURRENT_STATE, NEXT_STEPS or FILES, and always close every tag.
- If the transcript already holds a <COMPACTION> block from an earlier checkpoint, this one replaces it: carry forward what is still true, let newer turns win, drop what is settled or stale, never nest one block inside another.
- Do not restate what the kept turns, the todo list or the loaded skills already carry.
- The kept turns beside this summary carry the person's words whole but their old tool results only as one-line stubs: name the key commands that were run (with their essential arguments) and any error still pending, because those outputs will not be there to read.
- Write in the language the person uses, and keep their quoted words in the original.
- Leave skills out: no proposals, none saved or dropped, and never copy a skill's content. Blazer puts the short loaded skills back beside this summary whole and keeps only the name of a long one; when a long one decided how this work is done, name it in one line inside CURRENT_STATE.
"#;

/// Whether `system` is the compaction instructions. They are sent with
/// `{summary_budget_tokens}` already substituted, so they cannot be compared
/// with `COMPACTION_PROMPT` any more (2026-11-29).
pub fn is_compaction_prompt(system: &str) -> bool {
    system.contains("You are performing a CONTEXT CHECKPOINT")
}

/// Output budget for the compaction summary: what `summary_budget` may not
/// exceed, and the whole of what `compaction_budget` gives the ladder.
///
/// Was 16_384. Decided 12k on 2026-11-29 («12k como tope por ahora»),
/// and the prompt now tells the model this number, so the two must agree: a
/// summary cut short loses the END of the output, which is `<EVENTS>` — the
/// state and the next steps come before it precisely so they survive.
pub const COMPACTION_RESPONSE_MAX_TOKENS: u32 = 12_288;

/// What a compaction keeps word for word (design 2026-10-26, «compactación
/// con hilo»): the latest turns, measured in tokens like opencode (2k–15k,
/// a quarter of the window), and the person's own messages like Codex (up to
/// 20k). Scaled down with the window so a small local model still has room.
pub const COMPACTION_TAIL_MAX_TOKENS: usize = 15_000;
pub const COMPACTION_PERSON_MESSAGES_MAX_TOKENS: usize = 20_000;

pub fn compaction_tail_budget(window_tokens: usize) -> usize {
    (window_tokens / 4).clamp(2_000, COMPACTION_TAIL_MAX_TOKENS)
}

pub fn compaction_person_messages_budget(window_tokens: usize) -> usize {
    (window_tokens / 6).clamp(1_000, COMPACTION_PERSON_MESSAGES_MAX_TOKENS)
}

/// The ceiling of a summary: the model's own max output, capped so a summary
/// never needs more than COMPACTION_RESPONSE_MAX_TOKENS. Unknown output → the
/// cap. Used by the ladder, which reserves this much room.
pub fn compaction_budget(model_output_tokens: Option<u32>) -> u32 {
    model_output_tokens
        .unwrap_or(COMPACTION_RESPONSE_MAX_TOKENS)
        .min(COMPACTION_RESPONSE_MAX_TOKENS)
}

/// What the summary of THIS compaction is allowed to write: a quarter of what
/// it replaces, between 4k and the ceiling (2026-11-29).
///
/// One fixed number for every session made the model fill 12k for an 8k
/// session and hold back on a 370k one, which is backwards: the summary is the
/// only thing that survives the part being replaced.
///
/// Honest limit: with a small window (a local 8k model) even the 4k floor does
/// not fit. There the window decides, and `compaction_budget` does not see the
/// window yet — left as it is, noted in the report.
pub fn summary_budget(compacted_tokens: usize, model_output_tokens: Option<u32>) -> u32 {
    let proportional = (compacted_tokens / 4).clamp(4_000, COMPACTION_RESPONSE_MAX_TOKENS as usize)
        as u32;
    proportional.min(compaction_budget(model_output_tokens))
}

// =============================================================================
// Summary Format
// =============================================================================

/// A compaction summary, in the order the prompt asks for it.
///
/// `<BRIEF>`, `<REQUIREMENTS>`, `<CURRENT_STATE>`, `<NEXT_STEPS>`, `<FILES>`,
/// `<EVENTS>`. The last three sections of the prompt (`REQUIREMENTS`,
/// `NEXT_STEPS`, `FILES`) arrived on 2026-11-29 and are `Option`-shaped on the
/// wire: a summary written before them — or by a model that closed none of the
/// tags — deserializes with them empty instead of failing.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CompactionSummary {
    /// What the person is trying to get done, in what project, and how far.
    pub brief: String,

    /// The person's rules: always / never, vetoes, scope, conventions and the
    /// fixed facts that change an answer. Empty for summaries from before
    /// 2026-11-29 or when they stated none.
    #[serde(default)]
    pub requirements: String,

    /// Where things stand: working on, done and how it was proven, unverified,
    /// waiting on the person, what not to redo, artifacts.
    pub current_state: String,

    /// What to do next, ordered. Empty when the work was closed.
    #[serde(default)]
    pub next_steps: String,

    /// The files and directories to open to continue, most important first.
    #[serde(default)]
    pub files: String,

    /// The work in chronological order, with root causes, decisions and why,
    /// corrections, abandoned approaches and gotchas. No code.
    pub events: String,

    /// Reference to original JSONL file for the compacted messages
    pub original_jsonl: String,

    /// How many messages were compacted
    pub messages_compacted: usize,
    /// Estimated tokens in the original messages
    pub original_tokens: usize,
    /// Estimated tokens in this summary
    pub summary_tokens: usize,
    /// Part number (for multi-compaction sessions)
    pub part: u32,
    /// Whether this is a continuation of a previous compaction
    pub is_continuation: bool,
    /// Todo list summary at time of compaction (from TodoList::summary_for_compaction)
    pub todo_snapshot: Option<String>,
}

impl CompactionSummary {
    /// Format as a system message for injection into the conversation.
    /// The model sees this as context after compaction.
    pub fn to_system_message(&self) -> String {
        let mut msg = format!(
            "[Session compacted: {} messages \u{2192} summary. Part {}]\n\n",
            self.messages_compacted, self.part
        );

        // The order the prompt asked for, so the model reads the summary the
        // way it wrote it and the state and the next steps are not buried at
        // the end. An empty section is skipped instead of shown blank: summaries
        // from before 2026-11-29 carry none of the new ones.
        msg.push_str("## Overview\n");
        msg.push_str(&self.brief);
        for (heading, text) in [
            ("## Requirements", &self.requirements),
            ("## Current State", &self.current_state),
            ("## Next Steps", &self.next_steps),
            ("## Files", &self.files),
            ("## Key Events", &self.events),
        ] {
            if text.trim().is_empty() {
                continue;
            }
            msg.push_str("\n\n");
            msg.push_str(heading);
            msg.push('\n');
            msg.push_str(text);
        }

        if let Some(ref todos) = self.todo_snapshot {
            msg.push_str("\n\n## Active Todo List\n");
            msg.push_str(todos);
        }

        msg.push_str(&format!(
            "\n\n[Full conversation history: {}]",
            self.original_jsonl
        ));

        msg
    }

    /// Compact display for the UI compaction marker.
    /// Returns a CompactionMarker with collapsed/expanded views.
    pub fn ui_marker(&self) -> CompactionMarker {
        let collapsed_text = format!(
            "Session compacted: {} messages, ~{} tokens freed (part {})",
            self.messages_compacted,
            self.original_tokens.saturating_sub(self.summary_tokens),
            self.part,
        );

        CompactionMarker {
            collapsed_text,
            phase1_brief: self.brief.clone(),
            phase2_events: self.events.clone(),
            phase3_current: self.current_state.clone(),
            tokens_before: self.original_tokens,
            tokens_after: self.summary_tokens,
            original_jsonl: self.original_jsonl.clone(),
            part: self.part,
        }
    }

    /// Marker for the UI to show "this is a continuation"
    pub fn continuation_banner(&self) -> String {
        format!(
            "This session continues from a previous one. \
            {} earlier messages compacted (part {}).",
            self.messages_compacted, self.part
        )
    }
}

// =============================================================================
// Compaction Marker (for UI)
// =============================================================================

/// What the UI shows at the compaction point.
/// Expandable: click to see the 3 phases.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CompactionMarker {
    /// Short one-line summary for the collapsed view
    pub collapsed_text: String,
    /// The 3 phases for the expanded view
    pub phase1_brief: String,
    pub phase2_events: String,
    pub phase3_current: String,
    /// Tokens before compaction (original messages)
    pub tokens_before: usize,
    /// Tokens after compaction (summary size)
    pub tokens_after: usize,
    /// Link to original JSONL
    pub original_jsonl: String,
    /// Part number
    pub part: u32,
}

// =============================================================================
// Compaction Output Parser
// =============================================================================

/// Parse the model's XML output into a CompactionSummary.
///
/// The model is expected to produce output matching the COMPACTION_PROMPT template:
/// ```xml
/// <COMPACTION>
///   <BRIEF>...</BRIEF>
///   <EVENTS>...</EVENTS>
///   <CURRENT_STATE>...</CURRENT_STATE>
/// </COMPACTION>
/// ```
pub fn parse_compaction_output(
    xml: &str,
    messages_compacted: usize,
    original_tokens: usize,
    part: u32,
    original_jsonl: &str,
    todo_snapshot: Option<String>,
) -> Result<CompactionSummary, String> {
    // Tolerant parsing: local models (e.g. Qwen) don't always wrap their summary in
    // the exact <BRIEF>/<EVENTS>/<CURRENT_STATE> tags. Rather than fail the whole
    // compaction — which produced a repeating "Missing opening tag <BRIEF>" error and
    // degraded the chat — fall back to using the whole (think-stripped) text as the
    // brief, and treat the structured sections as optional.
    let brief = extract_tag_opt(xml, "BRIEF")
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| fallback_brief(xml));
    let events = extract_tag_opt(xml, "EVENTS").unwrap_or_default();
    let current_state = extract_tag_opt(xml, "CURRENT_STATE")
        .unwrap_or_default()
        .replace("{jsonl_path}", original_jsonl);
    // Optional (2026-11-29): a summary from the old three-section format has no
    // such tags, and one cut off by the output budget stops before reaching
    // them. Either way the compaction goes ahead with what it got.
    let requirements = extract_tag_opt(xml, "REQUIREMENTS").unwrap_or_default();
    let next_steps = extract_tag_opt(xml, "NEXT_STEPS").unwrap_or_default();
    let files = extract_tag_opt(xml, "FILES").unwrap_or_default();

    let summary_tokens = estimate_tokens(&brief)
        + estimate_tokens(&requirements)
        + estimate_tokens(&events)
        + estimate_tokens(&current_state)
        + estimate_tokens(&next_steps)
        + estimate_tokens(&files);

    Ok(CompactionSummary {
        brief,
        requirements,
        current_state,
        next_steps,
        files,
        events,
        original_jsonl: original_jsonl.to_string(),
        messages_compacted,
        original_tokens,
        summary_tokens,
        part,
        is_continuation: part > 1,
        todo_snapshot,
    })
}

/// Like `extract_tag` but returns `None` instead of erroring when the tag is
/// absent or malformed. Used for tolerant compaction parsing.
fn extract_tag_opt(xml: &str, tag: &str) -> Option<String> {
    extract_tag(xml, tag).ok()
}

/// Whole-text fallback for when the model didn't wrap its summary in `<BRIEF>`.
/// Strips a leftover `<COMPACTION>` envelope and clamps the length (char-safe) so a
/// runaway response can't bloat the carried-over summary.
fn fallback_brief(xml: &str) -> String {
    let mut text = xml.to_string();
    for tag in [
        "<COMPACTION>",
        "</COMPACTION>",
        "<compaction>",
        "</compaction>",
    ] {
        text = text.replace(tag, "");
    }
    let text = text.trim();
    const MAX_BRIEF_CHARS: usize = 4000;
    if text.len() <= MAX_BRIEF_CHARS {
        return text.to_string();
    }
    let mut end = MAX_BRIEF_CHARS;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &text[..end])
}

/// Extract text content between matching XML tags (case-insensitive).
/// Returns trimmed content or an error if the tag is not found.
fn extract_tag(xml: &str, tag: &str) -> Result<String, String> {
    // Search in lowercase so models generating <brief> or <BRIEF> both work.
    // Byte positions are identical for ASCII tags.
    let xml_lower = xml.to_lowercase();
    let open = format!("<{}>", tag.to_lowercase());
    let close = format!("</{}>", tag.to_lowercase());

    let start = xml_lower
        .find(&open)
        .ok_or_else(|| format!("Missing opening tag <{}>", tag))?;
    let end = xml_lower
        .find(&close)
        .ok_or_else(|| format!("Missing closing tag </{}>", tag))?;

    let content_start = start + open.len();
    if content_start > end {
        return Err(format!(
            "Malformed XML: closing tag <{}> appears before opening tag content",
            tag
        ));
    }

    // `content_start`/`end` are byte offsets into `xml_lower`. The tags are ASCII,
    // but `to_lowercase()` can still change the byte length of the CONTENT before
    // the closing tag (e.g. 'İ' U+0130 → "i̇", +1 byte), so those offsets may not
    // align to `xml` — a raw slice could land mid-char and panic during compaction.
    // Prefer the original-case slice when offsets line up; else use the
    // boundary-safe lowercased slice.
    let content = match xml.get(content_start..end) {
        Some(s) => s,
        None => &xml_lower[content_start..end],
    };
    Ok(content.trim().to_string())
}

// =============================================================================
// Multi-level Compaction Functions
// =============================================================================

/// Prune verbose tool outputs from the oldest fraction of session entries.
/// Shrink one oversized tool result, keeping both ends.
///
/// Two things were wrong with cutting at `&result[..n]`.
///
/// It sliced by BYTE at a count of CHARS, so any result whose prefix carried a
/// multi-byte character across that offset panicked — Spanish, a box-drawing
/// table, an emoji in a log line. Reproduced against `"€".repeat(1000)`: byte
/// 500 lands inside the character, and the slice takes the process down.
///
/// And it kept only the head. The end of a tool result is where the useful
/// part usually is — the exit status, the totals, the conclusion after the
/// listing — so a head-only cut reliably discarded the answer and kept the
/// preamble. A quarter of the budget is reserved for the tail.
fn prune_tool_result(result: &str, target_chars: usize) -> String {
    let total = result.chars().count();
    if total <= target_chars {
        return result.to_string();
    }
    let tail_chars = target_chars / 4;
    let head_chars = target_chars.saturating_sub(tail_chars);
    let head: String = result.chars().take(head_chars).collect();
    let tail: String = result
        .chars()
        .skip(total.saturating_sub(tail_chars))
        .collect();
    let omitted = total.saturating_sub(head_chars + tail_chars);
    format!("{head}\n[…{omitted} chars omitted by micro-compact…]\n{tail}")
}

/// Tool results the agent is GOVERNED BY, not merely informed by.
///
/// The bug: `skill_read` returns the procedure the model is mid-execution of,
/// and micro-compaction treated it like a `web_search` dump — 40 000 chars cut
/// to 500 (375 head + 125 tail). For `diagram-design` that deleted the
/// connector rules the skill itself calls "non-negotiable", the pre-output
/// checklist and the whole design system; the model kept drawing, unaware, with
/// rules it no longer had. Measured: 67 of 67 installed skills clear the
/// 1 500-char threshold (median body 8.1 KB, max 32.4 KB), so this fired on
/// every skill, not on an outlier.
///
/// The line is NOT "anything useful". It is: the value of this result outlives
/// the turn that fetched it, AND nothing in the loop will make the model fetch
/// it again. A skill is read once at the start of a task and applied over the
/// turns that follow — which is precisely what puts it in the oldest half this
/// pass prunes.
///
/// Deliberately OUT, so the carve-out does not drift into "everything":
/// - `read_file` — the largest source of bytes in a coding session, and
///   deterministically re-fetchable from a path the model still has in `args`.
///   Exempting it would turn micro-compaction into a no-op.
/// - `plan_read` / `todo_read` — mutable and re-read constantly, so the current
///   copy already sits in the protected recent half. Preserving an old one is
///   worse than dropping it: it resurrects a plan `plan_write` has superseded.
/// - `memory_read` — its value is normally consumed by the turn that asked for
///   it, and the memory index in the system prompt still names the file.
fn is_governing_tool_result(tool_name: &str) -> bool {
    matches!(
        blazer_common::tools::ToolType::from_name(tool_name),
        Some(blazer_common::tools::ToolType::SkillRead)
    )
}

/// Indices of the governing tool results that are still LIVE: for each distinct
/// (tool, arguments) pair, only the most recent one.
///
/// Without this the carve-out just moves the failure — an agent that read three
/// skills, or re-read one five times, would pin >100 KB of history that nothing
/// can reclaim. An earlier read of the same skill is byte-identical redundancy,
/// so it goes back to the ordinary budget; two DIFFERENT skills are two
/// different contracts and both survive.
fn live_governing_indices(entries: &[crate::SessionEntry]) -> std::collections::HashSet<usize> {
    let mut seen = std::collections::HashSet::new();
    let mut live = std::collections::HashSet::new();
    for (i, entry) in entries.iter().enumerate().rev() {
        if let crate::SessionEntry::ToolCall { name, args, .. } = entry {
            if is_governing_tool_result(name) && seen.insert(format!("{name}\u{0}{args}")) {
                live.insert(i);
            }
        }
    }
    live
}

pub fn micro_compact_entries(
    entries: &[crate::SessionEntry],
    thresholds: &crate::context_metrics::CompactionThresholds,
) -> Vec<crate::SessionEntry> {
    let cutoff = ((entries.len() as f32) * thresholds.micro_prune_oldest_fraction).floor() as usize;
    let live_contracts = live_governing_indices(entries);
    entries
        .iter()
        .enumerate()
        .map(|(i, entry)| {
            if i >= cutoff {
                return entry.clone();
            }
            match entry {
                crate::SessionEntry::ToolCall {
                    name,
                    args,
                    result,
                    ts,
                } => {
                    // A contract gets a far larger budget, not an exemption:
                    // a runaway body must still have a ceiling. Auto (LLM
                    // summary) and Emergency do not honour this, so nothing is
                    // immortal — and Auto has already run by the time this
                    // rung does (see `CompactionLevel`), so the body has had
                    // its one chance to be preserved with understanding.
                    let target = if live_contracts.contains(&i) {
                        thresholds.micro_prune_contract_target_chars
                    } else {
                        thresholds.micro_prune_target_chars
                    };
                    if result.chars().count() > thresholds.micro_prune_threshold_chars {
                        let truncated = prune_tool_result(result, target);
                        crate::SessionEntry::ToolCall {
                            name: name.clone(),
                            args: args.clone(),
                            result: truncated,
                            ts: ts.clone(),
                        }
                    } else {
                        entry.clone()
                    }
                }
                _ => entry.clone(),
            }
        })
        .collect()
}

// ---------------------------------------------------------------------------
// The same two layers, over the AGENT's model-facing history
// ---------------------------------------------------------------------------
//
// `micro_compact_entries` / `emergency_compact_entries` work on persisted
// `SessionEntry`s, which is what the TUI holds. The agent's model-facing state
// is a `Vec<ChatMessage>` rebuilt by `AgentBuilder`, where a tool outcome is a
// user message whose content is one or more `[Tool: name]\n<body>` sections
// (`Agent::record_tool_outcome` concatenates a whole iteration's outcomes into
// ONE message). So the agent needs its own walk over that shape — the POLICY
// stays shared: same thresholds, same `prune_tool_result`, same
// `is_governing_tool_result` carve-out.

/// The header `record_tool_outcome` writes in front of every tool outcome.
const HISTORY_TOOL_HEADER: &str = "[Tool: ";

/// Split a tool-results history message into `(header_line, body)` sections.
/// Empty when the message is not a tool-results block, so ordinary user and
/// assistant turns are left completely alone.
pub(crate) fn history_tool_sections(content: &str) -> Vec<(&str, &str)> {
    let mut starts = Vec::new();
    for (index, _) in content.match_indices(HISTORY_TOOL_HEADER) {
        // Only at a line start: a `[Tool: ` quoted INSIDE a tool result (an
        // agent reading this very file, say) must not be mistaken for a header.
        if index == 0 || content.as_bytes()[index - 1] == b'\n' {
            starts.push(index);
        }
    }
    let mut sections = Vec::new();
    for (position, start) in starts.iter().enumerate() {
        let end = starts.get(position + 1).copied().unwrap_or(content.len());
        let section = &content[*start..end];
        match section.split_once('\n') {
            Some((header, body)) => sections.push((header, body)),
            // A header with no body yet — nothing to prune.
            None => sections.push((section, "")),
        }
    }
    sections
}

/// The tool name inside a `[Tool: name]` header line.
fn history_tool_name(header: &str) -> Option<&str> {
    header
        .strip_prefix(HISTORY_TOOL_HEADER)
        .and_then(|rest| rest.split_once(']'))
        .map(|(name, _)| name.trim())
}

/// Indices (message, section) of the governing tool results that are still
/// LIVE in this history: for each distinct (tool, first line of the body)
/// pair, only the most recent one.
///
/// The agent's history does not keep the tool ARGUMENTS (only name + result),
/// so the identity here is (name, first line of the body) — for `skill_read`
/// that first line names the skill, which is the discriminator that matters.
/// Shared by micro-compaction and the kept-tail condensing, so the carve-out
/// cannot drift between the two.
fn live_governing_sections(
    history: &[blazer_common::llm::ChatMessage],
) -> std::collections::HashSet<(usize, usize)> {
    let mut seen = std::collections::HashSet::new();
    let mut live = std::collections::HashSet::new();
    for (message_index, message) in history.iter().enumerate().rev() {
        for (section_index, (header, body)) in history_tool_sections(&message.content)
            .into_iter()
            .enumerate()
            .rev()
        {
            let Some(name) = history_tool_name(header) else {
                continue;
            };
            if !is_governing_tool_result(name) {
                continue;
            }
            let identity = format!("{name}\u{0}{}", body.lines().next().unwrap_or_default());
            if seen.insert(identity) {
                live.insert((message_index, section_index));
            }
        }
    }
    live
}

/// Micro-compact the agent's model-facing history: truncate oversized tool
/// results in the oldest `micro_prune_oldest_fraction` of messages.
///
/// This is the SECOND rung of the ladder (see `CompactionLevel`), so it only
/// ever runs after a real summary was attempted and was not enough.
pub fn micro_compact_history(
    history: &[blazer_common::llm::ChatMessage],
    thresholds: &crate::context_metrics::CompactionThresholds,
) -> Vec<blazer_common::llm::ChatMessage> {
    let cutoff = ((history.len() as f32) * thresholds.micro_prune_oldest_fraction).floor() as usize;

    // Live contracts, same rule as `live_governing_indices`: only the most
    // recent read of a given contract keeps the large budget.
    let live = live_governing_sections(history);

    history
        .iter()
        .enumerate()
        .map(|(message_index, message)| {
            if message_index >= cutoff {
                return message.clone();
            }
            let sections = history_tool_sections(&message.content);
            if sections.is_empty() {
                return message.clone();
            }
            let mut rebuilt = String::with_capacity(message.content.len());
            let mut changed = false;
            for (section_index, (header, body)) in sections.into_iter().enumerate() {
                rebuilt.push_str(header);
                rebuilt.push('\n');
                if body.chars().count() > thresholds.micro_prune_threshold_chars {
                    let target = if live.contains(&(message_index, section_index)) {
                        thresholds.micro_prune_contract_target_chars
                    } else {
                        thresholds.micro_prune_target_chars
                    };
                    let pruned = prune_tool_result(body, target);
                    changed |= pruned != body;
                    rebuilt.push_str(&pruned);
                } else {
                    rebuilt.push_str(body);
                }
            }
            if !changed {
                return message.clone();
            }
            let mut trimmed = message.clone();
            trimmed.content = rebuilt;
            trimmed
        })
        .collect()
}

/// Describe what `micro_compact_history` just changed, for the compaction
/// report (design point 6: "qué herramientas se podaron y cuántos caracteres").
/// Walks both histories section-by-section (same shape, `micro_compact_history`
/// never adds or removes messages) and sums the per-tool-name char delta.
pub fn describe_micro_prune(
    before: &[blazer_common::llm::ChatMessage],
    after: &[blazer_common::llm::ChatMessage],
) -> String {
    let mut by_tool: std::collections::BTreeMap<String, (usize, usize)> =
        std::collections::BTreeMap::new(); // name -> (sections trimmed, chars removed)
    for (before_msg, after_msg) in before.iter().zip(after.iter()) {
        if before_msg.content == after_msg.content {
            continue;
        }
        let before_sections = history_tool_sections(&before_msg.content);
        let after_sections = history_tool_sections(&after_msg.content);
        for ((before_header, before_body), (_, after_body)) in
            before_sections.iter().zip(after_sections.iter())
        {
            if before_body == after_body {
                continue;
            }
            let name = history_tool_name(before_header).unwrap_or("?").to_string();
            let removed = before_body
                .chars()
                .count()
                .saturating_sub(after_body.chars().count());
            let entry = by_tool.entry(name).or_insert((0, 0));
            entry.0 += 1;
            entry.1 += removed;
        }
    }
    if by_tool.is_empty() {
        return blazer_common::lang::pick(
            "no change (nothing was over the prune threshold)",
            "sin cambios (nada superaba el umbral de poda)",
        )
        .to_string();
    }
    let total_chars: usize = by_tool.values().map(|(_, chars)| chars).sum();
    let total_sections: usize = by_tool.values().map(|(sections, _)| sections).sum();
    let per_tool = by_tool
        .iter()
        .map(|(name, (sections, chars))| {
            tx!(
                "{name} ({sections}×, -{chars} chars)",
                "{name} ({sections}×, -{chars} caracteres)"
            )
        })
        .collect::<Vec<_>>()
        .join(", ");
    tx!(
        "{total_sections} tool results pruned, {total_chars} characters removed: {per_tool}",
        "{total_sections} resultados de herramienta podados, {total_chars} caracteres eliminados: {per_tool}"
    )
}

// ---------------------------------------------------------------------------
// The kept tail of a summary compaction (lote 256)
// ---------------------------------------------------------------------------
//
// `force_compaction` keeps a recent tail beside the summary, measured in
// tokens (`compaction_tail_start`). On 2026-12-20 that tail came back whole:
// in a session of 3 person messages and a long tool loop it carried ~14.3k
// estimated tokens, ~13.5k of them tool results — the summary already tells
// what was done, so the outputs were paid for twice. The rule now: the
// person's messages stay word for word, the last exchange stays whole only
// while it is still in flight, and every other tool result becomes one line.

/// Below this a tool result is already one brief line: stubbing it would cost
/// more than it saves, so it is left alone.
pub const TAIL_RESULT_STUB_MIN_CHARS: usize = 280;

/// What `condense_kept_tail` did, for the compaction report and the notice.
#[derive(Clone, Debug, Default)]
pub struct CondensedTail {
    /// The tail to keep beside the summary.
    pub messages: Vec<blazer_common::llm::ChatMessage>,
    /// Tool results replaced by a one-line stub.
    pub stubbed_results: usize,
    /// Characters those stubs removed.
    pub chars_removed: usize,
    /// Whether the last exchange was kept whole (still in flight).
    pub kept_last_exchange_whole: bool,
}

/// The content before the first `[Tool: ` header: not part of any section,
/// so a rebuild that only walks sections must put it back itself.
fn history_tool_preamble(content: &str) -> &str {
    for (index, _) in content.match_indices(HISTORY_TOOL_HEADER) {
        if index == 0 || content.as_bytes()[index - 1] == b'\n' {
            return &content[..index];
        }
    }
    content
}

/// Whether a tool result reads as a failure, for the one-line stub: the
/// canonical `Error: ` prefix, a non-zero `[exit code N]` head, or an error
/// word on the first line. A heuristic — the summary carries the real detail.
fn result_reads_as_failed(body: &str) -> bool {
    if body.starts_with("Error: ") {
        return true;
    }
    let first = body.lines().next().unwrap_or_default().trim();
    if let Some(code) = first.strip_prefix("[exit code ") {
        return code
            .trim_end_matches(']')
            .trim()
            .parse::<i64>()
            .map(|code| code != 0)
            .unwrap_or(true);
    }
    first.to_ascii_lowercase().contains("error")
}

/// The one line an old tool result becomes in the kept tail: how big the
/// output was and whether it failed. The header line above it still names
/// the tool, and the summary above the tail tells what it did.
fn tail_result_stub(body: &str) -> String {
    let outcome = if result_reads_as_failed(body) {
        "failed"
    } else {
        "ok"
    };
    format!(
        "[result condensed at compaction: {} chars, {outcome} — what it did is in the summary above]",
        body.chars().count()
    )
}

/// The rule for the tail a compaction keeps beside the summary (lote 256):
///
/// - The person's messages stay word for word, all of them.
/// - The last exchange — from the last person message to the end — stays
///   whole only while it is still in flight (`in_progress`); a tail with no
///   person message is one exchange that began before the tail window.
/// - Every other tool result over `TAIL_RESULT_STUB_MIN_CHARS` becomes one
///   line (size, ok/failed), because the summary already tells what was done.
///   The goal of the call is not lost: the assistant message that made it,
///   with its arguments, stays whole right before the stubbed result, so the
///   pair still reads tool + goal + outcome.
/// - Live governing results (a `skill_read` being applied) keep their body,
///   the same carve-out micro-compaction has.
/// - Nothing is dropped and no id is touched, so no native `tool_call` is
///   left without its `tool_result` nor the reverse — a provider refuses
///   that request outright. Assistant prose and calls stay as they are: the
///   call is the minimum coherent unit next to its one-line result.
pub fn condense_kept_tail(
    tail: &[blazer_common::llm::ChatMessage],
    in_progress: bool,
) -> CondensedTail {
    let mut condensed = CondensedTail {
        messages: Vec::with_capacity(tail.len()),
        ..Default::default()
    };
    if tail.is_empty() {
        return condensed;
    }
    let last_person = tail
        .iter()
        .rposition(crate::agent::is_person_message);
    let keep_whole_from = if in_progress {
        last_person.unwrap_or(0)
    } else {
        tail.len()
    };
    condensed.kept_last_exchange_whole = in_progress;
    let live = live_governing_sections(tail);
    // Native call id -> tool name, to name a stubbed native result whose
    // text lost its `[Tool: name]` header.
    let mut call_names: std::collections::HashMap<&str, &str> = std::collections::HashMap::new();
    for message in tail {
        for call in message.tool_calls.iter().flatten() {
            call_names.insert(call.id.as_str(), call.name.as_str());
        }
    }
    for (index, message) in tail.iter().enumerate() {
        if index >= keep_whole_from || crate::agent::is_person_message(message) {
            condensed.messages.push(message.clone());
            continue;
        }
        let sections = history_tool_sections(&message.content);
        if sections.is_empty() {
            // A native result whose text lost its header: stub the whole
            // body, keep the id so the pair stays whole. Anything else —
            // assistant prose and calls, injected notes — stays as it is.
            if message.role == "tool" && message.content.chars().count() > TAIL_RESULT_STUB_MIN_CHARS
            {
                let name = message
                    .tool_call_id
                    .as_deref()
                    .and_then(|id| call_names.get(id))
                    .copied()
                    .unwrap_or("tool");
                if !is_governing_tool_result(name) {
                    let stub = tail_result_stub(&message.content);
                    condensed.stubbed_results += 1;
                    condensed.chars_removed += message
                        .content
                        .chars()
                        .count()
                        .saturating_sub(stub.chars().count());
                    let mut stubbed = message.clone();
                    stubbed.content = format!("[Tool: {name}]\n{stub}");
                    condensed.messages.push(stubbed);
                    continue;
                }
            }
            condensed.messages.push(message.clone());
            continue;
        }
        let mut rebuilt = String::with_capacity(message.content.len());
        rebuilt.push_str(history_tool_preamble(&message.content));
        let mut changed = false;
        for (section_index, (header, body)) in sections.iter().enumerate() {
            rebuilt.push_str(header);
            rebuilt.push('\n');
            if body.chars().count() > TAIL_RESULT_STUB_MIN_CHARS
                && !live.contains(&(index, section_index))
            {
                let stub = tail_result_stub(body);
                condensed.stubbed_results += 1;
                condensed.chars_removed +=
                    body.chars().count().saturating_sub(stub.chars().count());
                changed = true;
                rebuilt.push_str(&stub);
            } else {
                rebuilt.push_str(body);
            }
        }
        if !changed {
            condensed.messages.push(message.clone());
            continue;
        }
        let mut stubbed = message.clone();
        stubbed.content = rebuilt;
        condensed.messages.push(stubbed);
    }
    condensed
}

/// Emergency compact the agent's model-facing history: keep only the most
/// recent N messages behind a header saying what happened.
///
/// LAST rung and the only one that cannot fail — no model call, no parsing, no
/// network. The full history stays on disk in the session JSONL either way.
///
/// Keeping the N most recent messages WHOLE only helps while none of them is
/// bigger than the window. On 2026-11-13 the 107 MB tool result was among the
/// kept ones, so 18 → 11 messages freed 0.1 M tokens out of 16.3 M and threw
/// away the context that was still worth having. So the rung also applies the
/// hard ceiling of one result: what weighs gets cut, the rest stays.
pub fn emergency_compact_history(
    history: &[blazer_common::llm::ChatMessage],
    thresholds: &crate::context_metrics::CompactionThresholds,
) -> Vec<blazer_common::llm::ChatMessage> {
    let keep = thresholds.emergency_keep_messages.min(history.len());
    let discarded = history.len().saturating_sub(keep);
    if discarded == 0 {
        return history.to_vec();
    }
    let mut result = vec![blazer_common::llm::ChatMessage::text(
        "user",
        format!(
            "[emergency compaction: {} messages discarded, keeping the {} most recent. \
             Full history is preserved on disk in the session JSONL file.]",
            discarded, keep
        ),
    )];
    let mut kept = history[history.len() - keep..].to_vec();
    crate::tools::result_cap::cut_messages(&mut kept);
    result.extend_from_slice(&kept);
    result
}

/// Emergency compact: keep only the most recent N session entries + a header.
pub fn emergency_compact_entries(
    entries: &[crate::SessionEntry],
    thresholds: &crate::context_metrics::CompactionThresholds,
) -> Vec<crate::SessionEntry> {
    let keep = thresholds.emergency_keep_messages.min(entries.len());
    let discarded = entries.len().saturating_sub(keep);
    let header = crate::SessionEntry::User {
        content: format!(
            "[emergency compaction: {} messages discarded, keeping the {} most recent. \
             Full history is preserved on disk in the session JSONL file.]",
            discarded, keep
        ),
        ts: chrono::Utc::now().to_rfc3339(),
        kind: None,
    };
    let mut result = vec![header];
    for entry in &entries[entries.len() - keep..] {
        let mut entry = entry.clone();
        cut_entry_text(&mut entry);
        result.push(entry);
    }
    result
}

/// Apply the hard ceiling of one tool result to whatever text an entry carries
/// — see [`emergency_compact_history`] for why the rung does this.
fn cut_entry_text(entry: &mut crate::SessionEntry) {
    fn cut(text: &mut String) {
        if text.len() > crate::tools::result_cap::MAX_RESULT_BYTES {
            *text = crate::tools::result_cap::cut_result(text, None).into_owned();
        }
    }
    match entry {
        crate::SessionEntry::User { content, .. } => cut(content),
        crate::SessionEntry::Assistant { content, .. } => cut(content),
        crate::SessionEntry::ToolCall { result, .. } => cut(result),
        crate::SessionEntry::WireTurn { messages, .. } => {
            crate::tools::result_cap::cut_messages(messages)
        }
        _ => {}
    }
}

/// How a compaction summary reaches the model, live and on reload alike (one
/// text, or the cached prefix breaks between the two).
///
/// The bare "[Session summary]" label left it one message among many. On
/// 2026-10-26 MiMo, with this summary in front of it, took a skill from
/// September in the skills list for work done "in this conversation",
/// invented its details, and then quoted a summary that did not exist. The
/// header says what the summary is, and what it is not.
pub fn session_summary_message(summary: &str) -> String {
    format!(
        "[Session summary — what happened earlier in THIS conversation, condensed. It is the \
         only record of that work: what is not in it did not happen in this session. Skills, \
         memories and plans listed elsewhere may come from other sessions; do not attribute \
         them to this one. Asked what this summary says, quote it from here.]\n{summary}"
    )
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod trigger_threshold_tests {
    use super::*;

    #[test]
    fn small_window_triggers_at_90_pct() {
        let config = CompactionConfig {
            max_context_tokens: 16_000,
            max_output_tokens: 128_000,
            ..Default::default()
        };
        assert_eq!(config.trigger_threshold(), 14_400);
    }

    #[test]
    fn big_window_triggers_at_90_pct() {
        let config = CompactionConfig {
            max_context_tokens: 1_000_000,
            max_output_tokens: 128_000,
            ..Default::default()
        };
        assert_eq!(config.trigger_threshold(), 900_000);
    }

    #[test]
    fn default_config_has_sane_trigger() {
        let config = CompactionConfig::default();
        assert_eq!(config.trigger_threshold(), 29_491); // round(32_768 * 0.90)
    }

    #[test]
    fn trigger_threshold_matches_the_single_source_auto_pct() {
        let config = CompactionConfig {
            max_context_tokens: 200_000,
            ..Default::default()
        };
        let expected = ((config.max_context_tokens as f32) * crate::context_metrics::AUTO_PCT)
            .round() as usize;
        assert_eq!(config.trigger_threshold(), expected);
    }
}

#[cfg(test)]
mod compaction_budget_tests {
    use super::*;

    #[test]
    fn big_model_output_capped_at_compression_budget() {
        assert_eq!(
            compaction_budget(Some(131_072)),
            COMPACTION_RESPONSE_MAX_TOKENS
        );
    }

    #[test]
    fn small_model_output_respected() {
        assert_eq!(compaction_budget(Some(4096)), 4096);
    }

    #[test]
    fn unknown_output_defaults_to_cap() {
        assert_eq!(compaction_budget(None), COMPACTION_RESPONSE_MAX_TOKENS);
    }

    // The summary budget follows what it replaces (2026-11-29): a quarter of
    // the compacted tokens, with a floor so a short session still gets a usable
    // handoff and a ceiling so a huge one does not write a book.
    #[test]
    fn a_summary_budget_is_a_quarter_of_what_it_replaces_between_floor_and_cap() {
        assert_eq!(summary_budget(8_000, None), 4_000, "the floor");
        assert_eq!(summary_budget(20_000, None), 5_000);
        assert_eq!(
            summary_budget(370_000, None),
            COMPACTION_RESPONSE_MAX_TOKENS,
            "the cap"
        );
        assert_eq!(
            summary_budget(370_000, Some(8_000)),
            8_000,
            "a model that cannot write more than 8k is not asked for 12k"
        );
        assert!(
            summary_budget(40_000, None) >= summary_budget(30_000, None),
            "more to replace never means less to write"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The prompt is the whole product of a compaction: whatever it does not ask
    // for is not in the summary, and the next assistant starts from zero on it.
    // Six sections (2026-11-29): the three of always plus the person's rules,
    // what to do first, and which files to open.
    #[test]
    fn the_prompt_asks_for_six_sections_and_its_budget() {
        for tag in [
            "<BRIEF>",
            "<REQUIREMENTS>",
            "<CURRENT_STATE>",
            "<NEXT_STEPS>",
            "<FILES>",
            "<EVENTS>",
        ] {
            assert!(
                COMPACTION_PROMPT.contains(tag),
                "the prompt never asks for {tag}"
            );
        }
        assert!(
            COMPACTION_PROMPT.contains("{summary_budget_tokens}"),
            "the model is told which budget to fill"
        );
        assert_eq!(COMPACTION_RESPONSE_MAX_TOKENS, 12_288);
    }

    // A summary written before the three new sections existed — or by a model
    // that closed none of them — still has to load. They are optional (2026-11-29).
    #[test]
    fn a_summary_from_the_old_format_still_loads() {
        let xml = "<COMPACTION>\n<BRIEF>Puerto 8080.</BRIEF>\n\
                   <EVENTS>1. Se arregló el relay.</EVENTS>\n\
                   <CURRENT_STATE>Falta probar.</CURRENT_STATE>\n</COMPACTION>";
        let summary = parse_compaction_output(xml, 10, 2_000, 1, "s.jsonl", None).unwrap();
        assert_eq!(summary.brief, "Puerto 8080.");
        assert!(summary.requirements.is_empty());
        assert!(summary.next_steps.is_empty());
        assert!(summary.files.is_empty());
    }

    #[test]
    fn the_three_new_sections_are_read_as_their_own_fields() {
        let xml = r#"<COMPACTION>
<BRIEF>Cerrar el lote 5.</BRIEF>
<REQUIREMENTS>
- Never push to main.
- Answer in Spanish.
</REQUIREMENTS>
<CURRENT_STATE>Rama fix/compaction-prompt.</CURRENT_STATE>
<NEXT_STEPS>
1. Run the core suite.
</NEXT_STEPS>
<FILES>
crates/blazer-core/src/compaction.rs — the prompt.
</FILES>
<EVENTS>1. Se reescribió el prompt.</EVENTS>
</COMPACTION>"#;
        let summary = parse_compaction_output(xml, 10, 2_000, 1, "s.jsonl", None).unwrap();
        assert!(summary.requirements.contains("Never push to main"));
        assert!(summary.next_steps.contains("Run the core suite"));
        assert!(summary.files.contains("compaction.rs"));
        assert_eq!(summary.brief, "Cerrar el lote 5.");
        assert!(summary.events.contains("Se reescribió"));
        // The budget counts what the summary actually carries, new sections
        // included: they are paid for in the context window like the rest.
        assert!(summary.summary_tokens >= summary_tokens_of("Never push to main"));
    }

    fn summary_tokens_of(text: &str) -> usize {
        estimate_tokens(text)
    }

    // A model that runs out of tokens stops mid-sentence, and the closing tags
    // never arrive. The compaction still happens: the brief it managed to write
    // is kept and the sections it never reached are empty, instead of the whole
    // summary being thrown away.
    #[test]
    fn a_summary_cut_right_after_the_brief_keeps_going() {
        let xml = "<COMPACTION>\n<BRIEF>Se quedó a medias y el modelo se quedó sin tokens";
        let summary = parse_compaction_output(xml, 10, 2_000, 1, "s.jsonl", None).unwrap();
        assert!(summary.brief.contains("se quedó sin tokens"), "{}", summary.brief);
        assert!(summary.events.is_empty());
        assert!(summary.current_state.is_empty());
        assert!(summary.requirements.is_empty());
        assert!(summary.next_steps.is_empty());
        assert!(summary.files.is_empty());
    }

    #[test]
    fn what_the_next_assistant_reads_follows_the_prompt_order() {
        let summary = CompactionSummary {
            brief: "Overview text".into(),
            requirements: "Never push.".into(),
            current_state: "Current work".into(),
            next_steps: "Run the suite.".into(),
            files: "compaction.rs — the prompt.".into(),
            events: "Event details".into(),
            original_jsonl: "s.jsonl".into(),
            messages_compacted: 1,
            original_tokens: 1,
            summary_tokens: 1,
            part: 1,
            is_continuation: false,
            todo_snapshot: None,
        };
        let msg = summary.to_system_message();
        let mut at = 0;
        for heading in [
            "## Overview",
            "## Requirements",
            "## Current State",
            "## Next Steps",
            "## Files",
            "## Key Events",
        ] {
            let found = msg[at..]
                .find(heading)
                .unwrap_or_else(|| panic!("{heading} missing or out of order:\n{msg}"));
            at += found;
        }
    }

    // Bug: extract_tag found the tag span on `xml.to_lowercase()` but sliced the
    // ORIGINAL `xml` with those offsets. The tags are ASCII, but to_lowercase() can
    // change the byte length of the CONTENT ('İ' U+0130 → "i̇"), so with multi-byte
    // content the raw slice landed mid-char and panicked during compaction.
    #[test]
    fn extract_tag_no_panic_when_lowercase_changes_byte_length() {
        let xml = "İ<brief>áéíóú resumen</brief>";
        let got = extract_tag(xml, "brief");
        assert!(got.is_ok(), "should not panic/err: {got:?}");
        assert!(got.unwrap().contains('á'));
    }

    #[test]
    fn extract_tag_common_case_extracts_original_content() {
        let xml = "<brief>Hola Mundo</brief>";
        assert_eq!(extract_tag(xml, "brief").unwrap(), "Hola Mundo");
    }

    #[test]
    fn test_estimate_tokens() {
        // Empty string
        assert_eq!(estimate_tokens(""), 0);

        // Simple text
        let tokens = estimate_tokens("hello world foo bar");
        assert!(tokens > 0);
    }

    #[test]
    fn reconcile_prefers_real_count_over_undercounting_estimate() {
        assert_eq!(reconcile_context_estimate(167_591, 135_400), 167_591);
    }

    #[test]
    fn reconcile_falls_back_to_estimate_before_first_real_count() {
        assert_eq!(reconcile_context_estimate(0, 135_400), 135_400);
    }

    #[test]
    fn test_trigger_threshold() {
        // Single source (design point 3): threshold = AUTO_PCT (90%) of the
        // window, the SAME number the agent's own ladder decides on.
        let config = CompactionConfig::default();
        assert_eq!(config.trigger_threshold(), 29_491); // round(32_768 * 0.90)
    }

    #[test]
    fn trigger_threshold_does_not_depend_on_max_output() {
        // max_output used to change the threshold (OpenCode-style reserve).
        // It no longer does — only the window and AUTO_PCT matter, so this
        // number never disagrees with the ladder or the header again.
        let config = CompactionConfig {
            max_context_tokens: 262_144,
            max_output_tokens: 32_768,
            ..CompactionConfig::default()
        };
        assert_eq!(config.trigger_threshold(), 235_930); // round(262_144 * 0.90)
    }

    #[test]
    fn test_extract_tag_basic() {
        let xml = "<BRIEF>Hello world</BRIEF>";
        assert_eq!(extract_tag(xml, "BRIEF").unwrap(), "Hello world");
    }

    #[test]
    fn test_extract_tag_with_whitespace() {
        let xml = "<EVENTS>\n  Some events here\n  More events\n</EVENTS>";
        let result = extract_tag(xml, "EVENTS").unwrap();
        assert_eq!(result, "Some events here\n  More events");
    }

    #[test]
    fn test_extract_tag_missing_open() {
        let xml = "no tags here";
        let result = extract_tag(xml, "BRIEF");
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("Missing opening tag"));
    }

    #[test]
    fn test_extract_tag_missing_close() {
        let xml = "<BRIEF>content but no close";
        let result = extract_tag(xml, "BRIEF");
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("Missing closing tag"));
    }

    #[test]
    fn test_parse_compaction_output_full() {
        let xml = r#"
<COMPACTION>
<BRIEF>
User asked to implement auth. I added JWT middleware and user endpoints.
</BRIEF>
<EVENTS>
1. Created auth/middleware.rs with verify_token().
2. Added user model in models/user.rs.
3. Fixed token refresh bug in auth/token.rs::refresh().
</EVENTS>
<CURRENT_STATE>
Was working on rate limiting tests. See todo list for remaining items.
For full conversation: {jsonl_path}
</CURRENT_STATE>
</COMPACTION>
"#;

        let summary = parse_compaction_output(
            xml,
            42,
            5000,
            2,
            "session_abc_part1.jsonl",
            Some("- [x] Add auth\n- [ ] Add rate limiting tests".into()),
        )
        .unwrap();

        assert_eq!(summary.messages_compacted, 42);
        assert_eq!(summary.original_tokens, 5000);
        assert_eq!(summary.part, 2);
        assert!(summary.is_continuation);
        assert_eq!(summary.original_jsonl, "session_abc_part1.jsonl");
        assert!(summary.brief.contains("JWT middleware"));
        assert!(summary.events.contains("verify_token()"));
        // {jsonl_path} should be replaced
        assert!(summary.current_state.contains("session_abc_part1.jsonl"));
        assert!(!summary.current_state.contains("{jsonl_path}"));
        assert!(summary.todo_snapshot.is_some());
        assert!(summary.summary_tokens > 0);
    }

    #[test]
    fn test_parse_compaction_output_part1_not_continuation() {
        let xml = r#"
<COMPACTION>
<BRIEF>Brief overview.</BRIEF>
<EVENTS>Event 1. Event 2.</EVENTS>
<CURRENT_STATE>Working on X.</CURRENT_STATE>
</COMPACTION>
"#;

        let summary = parse_compaction_output(xml, 10, 2000, 1, "session_xyz.jsonl", None).unwrap();

        assert_eq!(summary.part, 1);
        assert!(!summary.is_continuation);
        assert!(summary.todo_snapshot.is_none());
    }

    #[test]
    fn test_parse_compaction_output_bad_xml() {
        // Tolerant parsing: free-form text (no <BRIEF>) is accepted and used as the
        // brief rather than failing the whole compaction.
        let xml = "This is not XML at all";
        let summary = parse_compaction_output(xml, 10, 2000, 1, "test.jsonl", None)
            .expect("tolerant parser should accept free-form text");
        assert_eq!(summary.brief, "This is not XML at all");
    }

    #[test]
    fn test_to_system_message_format() {
        let summary = CompactionSummary {
            requirements: String::new(),
            next_steps: String::new(),
            files: String::new(),
            brief: "Overview text".into(),
            events: "Event details".into(),
            current_state: "Current work".into(),
            original_jsonl: "session_test.jsonl".into(),
            messages_compacted: 20,
            original_tokens: 3000,
            summary_tokens: 200,
            part: 1,
            is_continuation: false,
            todo_snapshot: Some("- [ ] Finish tests".into()),
        };

        let msg = summary.to_system_message();
        assert!(msg.contains("[Session compacted: 20 messages"));
        assert!(msg.contains("Part 1]"));
        assert!(msg.contains("## Overview\nOverview text"));
        assert!(msg.contains("## Key Events\nEvent details"));
        assert!(msg.contains("## Current State\nCurrent work"));
        assert!(msg.contains("## Active Todo List\n- [ ] Finish tests"));
        assert!(msg.contains("[Full conversation history: session_test.jsonl]"));
    }

    #[test]
    fn test_to_system_message_no_todos() {
        let summary = CompactionSummary {
            requirements: String::new(),
            next_steps: String::new(),
            files: String::new(),
            brief: "Brief".into(),
            events: "Events".into(),
            current_state: "State".into(),
            original_jsonl: "test.jsonl".into(),
            messages_compacted: 5,
            original_tokens: 1000,
            summary_tokens: 100,
            part: 1,
            is_continuation: false,
            todo_snapshot: None,
        };

        let msg = summary.to_system_message();
        assert!(!msg.contains("Active Todo List"));
    }

    #[test]
    fn test_ui_marker_generation() {
        let summary = CompactionSummary {
            requirements: String::new(),
            next_steps: String::new(),
            files: String::new(),
            brief: "Brief overview".into(),
            events: "Detailed events".into(),
            current_state: "Current state info".into(),
            original_jsonl: "session_abc.jsonl".into(),
            messages_compacted: 30,
            original_tokens: 4000,
            summary_tokens: 300,
            part: 2,
            is_continuation: true,
            todo_snapshot: None,
        };

        let marker = summary.ui_marker();
        assert!(marker.collapsed_text.contains("30 messages"));
        assert!(marker.collapsed_text.contains("3700 tokens freed"));
        assert!(marker.collapsed_text.contains("part 2"));
        assert_eq!(marker.phase1_brief, "Brief overview");
        assert_eq!(marker.phase2_events, "Detailed events");
        assert_eq!(marker.phase3_current, "Current state info");
        assert_eq!(marker.tokens_before, 4000);
        assert_eq!(marker.tokens_after, 300);
        assert_eq!(marker.original_jsonl, "session_abc.jsonl");
        assert_eq!(marker.part, 2);
    }

    #[test]
    fn test_continuation_banner() {
        let summary = CompactionSummary {
            requirements: String::new(),
            next_steps: String::new(),
            files: String::new(),
            brief: "Brief".into(),
            events: "Events".into(),
            current_state: "State".into(),
            original_jsonl: "test.jsonl".into(),
            messages_compacted: 15,
            original_tokens: 2000,
            summary_tokens: 150,
            part: 3,
            is_continuation: true,
            todo_snapshot: None,
        };

        let banner = summary.continuation_banner();
        assert!(banner.contains("15 earlier messages compacted"));
        assert!(banner.contains("part 3"));
    }

    #[test]
    fn test_compaction_event_completed_has_summary_phases() {
        let event = CompactionEvent::Completed {
            messages_compacted: 20,
            tokens_before: 5000,
            tokens_after: 500,
            tokens_freed: 4500,
            summary_phases: 3,
        };

        if let CompactionEvent::Completed { summary_phases, .. } = event {
            assert_eq!(summary_phases, 3);
        } else {
            panic!("Expected Completed variant");
        }
    }

    #[test]
    fn test_session_file_info() {
        let mut info = SessionFileInfo::new("/data/sessions", "abc123");
        assert_eq!(info.current_path(), "/data/sessions/session_abc123.jsonl");
        assert_eq!(
            info.full_backup_path(),
            "/data/sessions/session_abc123_full.jsonl"
        );

        info.advance_part();
        assert_eq!(info.current_part, 2);
        assert_eq!(
            info.current_path(),
            "/data/sessions/session_abc123_part2.jsonl"
        );
    }
}

#[cfg(test)]
mod multinivel_tests {
    use super::*;
    use crate::context_metrics::CompactionThresholds;

    fn make_tool_entry(result: &str) -> crate::SessionEntry {
        crate::SessionEntry::ToolCall {
            name: "bash".into(),
            args: serde_json::json!({"command": "ls"}),
            result: result.to_string(),
            ts: "2026-01-01T00:00:00Z".into(),
        }
    }

    fn make_named_tool_entry(
        name: &str,
        args: serde_json::Value,
        result: &str,
    ) -> crate::SessionEntry {
        crate::SessionEntry::ToolCall {
            name: name.into(),
            args,
            result: result.to_string(),
            ts: "2026-01-01T00:00:00Z".into(),
        }
    }

    fn make_user_entry(content: &str) -> crate::SessionEntry {
        crate::SessionEntry::User {
            content: content.to_string(),
            ts: "2026-01-01T00:00:00Z".into(),
            kind: None,
        }
    }

    /// Reproduced against `"€".repeat(1000)`: the old cut sliced by byte at a
    /// count of chars, so byte 500 landed inside a character and the process
    /// went down. Any Spanish output, box-drawing table or emoji in a log line
    /// could do it.
    #[test]
    fn a_multibyte_tool_result_is_pruned_and_not_a_panic() {
        // Over the 1_500-CHAR threshold. Under the old code this was 6_000
        // bytes, tripped the same threshold read as bytes, and panicked.
        let result = "€".repeat(2_000);
        let entries = vec![make_tool_entry(&result), make_tool_entry(&result)];
        let compacted = micro_compact_entries(&entries, &CompactionThresholds::default());
        let crate::SessionEntry::ToolCall { result: pruned, .. } = &compacted[0] else {
            panic!("expected a ToolCall");
        };
        assert!(pruned.chars().count() < 2_000, "it must actually shrink");
        assert!(pruned.contains("omitted by micro-compact"));
    }

    /// The end of a tool result is where the answer usually is — the exit
    /// status, the totals, the conclusion after the listing. A head-only cut
    /// kept the preamble and threw away the point.
    #[test]
    fn pruning_keeps_the_end_where_the_answer_lives() {
        let result = format!("{}\nEXIT CODE 0 — 42 matches", "ruido ".repeat(1_000));
        let entries = vec![make_tool_entry(&result), make_tool_entry(&result)];
        let compacted = micro_compact_entries(&entries, &CompactionThresholds::default());
        let crate::SessionEntry::ToolCall { result: pruned, .. } = &compacted[0] else {
            panic!("expected a ToolCall");
        };
        assert!(
            pruned.contains("EXIT CODE 0 — 42 matches"),
            "the tail carried the conclusion: {pruned}"
        );
    }

    #[test]
    fn micro_compact_prunes_long_tool_outputs_in_oldest_half() {
        let long_result = "x".repeat(2_000);
        let entries = vec![
            make_tool_entry(&long_result),
            make_tool_entry(&long_result),
            make_tool_entry(&long_result),
            make_tool_entry(&long_result),
        ];
        let thresholds = CompactionThresholds::default();
        let compacted = micro_compact_entries(&entries, &thresholds);

        if let crate::SessionEntry::ToolCall { result, .. } = &compacted[0] {
            assert!(result.len() <= 560);
        } else {
            panic!("Expected ToolCall");
        }
        if let crate::SessionEntry::ToolCall { result, .. } = &compacted[2] {
            assert_eq!(result.len(), 2_000);
        } else {
            panic!("Expected ToolCall");
        }
    }

    #[test]
    fn micro_compact_leaves_short_outputs_alone() {
        let short_result = "y".repeat(100);
        let entries = vec![make_tool_entry(&short_result)];
        let thresholds = CompactionThresholds::default();
        let compacted = micro_compact_entries(&entries, &thresholds);
        if let crate::SessionEntry::ToolCall { result, .. } = &compacted[0] {
            assert_eq!(result.len(), 100);
        }
    }

    /// A `skill_read` result is the contract the model is executing, not a
    /// `web_search` dump. Micro-compaction cut a 40 000-char body down to 500
    /// (375 head + 125 tail) — for `diagram-design` that deleted the connector
    /// rules the skill itself calls "non-negotiable", the pre-output checklist
    /// and the whole design system, and the model kept drawing, unaware.
    /// Measured: 67 of 67 installed skills clear the 1 500-char threshold
    /// (median body 8.1 KB), so this fired on every skill, not an outlier.
    #[test]
    fn a_skill_body_is_not_pruned_like_a_search_dump() {
        let body = format!(
            "# diagram-design\n{}\nCONNECTOR RULES: non-negotiable\n{}\nend",
            "prose ".repeat(2_000),
            "more ".repeat(2_000),
        );
        let entries = vec![
            make_named_tool_entry(
                "skill_read",
                serde_json::json!({"name": "diagram-design"}),
                &body,
            ),
            make_tool_entry("recent"),
        ];
        let compacted = micro_compact_entries(&entries, &CompactionThresholds::default());
        let crate::SessionEntry::ToolCall { result: kept, .. } = &compacted[0] else {
            panic!("expected a ToolCall");
        };
        assert_eq!(kept, &body, "the contract must survive whole");
        assert!(!kept.contains("omitted by micro-compact"));
    }

    /// The carve-out is keyed on the tool, not on size: the pass still has to
    /// shed the noise it exists to shed.
    #[test]
    fn a_search_dump_is_still_pruned_hard_next_to_a_skill() {
        let dump = "hit ".repeat(2_000);
        let entries = vec![
            make_named_tool_entry("web_search", serde_json::json!({"query": "rust"}), &dump),
            make_named_tool_entry(
                "read_file",
                serde_json::json!({"path": "src/lib.rs"}),
                &dump,
            ),
            make_tool_entry("recent"),
            make_tool_entry("recent"),
        ];
        let compacted = micro_compact_entries(&entries, &CompactionThresholds::default());
        for i in [0, 1] {
            let crate::SessionEntry::ToolCall { name, result, .. } = &compacted[i] else {
                panic!("expected a ToolCall");
            };
            assert!(
                result.contains("omitted by micro-compact"),
                "{name} is a dump, not a contract: {result}"
            );
        }
    }

    /// Not an exemption — a much larger cap. An adversarial or runaway body
    /// still gets cut, and still keeps both ends.
    #[test]
    fn a_skill_body_past_the_contract_cap_is_still_cut() {
        let thresholds = CompactionThresholds {
            micro_prune_contract_target_chars: 1_000,
            ..Default::default()
        };
        let body = format!("{}TAIL", "x".repeat(50_000));
        let entries = vec![
            make_named_tool_entry("skill_read", serde_json::json!({"name": "huge"}), &body),
            make_tool_entry("recent"),
        ];
        let compacted = micro_compact_entries(&entries, &thresholds);
        let crate::SessionEntry::ToolCall { result: kept, .. } = &compacted[0] else {
            panic!("expected a ToolCall");
        };
        assert!(kept.chars().count() < 1_200, "the cap must bite");
        assert!(kept.contains("omitted by micro-compact"));
        assert!(kept.ends_with("TAIL"), "both ends are kept: {kept}");
    }

    /// Three 40 KB skill bodies pinned in history forever would only move the
    /// failure. Re-reading the SAME skill is byte-identical redundancy, so only
    /// the last read of it keeps the contract budget.
    #[test]
    fn only_the_last_read_of_a_skill_keeps_the_contract_budget() {
        let body = "rule ".repeat(2_000);
        let args = serde_json::json!({"name": "diagram-design"});
        let entries = vec![
            make_named_tool_entry("skill_read", args.clone(), &body),
            make_named_tool_entry("skill_read", args.clone(), &body),
            make_tool_entry("recent"),
            make_tool_entry("recent"),
        ];
        let compacted = micro_compact_entries(&entries, &CompactionThresholds::default());
        let crate::SessionEntry::ToolCall { result: first, .. } = &compacted[0] else {
            panic!("expected a ToolCall");
        };
        let crate::SessionEntry::ToolCall { result: second, .. } = &compacted[1] else {
            panic!("expected a ToolCall");
        };
        assert!(
            first.contains("omitted by micro-compact"),
            "the superseded copy is redundant: {first}"
        );
        assert_eq!(second, &body, "the live copy is the contract");
    }

    /// Two DIFFERENT skills are two different contracts; neither supersedes the
    /// other, so both survive.
    #[test]
    fn two_different_skills_both_keep_their_bodies() {
        let body = "rule ".repeat(2_000);
        let entries = vec![
            make_named_tool_entry("skill_read", serde_json::json!({"name": "a"}), &body),
            make_named_tool_entry("skill_read", serde_json::json!({"name": "b"}), &body),
            make_tool_entry("recent"),
            make_tool_entry("recent"),
        ];
        let compacted = micro_compact_entries(&entries, &CompactionThresholds::default());
        for i in [0, 1] {
            let crate::SessionEntry::ToolCall { result, .. } = &compacted[i] else {
                panic!("expected a ToolCall");
            };
            assert_eq!(result, &body);
        }
    }

    /// The wire name is whatever the provider echoed back; `SkillRead` is the
    /// same tool as `skill_read` and must get the same treatment.
    #[test]
    fn the_carve_out_follows_the_tool_alias_not_the_literal_string() {
        let body = "rule ".repeat(2_000);
        let entries = vec![
            make_named_tool_entry("SkillRead", serde_json::json!({"name": "a"}), &body),
            make_tool_entry("recent"),
        ];
        let compacted = micro_compact_entries(&entries, &CompactionThresholds::default());
        let crate::SessionEntry::ToolCall { result, .. } = &compacted[0] else {
            panic!("expected a ToolCall");
        };
        assert_eq!(result, &body);
    }

    #[test]
    fn emergency_compact_keeps_last_n_messages() {
        let entries: Vec<crate::SessionEntry> = (0..20)
            .map(|i| make_user_entry(&format!("message {}", i)))
            .collect();
        let thresholds = CompactionThresholds {
            emergency_keep_messages: 5,
            ..Default::default()
        };
        let compacted = emergency_compact_entries(&entries, &thresholds);
        assert_eq!(compacted.len(), 6);
        if let crate::SessionEntry::User { content, .. } = &compacted[0] {
            assert!(content.contains("emergency"));
        } else {
            panic!("Expected User (header)");
        }
        if let crate::SessionEntry::User { content, .. } = &compacted[5] {
            assert!(content.contains("message 19"));
        } else {
            panic!("Expected User");
        }
    }
}

#[cfg(test)]
mod agent_history_ladder_tests {
    use super::*;
    use crate::context_metrics::CompactionThresholds;
    use blazer_common::llm::ChatMessage;

    fn tool_message(name: &str, body: &str) -> ChatMessage {
        ChatMessage::text("user", format!("[Tool: {name}]\n{body}\n\n"))
    }

    fn big(marker: char) -> String {
        marker.to_string().repeat(4_000)
    }

    #[test]
    fn oversized_tool_results_in_the_oldest_half_are_truncated() {
        let history = vec![
            tool_message("bash", &big('a')),
            tool_message("bash", &big('b')),
            tool_message("bash", &big('c')),
            tool_message("bash", &big('d')),
        ];
        let pruned = micro_compact_history(&history, &CompactionThresholds::default());
        assert!(
            pruned[0].content.contains("omitted by micro-compact"),
            "the oldest half is what this rung sheds"
        );
        assert_eq!(
            pruned[3].content, history[3].content,
            "the recent half is never touched"
        );
    }

    #[test]
    fn the_micro_prune_report_speaks_the_persons_language() {
        let history = vec![
            tool_message("bash", &big('a')),
            tool_message("bash", &big('b')),
            tool_message("bash", &big('c')),
            tool_message("bash", &big('d')),
        ];
        let pruned = micro_compact_history(&history, &CompactionThresholds::default());
        let spanish = describe_micro_prune(&history, &pruned);
        assert!(
            spanish.contains("resultados de herramienta podados"),
            "{spanish}"
        );
        let english = blazer_common::lang::with_spanish(false, || {
            describe_micro_prune(&history, &pruned)
        });
        assert!(english.contains("tool results pruned"), "{english}");
        assert!(english.contains("characters removed"), "{english}");
        let nothing = blazer_common::lang::with_spanish(false, || {
            describe_micro_prune(&history, &history)
        });
        assert!(nothing.starts_with("no change"), "{nothing}");
    }

    #[test]
    fn plain_turns_are_left_alone() {
        let history = vec![
            ChatMessage::text("user", big('a')),
            ChatMessage::text("assistant", big('b')),
            ChatMessage::text("user", "corto"),
            ChatMessage::text("assistant", "corto"),
        ];
        let pruned = micro_compact_history(&history, &CompactionThresholds::default());
        assert_eq!(pruned[0].content, history[0].content);
        assert_eq!(pruned[1].content, history[1].content);
    }

    // `record_tool_outcome` concatenates a whole iteration's outcomes into ONE
    // user message, so pruning has to work per section or a single big result
    // drags its neighbours' headers into the truncated middle.
    #[test]
    fn every_section_of_a_multi_tool_message_keeps_its_header() {
        let content = format!(
            "[Tool: bash]\n{}\n\n[Tool: read_file]\n{}\n\n",
            big('a'),
            big('b')
        );
        let history = vec![
            ChatMessage::text("user", content),
            ChatMessage::text("user", "reciente"),
        ];
        let pruned = micro_compact_history(&history, &CompactionThresholds::default());
        assert!(pruned[0].content.contains("[Tool: bash]"));
        assert!(pruned[0].content.contains("[Tool: read_file]"));
        assert_eq!(
            pruned[0]
                .content
                .matches("omitted by micro-compact")
                .count(),
            2,
            "both results are pruned, independently"
        );
    }

    // Judgement call, recorded deliberately: the `skill_read` carve-out SURVIVES
    // the reordering. Its justification was never "pruning runs early" — it is
    // that a skill body is the contract the model is mid-execution of, and that
    // is just as true at 85% as it was at 75%.
    #[test]
    fn a_live_skill_body_still_keeps_its_contract_budget() {
        let body = "diagram-design\n".to_string() + &"x".repeat(20_000);
        let history = vec![
            tool_message("skill_read", &body),
            tool_message("bash", &big('b')),
            ChatMessage::text("user", "reciente"),
            ChatMessage::text("assistant", "reciente"),
        ];
        let pruned = micro_compact_history(&history, &CompactionThresholds::default());
        assert!(
            !pruned[0].content.contains("omitted by micro-compact"),
            "20k chars is inside the 40k contract budget"
        );
        assert!(
            pruned[1].content.contains("omitted by micro-compact"),
            "an ordinary result next to it is still cut to 500"
        );
    }

    #[test]
    fn a_superseded_skill_read_goes_back_to_the_ordinary_budget() {
        let body = "diagram-design\n".to_string() + &"x".repeat(20_000);
        let history = vec![
            tool_message("skill_read", &body),
            tool_message("skill_read", &body),
            tool_message("bash", "corto"),
            tool_message("bash", "corto"),
            ChatMessage::text("user", "reciente"),
            ChatMessage::text("assistant", "reciente"),
        ];
        let pruned = micro_compact_history(&history, &CompactionThresholds::default());
        assert!(
            pruned[0].content.contains("omitted by micro-compact"),
            "an earlier read of the SAME skill is byte-identical redundancy"
        );
        assert!(
            !pruned[1].content.contains("omitted by micro-compact"),
            "only the live one keeps the contract budget"
        );
    }

    #[test]
    fn emergency_keeps_the_last_n_behind_a_header() {
        let thresholds = CompactionThresholds {
            emergency_keep_messages: 3,
            ..Default::default()
        };
        let history = (0..10)
            .map(|i| ChatMessage::text("user", format!("mensaje {i}")))
            .collect::<Vec<_>>();
        let trimmed = emergency_compact_history(&history, &thresholds);
        assert_eq!(trimmed.len(), 4, "header + the 3 most recent");
        assert!(trimmed[0].content.contains("emergency compaction"));
        assert!(trimmed[0].content.contains("7 messages discarded"));
        assert_eq!(trimmed[3].content, "mensaje 9");
    }

    #[test]
    fn emergency_on_a_short_history_is_a_no_op() {
        let history = vec![
            ChatMessage::text("user", "uno"),
            ChatMessage::text("assistant", "dos"),
        ];
        let trimmed = emergency_compact_history(&history, &CompactionThresholds::default());
        assert_eq!(trimmed.len(), 2, "nothing to discard, so no header either");
    }

    // 2026-11-13: the 107 MB result was among the messages the rung keeps, so
    // 18 → 11 messages freed 0.1 M tokens out of 16.3 M and threw away the
    // context that was still worth having. What has to be cut is the message
    // that weighs, not the ones around it.
    #[test]
    fn emergency_cuts_the_message_that_does_not_fit_instead_of_dropping_more() {
        let thresholds = CompactionThresholds {
            emergency_keep_messages: 10,
            ..Default::default()
        };
        let mut history: Vec<ChatMessage> = (0..18)
            .map(|i| ChatMessage::text("user", format!("mensaje {i}")))
            .collect();
        history[14] = tool_message("bash", &"x".repeat(5 * 1024 * 1024));
        let trimmed = emergency_compact_history(&history, &thresholds);
        assert_eq!(trimmed.len(), 11, "header + the 10 most recent");
        let bytes: usize = trimmed.iter().map(|m| m.content.len()).sum();
        assert!(
            bytes < 400 * 1024,
            "kept messages still weigh {bytes} bytes with a 256 KiB ceiling"
        );
        assert!(
            trimmed
                .iter()
                .any(|m| m.content.starts_with("[Tool: bash]")),
            "the result the model asked for is still there, cut"
        );
        assert_eq!(trimmed.last().unwrap().content, "mensaje 17");
        assert_eq!(
            trimmed
                .iter()
                .filter(|m| m.content.starts_with("mensaje "))
                .count(),
            9,
            "every other kept message survives whole"
        );
    }

    #[test]
    fn emergency_cuts_a_giant_tool_call_entry_too() {
        let thresholds = CompactionThresholds {
            emergency_keep_messages: 2,
            ..Default::default()
        };
        let entries = vec![
            crate::SessionEntry::User {
                content: "viejo".into(),
                ts: "t0".into(),
                kind: None,
            },
            crate::SessionEntry::ToolCall {
                name: "bash".into(),
                args: serde_json::json!({}),
                result: "x".repeat(5 * 1024 * 1024),
                ts: "t1".into(),
            },
            crate::SessionEntry::User {
                content: "reciente".into(),
                ts: "t2".into(),
                kind: None,
            },
        ];
        let trimmed = emergency_compact_entries(&entries, &thresholds);
        assert_eq!(trimmed.len(), 3, "header + the 2 most recent");
        let crate::SessionEntry::ToolCall { result, .. } = &trimmed[1] else {
            panic!("the tool call is still there");
        };
        assert!(
            result.len() < 400 * 1024,
            "the entry kept {} bytes",
            result.len()
        );
    }

    // A `[Tool: ` that a tool RESULT happens to contain (an agent reading this
    // file, for one) must not be mistaken for a section header.
    #[test]
    fn a_tool_header_quoted_mid_line_is_not_a_section() {
        let content = format!("[Tool: bash]\nprefix [Tool: fake] {}\n\n", big('a'));
        let history = vec![
            ChatMessage::text("user", content),
            ChatMessage::text("user", "reciente"),
        ];
        let pruned = micro_compact_history(&history, &CompactionThresholds::default());
        assert_eq!(
            pruned[0].content.matches("[Tool: bash]").count(),
            1,
            "one real section"
        );
    }
}

#[cfg(test)]
mod summary_message_tests {
    use super::session_summary_message;

    #[test]
    fn the_summary_says_it_is_this_sessions_only_record() {
        let text = session_summary_message("## Overview\nFenix Deck");
        assert!(text.contains("THIS conversation"));
        assert!(text.contains("other sessions"));
        assert!(text.ends_with("## Overview\nFenix Deck"));
    }
}

#[cfg(test)]
mod kept_tail_tests {
    use super::*;
    use blazer_common::llm::ChatMessage;

    fn person(text: &str) -> ChatMessage {
        ChatMessage::text("user", text)
    }

    fn call(text: &str) -> ChatMessage {
        ChatMessage::text(
            "assistant",
            format!("{text}\n<tool_call>{{\"name\": \"bash\", \"arguments\": {{\"command\": \"cargo build\"}}}}</tool_call>"),
        )
    }

    fn result(name: &str, body: &str) -> ChatMessage {
        ChatMessage::text("user", format!("[Tool: {name}]\n{body}"))
    }

    fn big(fill: char) -> String {
        std::iter::repeat(fill).take(2000).collect()
    }

    #[test]
    fn old_tool_results_become_one_line_and_the_person_stays_whole() {
        let tail = vec![
            person("compila todo y corrige lo que falle"),
            call("Voy a compilar."),
            result("bash", &big('a')),
            call("Voy a probar."),
            result("bash", &big('b')),
            ChatMessage::text("assistant", "Listo, compila."),
        ];
        let condensed = condense_kept_tail(&tail, false);
        assert_eq!(condensed.messages.len(), tail.len(), "nothing is dropped");
        assert_eq!(condensed.stubbed_results, 2);
        assert!(
            condensed.messages[0].content == tail[0].content,
            "the person's message stays word for word"
        );
        assert!(
            condensed.messages[5].content == tail[5].content,
            "the final answer stays"
        );
        for index in [2, 4] {
            let sections = history_tool_sections(&condensed.messages[index].content);
            assert_eq!(sections.len(), 1);
            assert!(
                sections[0].1.contains("condensed at compaction"),
                "{index}: {}",
                sections[0].1
            );
            assert!(sections[0].1.chars().count() <= 300);
        }
        assert!(
            condensed.messages[2].content.contains("[Tool: bash]"),
            "the header still names the tool"
        );
    }

    #[test]
    fn a_result_already_one_brief_line_is_left_alone() {
        let tail = vec![
            person("borra los repos"),
            call("Voy a borrar."),
            result("bash", "removed '/tmp/repo-1'"),
        ];
        let condensed = condense_kept_tail(&tail, false);
        assert_eq!(condensed.stubbed_results, 0);
        assert_eq!(condensed.messages[2].content, tail[2].content);
    }

    #[test]
    fn a_failed_result_says_so_in_its_stub() {
        let tail = vec![
            person("pasa los tests"),
            call("Voy a probar."),
            result("bash", &format!("[exit code 101]\nerror: test failed\n{}", big('c'))),
            call("Voy a compilar."),
            result("bash", &big('d')),
        ];
        let condensed = condense_kept_tail(&tail, false);
        let failed = history_tool_sections(&condensed.messages[2].content);
        assert!(failed[0].1.contains("failed"), "{}", failed[0].1);
        let ok = history_tool_sections(&condensed.messages[4].content);
        assert!(ok[0].1.contains("ok"), "{}", ok[0].1);
        assert!(!ok[0].1.contains("failed"));
    }

    #[test]
    fn the_last_exchange_stays_whole_only_while_in_flight() {
        let tail = vec![
            person("primera petición"),
            call("primer paso."),
            result("bash", &big('e')),
            person("segunda petición"),
            call("último paso."),
            result("bash", &big('f')),
        ];
        // At rest: even the last exchange's results are condensed.
        let at_rest = condense_kept_tail(&tail, false);
        assert_eq!(at_rest.stubbed_results, 2);
        assert!(!at_rest.kept_last_exchange_whole);
        // In flight: from the last person message on, everything is whole.
        let in_flight = condense_kept_tail(&tail, true);
        assert!(in_flight.kept_last_exchange_whole);
        assert_eq!(in_flight.stubbed_results, 1, "only the older result");
        assert_eq!(in_flight.messages[3].content, tail[3].content);
        assert_eq!(in_flight.messages[4].content, tail[4].content);
        assert_eq!(in_flight.messages[5].content, tail[5].content);
        assert_ne!(in_flight.messages[2].content, tail[2].content);
    }

    #[test]
    fn native_pairs_keep_their_ids_when_results_are_condensed() {
        let mut call_msg = ChatMessage::text("assistant", "Lanzo el build.");
        call_msg.tool_calls = Some(vec![
            blazer_common::llm::NativeToolCall {
                id: "c1".into(),
                name: "bash".into(),
                arguments: serde_json::json!({"command": "cargo build"}),
            },
            blazer_common::llm::NativeToolCall {
                id: "c2".into(),
                name: "bash".into(),
                arguments: serde_json::json!({"command": "cargo test"}),
            },
        ]);
        let mut r1 = ChatMessage::text("tool", format!("[Tool: bash]\n{}", big('g')));
        r1.tool_call_id = Some("c1".into());
        let mut r2 = ChatMessage::text("tool", format!("[Tool: bash]\n{}", big('h')));
        r2.tool_call_id = Some("c2".into());
        let tail = vec![person("compila y prueba"), call_msg, r1, r2];
        let condensed = condense_kept_tail(&tail, false);
        assert_eq!(condensed.stubbed_results, 2);
        // Ids untouched: every call still has its result and vice versa.
        let calls = condensed.messages[1].tool_calls.as_ref().unwrap();
        assert_eq!(calls.len(), 2);
        for (index, id) in [(2, "c1"), (3, "c2")] {
            assert_eq!(
                condensed.messages[index].tool_call_id.as_deref(),
                Some(id),
                "the result keeps its call id"
            );
            assert_eq!(condensed.messages[index].role, "tool");
            assert!(condensed.messages[index]
                .content
                .contains("condensed at compaction"));
        }
    }

    #[test]
    fn a_native_result_without_a_header_is_still_condensed() {
        let mut call_msg = ChatMessage::text("assistant", "Lanzo el build.");
        call_msg.tool_calls = Some(vec![blazer_common::llm::NativeToolCall {
            id: "c9".into(),
            name: "bash".into(),
            arguments: serde_json::json!({"command": "cargo build"}),
        }]);
        let mut raw = ChatMessage::text("tool", big('i'));
        raw.tool_call_id = Some("c9".into());
        let tail = vec![person("compila"), call_msg, raw];
        let condensed = condense_kept_tail(&tail, false);
        assert_eq!(condensed.stubbed_results, 1);
        assert_eq!(condensed.messages[2].tool_call_id.as_deref(), Some("c9"));
        assert!(
            condensed.messages[2].content.contains("[Tool: bash]"),
            "the stub names the tool from the call: {}",
            condensed.messages[2].content
        );
    }

    #[test]
    fn a_live_skill_read_keeps_its_body_an_old_duplicate_is_condensed() {
        let skill = blazer_common::tools::ToolType::SkillRead.name();
        let body = format!("SKILL diamond-design\n{}", big('j'));
        let tail = vec![
            person("diseña el deck"),
            call("Leo la skill."),
            result(skill, &body),
            call("La releo."),
            result(skill, &body),
            call("Voy a compilar."),
            result("bash", &big('k')),
        ];
        let condensed = condense_kept_tail(&tail, false);
        // The most recent read of the skill is the live contract: whole.
        assert_eq!(condensed.messages[4].content, tail[4].content);
        // The older duplicate read and the bash output are condensed.
        assert_eq!(condensed.stubbed_results, 2);
        assert_ne!(condensed.messages[2].content, tail[2].content);
        assert_ne!(condensed.messages[6].content, tail[6].content);
    }

    #[test]
    fn a_tail_with_no_person_message_is_one_exchange() {
        let tail = vec![
            call("sigo con el build."),
            result("bash", &big('l')),
            call("y con los tests."),
            result("bash", &big('m')),
        ];
        // In flight and with no person message in the window, the whole tail
        // is the exchange that began before it: nothing is condensed.
        let in_flight = condense_kept_tail(&tail, true);
        assert_eq!(in_flight.stubbed_results, 0);
        // At rest, all of it is old.
        let at_rest = condense_kept_tail(&tail, false);
        assert_eq!(at_rest.stubbed_results, 2);
    }

    #[test]
    fn an_empty_tail_condenses_to_nothing() {
        let condensed = condense_kept_tail(&[], false);
        assert!(condensed.messages.is_empty());
        assert_eq!(condensed.stubbed_results, 0);
    }
}
