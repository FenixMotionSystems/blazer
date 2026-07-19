/// True when the host-capabilities manifest wires a runner workspace (web chat),
/// i.e. `workspace.runner` is present. Gates the "keep this workspace?" proposal.
pub(super) fn runner_backed(manifest: Option<&str>) -> bool {
    manifest
        .and_then(|m| serde_json::from_str::<serde_json::Value>(m).ok())
        .and_then(|v| {
            v.get("workspace")
                .and_then(|w| w.get("runner"))
                .map(|r| r.is_object())
        })
        .unwrap_or(false)
}

pub(super) fn batch_signature(tool_calls: &[crate::tools::parser::ToolCallRequest]) -> String {
    tool_calls
        .iter()
        .map(|c| format!("{}|{}", c.name, c.arguments))
        .collect::<Vec<_>>()
        .join(";")
}

pub(super) fn push_signature(sigs: &mut std::collections::VecDeque<String>, sig: String) {
    while sigs.len() >= 3 {
        sigs.pop_front();
    }
    sigs.push_back(sig);
}

pub(super) fn is_doom_loop(sigs: &std::collections::VecDeque<String>) -> bool {
    sigs.len() == 3 && sigs.iter().all(|s| s == &sigs[0])
}

/// After hitting the iteration cap, decide whether to auto-continue the turn:
/// keep going only while there is meaningful context budget left (< 90% used).
/// `max_context` of 0 means unknown → don't auto-continue. Pure — unit-tested.
pub(super) fn should_auto_continue_after_cap(used_tokens: usize, max_context: usize) -> bool {
    if max_context == 0 {
        return false;
    }
    (used_tokens as f64) < (max_context as f64) * 0.90
}

/// Final notice when the turn truly stops (context near full), phrased as a
/// continuable pause rather than a failure. Pure — unit-tested.
pub(super) fn turn_paused_notice() -> String {
    "Reached this turn's limit (context nearly full). Send a message to continue.".to_string()
}

// =============================================================================
// Output-limit truncation (finish_reason=length)
// =============================================================================

/// Note appended ONCE per turn to the tool-results block when the stream that
/// produced the tool calls ended with finish_reason=length: long content the
/// model was writing (plans, file bodies) may have been silently truncated by
/// the output token limit, so it must verify what landed and resume.
pub(super) const TRUNCATED_OUTPUT_TOOL_RESULTS_NOTE: &str = "\n[System note: your previous response hit the output token limit (finish_reason=length). Content you were writing may be TRUNCATED — verify (plan_read/read_file) and continue exactly where it stopped.]\n";

/// User-message note injected (up to MAX_TRUNCATION_RETRIES per turn) when a
/// response WITHOUT tool calls was cut off by the output token limit — the
/// turn must not end on half an answer.
pub(super) const TRUNCATED_OUTPUT_CONTINUE_NOTE: &str = "[System note: your previous response hit the output token limit (finish_reason=length) and was cut off. Continue exactly where you stopped — do not restart or repeat what you already wrote.]";

/// Cap on consecutive truncation continuations per turn: without it a model
/// stuck against the output limit would loop forever.
pub(super) const MAX_TRUNCATION_RETRIES: usize = 2;

/// Whether to append the truncation note to this iteration's tool-results
/// block: only when the stream was cut by the output limit
/// (finish_reason=length — NOT null/"stop"/"tool_calls") and the note has not
/// been sent yet this turn. Pure — unit-tested.
pub(super) fn truncation_note_for_tool_results(
    finish_reason: Option<&str>,
    note_already_added: bool,
) -> Option<&'static str> {
    if !note_already_added && finish_reason == Some("length") {
        Some(TRUNCATED_OUTPUT_TOOL_RESULTS_NOTE)
    } else {
        None
    }
}

