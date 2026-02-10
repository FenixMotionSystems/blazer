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

    /// Trigger compaction at this percentage of max capacity (default 70%)
    pub trigger_threshold_pct: f32,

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
            max_context_tokens: 8192,  // Conservative default, calibrate per hardware
            trigger_threshold_pct: 0.70,
            generation_reserve_tokens: 1024,
            user_input_reserve_tokens: 512,
            keep_recent_messages: 5,
            summary_target_tokens: 300,
        }
    }
}

impl CompactionConfig {
    /// The token count at which compaction should trigger
    pub fn trigger_threshold(&self) -> usize {
        let threshold = (self.max_context_tokens as f32 * self.trigger_threshold_pct) as usize;
        // Subtract reserves
        threshold.saturating_sub(self.generation_reserve_tokens + self.user_input_reserve_tokens)
    }

    /// For 2x Tesla P100 (32GB total) with 31B Q4 model (~17GB)
    /// Remaining for KV cache: ~15GB → with Q4 cache: ~12K tokens
    pub fn tesla_p100_dual() -> Self {
        Self {
            max_context_tokens: 12288,
            trigger_threshold_pct: 0.70,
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
    messages.iter()
        .map(|(role, content)| {
            // Each message has overhead: role tokens + formatting
            let overhead = 4; // ~4 tokens for role + delimiters
            overhead + estimate_tokens(content) + estimate_tokens(role)
        })
        .sum()
}

// =============================================================================
// Compaction Decision
// =============================================================================

/// Result of checking whether compaction is needed.
#[derive(Debug, Clone)]
pub enum CompactionDecision {
    /// No compaction needed, everything fits
    NotNeeded { current_tokens: usize, threshold: usize },
    /// Compaction should happen AFTER current generation finishes
    CompactAfterGeneration { current_tokens: usize, threshold: usize },
    /// Compaction is URGENT — should happen BEFORE processing next input
    CompactNow { current_tokens: usize, threshold: usize, messages_to_compact: usize },
}

/// Check if compaction is needed based on current state.
pub fn check_compaction(
    messages: &[(String, String)],
    config: &CompactionConfig,
    is_generating: bool,
) -> CompactionDecision {
    let current_tokens = estimate_conversation_tokens(messages);
    let threshold = config.trigger_threshold();

    if current_tokens < threshold {
        return CompactionDecision::NotNeeded { current_tokens, threshold };
    }

    // How many messages to compact (keep the most recent ones)
    let messages_to_compact = messages.len().saturating_sub(config.keep_recent_messages);

    if messages_to_compact == 0 {
        // Not enough messages to compact — we're at the limit with just recent messages
        return CompactionDecision::NotNeeded { current_tokens, threshold };
    }

    if is_generating {
        CompactionDecision::CompactAfterGeneration { current_tokens, threshold }
    } else {
        CompactionDecision::CompactNow {
            current_tokens,
            threshold,
            messages_to_compact,
        }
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
    },
    /// Compaction failed (should not block the user)
    Failed {
        reason: String,
    },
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
    /// Base path for session files (e.g., /data/matebook/cli/codex-project/)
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
            format!("{}/session_{}_part{}.jsonl",
                self.base_path, self.session_id, self.current_part)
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
// Summary Format
// =============================================================================

/// The compacted summary message that replaces N messages in the conversation.
/// This is what the model sees after compaction.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CompactionSummary {
    /// The dense summary text
    pub text: String,
    /// How many messages were compacted
    pub messages_compacted: usize,
    /// Estimated tokens in the original messages
    pub original_tokens: usize,
    /// Whether this is a continuation of a previous session
    pub is_continuation: bool,
    /// Part number (for multi-compaction sessions)
    pub part: u32,
}

impl CompactionSummary {
    /// Format as a system message for injection into conversation
    pub fn to_system_message(&self) -> String {
        format!(
            "[Sesión compactada: {} msgs anteriores → resumen. Parte {}]\n\n{}",
            self.messages_compacted,
            self.part,
            self.text
        )
    }

    /// Marker for the UI to show "this is a continuation"
    pub fn continuation_banner(&self) -> String {
        format!(
            "Esta sesión es continuación de una anterior. \
            {} mensajes anteriores compactados (parte {}).",
            self.messages_compacted,
            self.part
        )
    }
}
