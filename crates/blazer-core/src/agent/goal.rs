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

#[derive(Debug, Clone)]
pub struct JudgeVerdict {
    pub passed: bool,
    pub feedback: String,
}

/// A system-triggered bounded-context call — NOT the `OracleCall` tool
/// (that always requires human approval, even in BypassPermissions; this
/// call must never surface an approval prompt mid-unattended-goal-run).
/// Mirrors `handle_oracle_call`'s single-synthetic-message ChatInput shape
/// (crates/blazer-core/src/agent/mod.rs:1454-1621) but built fresh here
/// since that function is tool-dispatch-specific (reads tool args, bumps
/// oracle_call_count/escalation state) and none of that applies to judging.
pub async fn run_goal_judge(
    oracle: &std::sync::Arc<dyn blazer_common::llm::LlmProvider>,
    objective: &str,
    diff: &str,
    agent_claim: &str,
    cancel: tokio_util::sync::CancellationToken,
) -> JudgeVerdict {
    let diff_section = if diff.trim().is_empty() {
        "(no changes yet)".to_string()
    } else {
        format!("```diff\n{}\n```", diff)
    };

    let prompt = format!(
        "## Objective\n{}\n\n## Diff so far\n{}\n\n## What the agent claims it did\n{}\n\n\
        Judge ONLY whether the objective is genuinely met. Reply with exactly one of:\n\
        - \"PASS: <one line why>\" if it's fully done\n\
        - \"FAIL: <specific, actionable list of what's missing>\" if not",
        objective, diff_section, agent_claim
    );

    let input = blazer_common::llm::ChatInput {
        system: "You are a strict reviewer judging whether a coding task is genuinely complete. \
                 Be specific about gaps. Do not guess at things not shown to you."
            .to_string(),
        messages: vec![blazer_common::llm::ChatMessage::text("user", &prompt)],
        ..Default::default()
    };

    let mut rx = oracle.stream_completion(input, cancel);
    let mut response = String::new();
    while let Some(event) = rx.recv().await {
        match event {
            blazer_common::llm::StreamEvent::Token { content } => response.push_str(&content),
            blazer_common::llm::StreamEvent::Done { .. } => break,
            blazer_common::llm::StreamEvent::Error { message } => {
                return JudgeVerdict {
                    passed: false,
                    feedback: format!("judge call failed: {message}"),
                };
            }
            // Text protocol here — the judge never requests native tool calls.
            blazer_common::llm::StreamEvent::ToolCalls(_) => {}
            // One-shot call: there is no next turn to replay reasoning into, so
            // there is nothing to preserve it for. Same for the subscription
            // windows — the surface that shows those reads them from the main
            // turn, not from the judge.
            // Same for the cache split: the judge's spend is not on the
            // main turn's bill, so nothing here prices it.
            blazer_common::llm::StreamEvent::Reasoning(_)
            | blazer_common::llm::StreamEvent::Usage(_)
            | blazer_common::llm::StreamEvent::CacheUsage { .. } => {}
        }
    }

    parse_judge_verdict(&response)
}