/// Whether to inject the "continue exactly where you stopped" note and keep
/// the loop alive: a non-empty reply with NO tool calls that ended because of
/// the output token limit, up to MAX_TRUNCATION_RETRIES per turn. Distinct
/// from the announced-action / thinking-only nudge: that one covers
/// prose-without-action; this covers a response cut by the limit. Pure —
/// unit-tested.
pub(super) fn should_continue_after_truncation(
    finish_reason: Option<&str>,
    has_tool_calls: bool,
    response_is_empty: bool,
    retries_so_far: usize,
) -> bool {
    !has_tool_calls
        && finish_reason == Some("length")
        && !response_is_empty
        && retries_so_far < MAX_TRUNCATION_RETRIES
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::parser::ToolCallRequest;
    use std::collections::VecDeque;

    fn call(name: &str, args: serde_json::Value) -> ToolCallRequest {
        ToolCallRequest {
            name: name.into(),
            arguments: args,
        }
    }

    #[test]
    fn no_loop_with_fewer_than_three() {
        let mut sigs = VecDeque::new();
        push_signature(&mut sigs, "a".into());
        push_signature(&mut sigs, "a".into());
        assert!(!is_doom_loop(&sigs));
    }

    #[test]
    fn detects_three_identical() {
        let mut sigs = VecDeque::new();
        push_signature(&mut sigs, "a".into());
        push_signature(&mut sigs, "a".into());
        push_signature(&mut sigs, "a".into());
        assert!(is_doom_loop(&sigs));
    }

    #[test]
    fn no_loop_on_three_distinct() {
        let mut sigs = VecDeque::new();
        push_signature(&mut sigs, "a".into());
        push_signature(&mut sigs, "b".into());
        push_signature(&mut sigs, "c".into());
        assert!(!is_doom_loop(&sigs));
    }

    #[test]
    fn no_loop_when_streak_broken() {
        let mut sigs = VecDeque::new();
        push_signature(&mut sigs, "a".into());
        push_signature(&mut sigs, "a".into());
        push_signature(&mut sigs, "b".into());
        assert!(!is_doom_loop(&sigs));
    }

    #[test]
    fn cap_at_three_evicts_oldest() {
        let mut sigs = VecDeque::new();
        push_signature(&mut sigs, "a".into());
        push_signature(&mut sigs, "a".into());
        push_signature(&mut sigs, "a".into());
        push_signature(&mut sigs, "b".into());
        assert_eq!(sigs.len(), 3);
        assert!(!is_doom_loop(&sigs));
    }

    #[test]
    fn signature_distinguishes_args() {
        let s1 = batch_signature(&[call("read_file", serde_json::json!({"path": "a.rs"}))]);
        let s2 = batch_signature(&[call("read_file", serde_json::json!({"path": "b.rs"}))]);
        assert_ne!(s1, s2);
    }

    #[test]
    fn signature_distinguishes_names() {
        let s1 = batch_signature(&[call("read_file", serde_json::json!({"path": "a.rs"}))]);
        let s2 = batch_signature(&[call("edit_file", serde_json::json!({"path": "a.rs"}))]);
        assert_ne!(s1, s2);
    }

    #[test]
    fn signature_stable_for_same_batch() {
        let batch = [
            call("read_file", serde_json::json!({"path": "a.rs"})),
            call("read_file", serde_json::json!({"path": "b.rs"})),
        ];
        assert_eq!(batch_signature(&batch), batch_signature(&batch));
    }

    #[test]
    fn continues_when_context_has_room() {
        assert!(should_auto_continue_after_cap(40_000, 1_000_000));
    }

    #[test]
    fn stops_when_context_nearly_full() {
        assert!(!should_auto_continue_after_cap(950_000, 1_000_000));
    }

    #[test]
    fn stops_when_context_unknown() {
        assert!(!should_auto_continue_after_cap(40_000, 0));
    }

    #[test]
    fn runner_backed_detects_runner_block() {
        assert!(!runner_backed(None));
        assert!(!runner_backed(Some("{\"workspace\":{}}")));
        assert!(!runner_backed(Some("not json")));
        assert!(runner_backed(Some(
            "{\"workspace\":{\"runner\":{\"workspaceId\":\"x\"}}}"
        )));
    }

    #[test]
    fn truncation_note_fires_only_on_length_and_only_once() {
        // The one case that must fire.
        assert_eq!(
            truncation_note_for_tool_results(Some("length"), false),
            Some(TRUNCATED_OUTPUT_TOOL_RESULTS_NOTE)
        );
        // Already sent this turn → never twice.
        assert_eq!(truncation_note_for_tool_results(Some("length"), true), None);
        // Normal finishes must NOT trigger the warning.
        assert_eq!(truncation_note_for_tool_results(None, false), None);
        assert_eq!(truncation_note_for_tool_results(Some("stop"), false), None);
        assert_eq!(
            truncation_note_for_tool_results(Some("tool_calls"), false),
            None
        );
    }

    #[test]
    fn truncation_continue_only_for_empty_toolcall_cut_replies() {
        // Fires: no tool calls, non-empty reply, cut by the limit.
        assert!(should_continue_after_truncation(
            Some("length"),
            false,
            false,
            0
        ));
        // Tool calls in flight → the tool-results note path owns the warning.
        assert!(!should_continue_after_truncation(
            Some("length"),
            true,
            false,
            0
        ));
        // Empty reply → nothing to continue.
        assert!(!should_continue_after_truncation(
            Some("length"),
            false,
            true,
            0
        ));
        // stop / tool_calls / null finish reasons never trigger it.
        assert!(!should_continue_after_truncation(
            Some("stop"),
            false,
            false,
            0
        ));
        assert!(!should_continue_after_truncation(
            Some("tool_calls"),
            false,
            false,
            0
        ));
        assert!(!should_continue_after_truncation(None, false, false, 0));
        // Capped at MAX_TRUNCATION_RETRIES per turn.
        assert!(should_continue_after_truncation(
            Some("length"),
            false,
            false,
            MAX_TRUNCATION_RETRIES - 1
        ));
        assert!(!should_continue_after_truncation(
            Some("length"),
            false,
            false,
            MAX_TRUNCATION_RETRIES
        ));
    }
}
