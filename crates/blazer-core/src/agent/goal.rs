use std::collections::VecDeque;

#[derive(Debug, Clone)]
pub struct Goal {
    pub objective: String,
    pub hard_conditions: Vec<HardCondition>,
    pub soft_criteria: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct HardCondition {
    pub command: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum StagnationReason {
    RepeatedToolCall,
    DiffUnchanged,
    RepeatedError,
}

/// Window size for stagnation detection — matches doom_loop.rs's existing
/// same-batch-repeated-3x precedent, applied here to three independent
/// signals instead of one.
pub const STAGNATION_WINDOW: usize = 3;

pub fn is_stagnating(
    recent_tool_signatures: &VecDeque<String>,
    recent_diffs: &VecDeque<String>,
    recent_errors: &VecDeque<String>,
) -> Option<StagnationReason> {
    if all_same_and_full(recent_tool_signatures) {
        return Some(StagnationReason::RepeatedToolCall);
    }
    if all_same_and_full(recent_diffs) && recent_diffs.front().is_some_and(|d| !d.is_empty()) {
        return Some(StagnationReason::DiffUnchanged);
    }
    if all_same_and_full(recent_errors) {
        return Some(StagnationReason::RepeatedError);
    }
    None
}

fn all_same_and_full(window: &VecDeque<String>) -> bool {
    window.len() >= STAGNATION_WINDOW && window.iter().all(|v| v == window.front().unwrap())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window_of(value: &str) -> VecDeque<String> {
        let mut d = VecDeque::with_capacity(STAGNATION_WINDOW);
        for _ in 0..STAGNATION_WINDOW {
            d.push_back(value.to_string());
        }
        d
    }

    fn empty_window() -> VecDeque<String> {
        VecDeque::with_capacity(STAGNATION_WINDOW)
    }

    #[test]
    fn no_stagnation_with_fewer_than_window_entries() {
        let mut short = VecDeque::new();
        short.push_back("edit_file(a.rs)".to_string());
        assert_eq!(is_stagnating(&short, &empty_window(), &empty_window()), None);
    }

    #[test]
    fn detects_repeated_identical_tool_call() {
        let tools = window_of("edit_file(a.rs, same-args)");
        assert_eq!(
            is_stagnating(&tools, &empty_window(), &empty_window()),
            Some(StagnationReason::RepeatedToolCall)
        );
    }

    #[test]
    fn no_stagnation_when_tool_calls_differ() {
        let mut tools = VecDeque::with_capacity(STAGNATION_WINDOW);
        tools.push_back("edit_file(a.rs)".to_string());
        tools.push_back("edit_file(b.rs)".to_string());
        tools.push_back("bash(cargo build)".to_string());
        assert_eq!(is_stagnating(&tools, &empty_window(), &empty_window()), None);
    }

    #[test]
    fn detects_unchanged_diff_across_window() {
        let diffs = window_of("diff-hash-abc123");
        assert_eq!(
            is_stagnating(&empty_window(), &diffs, &empty_window()),
            Some(StagnationReason::DiffUnchanged)
        );
    }

    #[test]
    fn no_stagnation_when_diff_changes() {
        let mut diffs = VecDeque::with_capacity(STAGNATION_WINDOW);
        diffs.push_back("diff-hash-abc".to_string());
        diffs.push_back("diff-hash-def".to_string());
        diffs.push_back("diff-hash-ghi".to_string());
        assert_eq!(is_stagnating(&empty_window(), &diffs, &empty_window()), None);
    }

    #[test]
    fn empty_diff_strings_never_count_as_stagnation() {
        // An empty diff (e.g. a read-only investigation phase making no file
        // changes yet) must not be mistaken for "stuck re-doing the same edit".
        let diffs = window_of("");
        assert_eq!(is_stagnating(&empty_window(), &diffs, &empty_window()), None);
    }

    #[test]
    fn detects_repeated_identical_error() {
        let errors = window_of("error[E0308]: mismatched types at src/lib.rs:42");
        assert_eq!(
            is_stagnating(&empty_window(), &empty_window(), &errors),
            Some(StagnationReason::RepeatedError)
        );
    }

    #[test]
    fn no_stagnation_when_error_changes_between_attempts() {
        let mut errors = VecDeque::with_capacity(STAGNATION_WINDOW);
        errors.push_back("error[E0308]: mismatched types".to_string());
        errors.push_back("error[E0502]: cannot borrow".to_string());
        errors.push_back("error[E0499]: cannot borrow as mutable".to_string());
        assert_eq!(is_stagnating(&empty_window(), &empty_window(), &errors), None);
    }

    #[test]
    fn tool_call_signal_checked_before_others_when_multiple_fire() {
        // Order doesn't change correctness here since any Some(...) is a
        // real stagnation — this just locks in a deterministic reason when
        // more than one signal fires in the same window, for a stable
        // user-facing message.
        let tools = window_of("edit_file(a.rs)");
        let diffs = window_of("diff-hash-abc");
        assert_eq!(
            is_stagnating(&tools, &diffs, &empty_window()),
            Some(StagnationReason::RepeatedToolCall)
        );
    }
}
