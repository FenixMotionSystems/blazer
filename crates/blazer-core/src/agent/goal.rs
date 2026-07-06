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

#[derive(Debug, Clone)]
pub struct HardConditionResult {
    pub passed: bool,
    pub command: String,
    pub output: String,
}

impl HardCondition {
    /// Runs the command for real in `workspace_root`. Pass = exit code 0.
    /// A 5-minute timeout mirrors this crate's existing bash-tool convention
    /// (`crates/blazer-core/src/tools/bash.rs`) rather than inventing a new one.
    pub async fn run(&self, workspace_root: &std::path::Path) -> HardConditionResult {
        let output = tokio::time::timeout(
            std::time::Duration::from_secs(300),
            tokio::process::Command::new("sh")
                .arg("-c")
                .arg(&self.command)
                .current_dir(workspace_root)
                .output(),
        )
        .await;

        match output {
            Ok(Ok(output)) => {
                let stdout = String::from_utf8_lossy(&output.stdout);
                let stderr = String::from_utf8_lossy(&output.stderr);
                let combined = format!("{}{}", stdout, stderr);
                HardConditionResult {
                    passed: output.status.success(),
                    command: self.command.clone(),
                    output: combined,
                }
            }
            Ok(Err(e)) => HardConditionResult {
                passed: false,
                command: self.command.clone(),
                output: format!("failed to spawn command: {e}"),
            },
            Err(_) => HardConditionResult {
                passed: false,
                command: self.command.clone(),
                output: "command timed out after 300s".to_string(),
            },
        }
    }
}

/// The current working-tree diff (staged + unstaged) as text, or an empty
/// string if `workspace_root` isn't a git repo or the command fails. Used
/// both as the stagnation detector's "has the diff changed" fingerprint and
/// as the judge's "here's what changed" input — one utility, two consumers,
/// deliberately not two separate diff mechanisms.
pub async fn current_git_diff(workspace_root: &std::path::Path) -> String {
    let output = tokio::process::Command::new("git")
        .args(["diff", "HEAD"])
        .current_dir(workspace_root)
        .output()
        .await;

    match output {
        Ok(output) if output.status.success() => {
            String::from_utf8_lossy(&output.stdout).to_string()
        }
        _ => String::new(),
    }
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

    #[tokio::test]
    async fn passing_command_reports_passed_true() {
        let dir = tempfile::TempDir::new().unwrap();
        let condition = HardCondition { command: "true".to_string() };
        let result = condition.run(dir.path()).await;
        assert!(result.passed);
    }

    #[tokio::test]
    async fn failing_command_reports_passed_false_with_output() {
        let dir = tempfile::TempDir::new().unwrap();
        let condition = HardCondition { command: "echo something-broke && false".to_string() };
        let result = condition.run(dir.path()).await;
        assert!(!result.passed);
        assert!(result.output.contains("something-broke"));
    }

    #[tokio::test]
    async fn runs_in_the_given_workspace_root() {
        let dir = tempfile::TempDir::new().unwrap();
        std::fs::write(dir.path().join("marker.txt"), "present").unwrap();
        let condition = HardCondition { command: "cat marker.txt".to_string() };
        let result = condition.run(dir.path()).await;
        assert!(result.passed);
        assert!(result.output.contains("present"));
    }

    #[tokio::test]
    async fn unknown_command_reports_passed_false_not_a_panic() {
        let dir = tempfile::TempDir::new().unwrap();
        let condition = HardCondition { command: "this-command-does-not-exist-anywhere".to_string() };
        let result = condition.run(dir.path()).await;
        assert!(!result.passed);
    }

    #[tokio::test]
    async fn empty_string_when_directory_is_not_a_git_repo() {
        let dir = tempfile::TempDir::new().unwrap();
        assert_eq!(current_git_diff(dir.path()).await, "");
    }

    #[tokio::test]
    async fn empty_string_for_a_clean_git_repo() {
        let dir = tempfile::TempDir::new().unwrap();
        run_git(dir.path(), &["init"]).await;
        run_git(dir.path(), &["config", "user.email", "test@test.com"]).await;
        run_git(dir.path(), &["config", "user.name", "Test"]).await;
        std::fs::write(dir.path().join("a.txt"), "hello").unwrap();
        run_git(dir.path(), &["add", "."]).await;
        run_git(dir.path(), &["commit", "-m", "init"]).await;

        assert_eq!(current_git_diff(dir.path()).await, "");
    }

    #[tokio::test]
    async fn non_empty_diff_for_uncommitted_changes() {
        let dir = tempfile::TempDir::new().unwrap();
        run_git(dir.path(), &["init"]).await;
        run_git(dir.path(), &["config", "user.email", "test@test.com"]).await;
        run_git(dir.path(), &["config", "user.name", "Test"]).await;
        std::fs::write(dir.path().join("a.txt"), "hello").unwrap();
        run_git(dir.path(), &["add", "."]).await;
        run_git(dir.path(), &["commit", "-m", "init"]).await;

        std::fs::write(dir.path().join("a.txt"), "hello world").unwrap();

        let diff = current_git_diff(dir.path()).await;
        assert!(diff.contains("hello world"));
    }

    /// Test-only helper — not part of the module's public API.
    async fn run_git(dir: &std::path::Path, args: &[&str]) {
        tokio::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .output()
            .await
            .expect("git command should run");
    }
}