fn parse_judge_verdict(response: &str) -> JudgeVerdict {
    let trimmed = response.trim();
    if let Some(rest) = trimmed.strip_prefix("PASS:") {
        JudgeVerdict {
            passed: true,
            feedback: rest.trim().to_string(),
        }
    } else if let Some(rest) = trimmed.strip_prefix("FAIL:") {
        JudgeVerdict {
            passed: false,
            feedback: rest.trim().to_string(),
        }
    } else {
        // Didn't follow the expected format — fail closed rather than
        // silently declaring success on an unparseable response.
        JudgeVerdict {
            passed: false,
            feedback: format!("judge response did not follow the PASS:/FAIL: format: {trimmed}"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct CompletionCheckResult {
    pub passed: bool,
    pub feedback: String,
}

pub async fn check_goal_completion(
    goal: &Goal,
    workspace_root: &std::path::Path,
    oracle: Option<&std::sync::Arc<dyn blazer_common::llm::LlmProvider>>,
    agent_claim: &str,
    cancel: tokio_util::sync::CancellationToken,
) -> CompletionCheckResult {
    let mut failing_hard: Vec<HardConditionResult> = Vec::new();
    for condition in &goal.hard_conditions {
        let result = condition.run(workspace_root).await;
        if !result.passed {
            failing_hard.push(result);
        }
    }

    if !failing_hard.is_empty() {
        let feedback = failing_hard
            .iter()
            .map(|r| format!("- `{}` failed:\n{}", r.command, r.output.trim()))
            .collect::<Vec<_>>()
            .join("\n\n");
        return CompletionCheckResult {
            passed: false,
            feedback,
        };
    }

    if goal.soft_criteria.is_empty() {
        return CompletionCheckResult {
            passed: true,
            feedback: String::new(),
        };
    }

    let Some(oracle) = oracle else {
        return CompletionCheckResult {
            passed: false,
            feedback: "cannot judge soft criteria: no oracle provider configured".to_string(),
        };
    };

    let diff = current_git_diff(workspace_root).await;
    let criteria_text = goal.soft_criteria.join("\n- ");
    let objective_with_criteria = format!(
        "{}\n\nSoft criteria to verify:\n- {}",
        goal.objective, criteria_text
    );

    let verdict =
        run_goal_judge(oracle, &objective_with_criteria, &diff, agent_claim, cancel).await;
    CompletionCheckResult {
        passed: verdict.passed,
        feedback: verdict.feedback,
    }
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
        assert_eq!(
            is_stagnating(&short, &empty_window(), &empty_window()),
            None
        );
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
        assert_eq!(
            is_stagnating(&tools, &empty_window(), &empty_window()),
            None
        );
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
        assert_eq!(
            is_stagnating(&empty_window(), &diffs, &empty_window()),
            None
        );
    }

    #[test]
    fn empty_diff_strings_never_count_as_stagnation() {
        // An empty diff (e.g. a read-only investigation phase making no file
        // changes yet) must not be mistaken for "stuck re-doing the same edit".
        let diffs = window_of("");
        assert_eq!(
            is_stagnating(&empty_window(), &diffs, &empty_window()),
            None
        );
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
        assert_eq!(
            is_stagnating(&empty_window(), &empty_window(), &errors),
            None
        );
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
        let condition = HardCondition {
            command: "true".to_string(),
        };
        let result = condition.run(dir.path()).await;
        assert!(result.passed);
    }

    #[tokio::test]
    async fn failing_command_reports_passed_false_with_output() {
        let dir = tempfile::TempDir::new().unwrap();
        let condition = HardCondition {
            command: "echo something-broke && false".to_string(),
        };
        let result = condition.run(dir.path()).await;
        assert!(!result.passed);
        assert!(result.output.contains("something-broke"));
    }

    #[tokio::test]
    async fn runs_in_the_given_workspace_root() {
        let dir = tempfile::TempDir::new().unwrap();
        std::fs::write(dir.path().join("marker.txt"), "present").unwrap();
        let condition = HardCondition {
            command: "cat marker.txt".to_string(),
        };
        let result = condition.run(dir.path()).await;
        assert!(result.passed);
        assert!(result.output.contains("present"));
    }

    #[tokio::test]
    async fn unknown_command_reports_passed_false_not_a_panic() {
        let dir = tempfile::TempDir::new().unwrap();
        let condition = HardCondition {
            command: "this-command-does-not-exist-anywhere".to_string(),
        };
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

    #[test]
    fn parse_judge_verdict_recognizes_pass() {
        let v = parse_judge_verdict("PASS: looks complete");
        assert!(v.passed);
        assert_eq!(v.feedback, "looks complete");
    }

    #[test]
    fn parse_judge_verdict_recognizes_fail_with_feedback() {
        let v = parse_judge_verdict("FAIL: missing the logout button");
        assert!(!v.passed);
        assert_eq!(v.feedback, "missing the logout button");
    }
}

#[cfg(test)]
mod judge_tests {
    use super::*;
    use crate::agent::goal_judge_test_support::FakeLlmProvider;
    use std::sync::Arc;

    #[tokio::test]
    async fn pass_when_the_model_says_pass() {
        let oracle: Arc<dyn blazer_common::llm::LlmProvider> = Arc::new(FakeLlmProvider {
            response: "PASS: all good".to_string(),
        });
        let verdict = run_goal_judge(
            &oracle,
            "Add OAuth login",
            "+ fn login() {}",
            "I added the login function",
            tokio_util::sync::CancellationToken::new(),
        )
        .await;
        assert!(verdict.passed);
    }

    #[tokio::test]
    async fn fail_with_feedback_when_the_model_says_fail() {
        let oracle: Arc<dyn blazer_common::llm::LlmProvider> = Arc::new(FakeLlmProvider {
            response: "FAIL: has añadido login pero falta logout".to_string(),
        });
        let verdict = run_goal_judge(
            &oracle,
            "Add OAuth login and logout",
            "+ fn login() {}",
            "I added login",
            tokio_util::sync::CancellationToken::new(),
        )
        .await;
        assert!(!verdict.passed);
        assert!(verdict.feedback.contains("logout"));
    }

    #[tokio::test]
    async fn treats_an_unparseable_response_as_a_fail_not_a_panic() {
        let oracle: Arc<dyn blazer_common::llm::LlmProvider> = Arc::new(FakeLlmProvider {
            response: "the weather is nice today".to_string(),
        });
        let verdict = run_goal_judge(
            &oracle,
            "Add OAuth login",
            "",
            "done",
            tokio_util::sync::CancellationToken::new(),
        )
        .await;
        assert!(!verdict.passed);
    }
}

#[cfg(test)]
mod completion_check_tests {
    use super::*;
    use crate::agent::goal_judge_test_support::FakeLlmProvider;
    use std::sync::Arc;

    #[tokio::test]
    async fn fails_immediately_on_a_failing_hard_condition_without_calling_the_judge() {
        let dir = tempfile::TempDir::new().unwrap();
        let goal = Goal {
            objective: "test".to_string(),
            hard_conditions: vec![HardCondition {
                command: "false".to_string(),
            }],
            soft_criteria: vec!["docs updated".to_string()],
        };
        // A judge that would always PASS — if it got called, this test
        // would still pass, which is exactly the bug this test catches.
        let oracle: Arc<dyn blazer_common::llm::LlmProvider> = Arc::new(FakeLlmProvider {
            response: "PASS: fine".to_string(),
        });

        let result = check_goal_completion(
            &goal,
            dir.path(),
            Some(&oracle),
            "done",
            tokio_util::sync::CancellationToken::new(),
        )
        .await;

        assert!(!result.passed);
        assert!(result.feedback.contains("false"));
    }

    #[tokio::test]
    async fn passes_when_hard_conditions_pass_and_there_are_no_soft_criteria() {
        let dir = tempfile::TempDir::new().unwrap();
        let goal = Goal {
            objective: "test".to_string(),
            hard_conditions: vec![HardCondition {
                command: "true".to_string(),
            }],
            soft_criteria: vec![],
        };
        let result = check_goal_completion(
            &goal,
            dir.path(),
            None,
            "done",
            tokio_util::sync::CancellationToken::new(),
        )
        .await;
        assert!(result.passed);
    }

    #[tokio::test]
    async fn runs_the_judge_when_hard_conditions_pass_and_soft_criteria_exist() {
        let dir = tempfile::TempDir::new().unwrap();
        let goal = Goal {
            objective: "Add login and logout".to_string(),
            hard_conditions: vec![HardCondition {
                command: "true".to_string(),
            }],
            soft_criteria: vec!["both login and logout exist".to_string()],
        };
        let oracle: Arc<dyn blazer_common::llm::LlmProvider> = Arc::new(FakeLlmProvider {
            response: "FAIL: falta logout".to_string(),
        });

        let result = check_goal_completion(
            &goal,
            dir.path(),
            Some(&oracle),
            "added login",
            tokio_util::sync::CancellationToken::new(),
        )
        .await;

        assert!(!result.passed);
        assert!(result.feedback.contains("logout"));
    }

    #[tokio::test]
    async fn no_oracle_configured_with_soft_criteria_fails_closed() {
        // Soft criteria exist but there's no oracle_provider configured —
        // must not silently skip judging and declare success.
        let dir = tempfile::TempDir::new().unwrap();
        let goal = Goal {
            objective: "test".to_string(),
            hard_conditions: vec![],
            soft_criteria: vec!["docs updated".to_string()],
        };
        let result = check_goal_completion(
            &goal,
            dir.path(),
            None,
            "done",
            tokio_util::sync::CancellationToken::new(),
        )
        .await;
        assert!(!result.passed);
        assert!(result.feedback.to_lowercase().contains("oracle"));
    }
}
