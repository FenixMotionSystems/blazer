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
}
