//! Goal Mode: the agent keeps working until an objective is verifiably met.
//!
//! Compared with Codex and Claude Code on 2026-10-31 (design-notes
//! `diseno/2026-10-31-goal-blazer-vs-codex-claude-code.md`). Kept from Blazer:
//! hard conditions, real commands whose exit code proves the work. Taken from
//! them: a judge that can answer "impossible", a continuation note that asks
//! for evidence instead of a bare "keep working" (Codex), and a goal that
//! survives a restart. No token budget (nobody knows in advance how
//! many a model needs); instead a review runs beside the work every few
//! rounds and can say "stop and rethink".

use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Goal {
    pub objective: String,
    #[serde(default)]
    pub hard_conditions: Vec<HardCondition>,
    #[serde(default)]
    pub soft_criteria: Vec<String>,
    /// RFC 3339; when the goal was activated.
    #[serde(default)]
    pub started_at: String,
    /// Completion checks that came back "not yet".
    #[serde(default)]
    pub checks: u32,
    /// What the last check or review said.
    #[serde(default)]
    pub last_reason: Option<String>,
}

/// The active goal of one session, in `<state>/goal.json`. The TUI builds a
/// new Agent for every message: without this, writing to the agent while a
/// goal ran dropped the goal.
pub struct GoalStore {
    path: PathBuf,
}

impl GoalStore {
    pub fn in_state_dir(state_dir: &Path) -> Self {
        Self {
            path: state_dir.join("goal.json"),
        }
    }

    pub fn load(&self) -> Option<Goal> {
        let text = std::fs::read_to_string(&self.path).ok()?;
        serde_json::from_str(&text).ok()
    }

    pub fn save(&self, goal: &Goal) {
        if let Some(parent) = self.path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(text) = serde_json::to_string_pretty(goal) {
            let _ = std::fs::write(&self.path, text);
        }
    }

    pub fn clear(&self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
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
    ///
    /// The command is the person's, written in the shell this machine has, so
    /// it runs in that one — the same `ShellKind` the bash tool uses. It used
    /// to be `sh -c` always, which on Windows is a program that is not there:
    /// every hard condition failed and a goal could never be met (lote 130).
    pub async fn run(&self, workspace_root: &std::path::Path) -> HardConditionResult {
        let output = tokio::time::timeout(
            std::time::Duration::from_secs(300),
            tokio::process::Command::new(crate::tools::bash::shell_program())
                .args(crate::tools::bash::non_interactive_shell_args(&self.command))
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

/// What the judge decided.
#[derive(Debug, Clone, PartialEq)]
pub enum Verdict {
    Met(String),
    NotYet(String),
    /// It can never be met as stated: the goal stops and says why.
    Impossible(String),
}

/// Largest slice of recent tool output the judge and the review read.
pub const GOAL_EVIDENCE_MAX_CHARS: usize = 12_000;

/// Keep the newest tool results, up to `GOAL_EVIDENCE_MAX_CHARS` in all.
pub fn push_evidence(evidence: &mut VecDeque<String>, block: &str) {
    evidence.push_back(block.to_string());
    while evidence.iter().map(|b| b.len()).sum::<usize>() > GOAL_EVIDENCE_MAX_CHARS
        && evidence.len() > 1
    {
        evidence.pop_front();
    }
}

pub fn evidence_text(evidence: &VecDeque<String>) -> String {
    let joined = evidence.iter().cloned().collect::<Vec<_>>().join("\n---\n");
    if joined.len() <= GOAL_EVIDENCE_MAX_CHARS {
        return joined;
    }
    let cut = joined.len() - GOAL_EVIDENCE_MAX_CHARS;
    let cut = (cut..joined.len())
        .find(|i| joined.is_char_boundary(*i))
        .unwrap_or(cut);
    format!("[… older output cut]\n{}", &joined[cut..])
}

/// One call to a provider, the whole answer as text. A system-triggered call,
/// not the `oracle_call` tool: it must never ask for approval mid-goal.
async fn ask(
    provider: &std::sync::Arc<dyn blazer_common::llm::LlmProvider>,
    system: &str,
    prompt: String,
    cancel: tokio_util::sync::CancellationToken,
) -> Result<String, String> {
    let input = blazer_common::llm::ChatInput {
        system: system.to_string(),
        messages: vec![blazer_common::llm::ChatMessage::text("user", &prompt)],
        // A one-shot judge of the goal: never resumed, so never worth a
        // conversation's slot (lote 140).
        slot_call_kind: blazer_common::llm::CallKind::Aux,
        ..Default::default()
    };
    let mut rx = provider.stream_completion(input, cancel);
    let mut response = String::new();
    while let Some(event) = rx.recv().await {
        match event {
            blazer_common::llm::StreamEvent::Token { content } => response.push_str(&content),
            blazer_common::llm::StreamEvent::Done { .. } => break,
            blazer_common::llm::StreamEvent::Error { message } => return Err(message),
            // A one-shot text call: no tool calls, no next turn to replay
            // reasoning into, and its spend is not the main turn's bill.
            blazer_common::llm::StreamEvent::ToolCalls(_)
            | blazer_common::llm::StreamEvent::ToolCallDelta { .. }
            | blazer_common::llm::StreamEvent::Reasoning(_)
            | blazer_common::llm::StreamEvent::Usage(_)
            | blazer_common::llm::StreamEvent::CacheUsage { .. }
            | blazer_common::llm::StreamEvent::CacheDiagnostics(_) => {}
        }
    }
    Ok(response)
}

/// The judge, asked whether the objective is met.
pub async fn run_goal_judge(
    judge: &std::sync::Arc<dyn blazer_common::llm::LlmProvider>,
    objective: &str,
    diff: &str,
    evidence: &str,
    agent_claim: &str,
    cancel: tokio_util::sync::CancellationToken,
) -> Verdict {
    let diff_section = if diff.trim().is_empty() {
        "(no file changes)".to_string()
    } else {
        format!("```diff\n{}\n```", diff)
    };
    let evidence_section = if evidence.trim().is_empty() {
        "(none)".to_string()
    } else {
        evidence.to_string()
    };
    let prompt = format!(
        "## Objective\n{objective}\n\n## Diff so far\n{diff_section}\n\n\
         ## Recent tool results (newest last)\n{evidence_section}\n\n\
         ## What the agent says it did\n{agent_claim}\n\n\
         Judge ONLY whether the objective is genuinely met, from the evidence above. \
         A claim with no evidence behind it is not proof. Reply with exactly one line:\n\
         - \"PASS: <why>\" if every requirement is shown to be done\n\
         - \"FAIL: <specific, actionable list of what is missing or unproven>\" if not\n\
         - \"IMPOSSIBLE: <why>\" only if it can never be met as stated"
    );
    let system = "You are a strict reviewer judging whether a task is genuinely complete. \
                  Be specific about gaps. Do not guess at things not shown to you.";
    match ask(judge, system, prompt, cancel).await {
        Ok(response) => parse_judge_verdict(&response),
        Err(message) => Verdict::NotYet(format!("judge call failed: {message}")),
    }
}

fn parse_judge_verdict(response: &str) -> Verdict {
    // The first line that carries a verdict: a model may say a word first.
    for line in response.lines() {
        let line = line.trim().trim_start_matches(['*', '-', ' ']).trim();
        if let Some(rest) = line.strip_prefix("PASS:") {
            return Verdict::Met(rest.trim().to_string());
        }
        if let Some(rest) = line.strip_prefix("FAIL:") {
            return Verdict::NotYet(rest.trim().to_string());
        }
        if let Some(rest) = line.strip_prefix("IMPOSSIBLE:") {
            return Verdict::Impossible(rest.trim().to_string());
        }
    }
    // Fail closed: an unreadable answer never declares success.
    Verdict::NotYet(format!(
        "judge response did not follow the PASS:/FAIL:/IMPOSSIBLE: format: {}",
        response.trim()
    ))
}

/// Run the hard conditions, then the judge when there is something only a
/// judge can decide: soft criteria, or no conditions at all (before, a goal
/// with neither passed at the first stop).
pub async fn check_goal_completion(
    goal: &Goal,
    workspace_root: &std::path::Path,
    judge: &std::sync::Arc<dyn blazer_common::llm::LlmProvider>,
    evidence: &str,
    agent_claim: &str,
    cancel: tokio_util::sync::CancellationToken,
) -> Verdict {
    let mut failing_hard: Vec<HardConditionResult> = Vec::new();
    for condition in &goal.hard_conditions {
        let result = condition.run(workspace_root).await;
        if !result.passed {
            failing_hard.push(result);
        }
    }
    if !failing_hard.is_empty() {
        return Verdict::NotYet(
            failing_hard
                .iter()
                .map(|r| format!("- `{}` failed:\n{}", r.command, r.output.trim()))
                .collect::<Vec<_>>()
                .join("\n\n"),
        );
    }
    if goal.soft_criteria.is_empty() && !goal.hard_conditions.is_empty() {
        return Verdict::Met("every hard condition passed".to_string());
    }
    let objective = if goal.soft_criteria.is_empty() {
        goal.objective.clone()
    } else {
        format!(
            "{}\n\nCriteria to verify:\n- {}",
            goal.objective,
            goal.soft_criteria.join("\n- ")
        )
    };
    let diff = current_git_diff(workspace_root).await;
    run_goal_judge(judge, &objective, &diff, evidence, agent_claim, cancel).await
}

/// What the agent reads when a check says "not yet": the objective whole, and
/// what proving it takes (ideas from Codex's goal continuation, our words).
pub fn continuation_note(goal: &Goal, reason: &str) -> String {
    format!(
        "[Goal check] Not yet complete:\n\n{reason}\n\n\
         This is the automated goal check, not a new message from the person. The objective:\n\
         <objective>\n{}\n</objective>\n\n\
         - Keep the whole objective. Do not shrink it to what is easy or already done.\n\
         - Work from the current state (files, command output), not from what you remember doing.\n\
         - Before you stop again, check every requirement against real evidence: run the tests, \
           read the result. Stopping without that evidence only brings you back here.\n\
         - If something outside your reach blocks you, say exactly what and stop; the check will \
           see it.",
        goal.objective
    )
}

/// The review that runs beside the work: is the agent still heading toward
/// the objective, or should it stop and rethink?
pub async fn run_goal_review(
    reviewer: std::sync::Arc<dyn blazer_common::llm::LlmProvider>,
    objective: String,
    evidence: String,
    cancel: tokio_util::sync::CancellationToken,
) -> Option<String> {
    let prompt = format!(
        "## Objective\n{objective}\n\n## The agent's latest tool results (newest last)\n{evidence}\n\n\
         Is the agent still making real progress toward the objective? Answer with one line:\n\
         - \"CONTINUE\" if it is\n\
         - \"RETHINK: <what is going wrong and what to try instead>\" if it is going in circles, \
           working on the wrong thing, or its approach cannot reach the objective"
    );
    let system = "You watch an agent's work and say when it should stop and rethink. \
                  Say RETHINK only with a concrete reason.";
    let response = ask(&reviewer, system, prompt, cancel).await.ok()?;
    response.lines().find_map(|line| {
        line.trim()
            .trim_start_matches(['*', '-', ' '])
            .strip_prefix("RETHINK:")
            .map(|r| r.trim().to_string())
    })
}

/// How many tool rounds between two reviews.
pub const GOAL_REVIEW_EVERY: u32 = 6;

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

    // The commands in these three are the Unix shell's vocabulary (`true`,
    // `echo x && false`, `cat`). They are worth keeping as they are, and they
    // say nothing about Windows, where the shell speaks another language and
    // `a_condition_runs_in_the_shell_this_machine_has` below is the test
    // (lote 130).
    #[cfg(unix)]
    #[tokio::test]
    async fn passing_command_reports_passed_true() {
        let dir = tempfile::TempDir::new().unwrap();
        let condition = HardCondition {
            command: "true".to_string(),
        };
        let result = condition.run(dir.path()).await;
        assert!(result.passed);
    }

    #[cfg(unix)]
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

    #[cfg(unix)]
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

    // The same question with a command every shell this repository runs on
    // understands, so the Windows pass of this suite proves that a hard
    // condition is executed there at all (lote 130).
    #[tokio::test]
    async fn a_condition_runs_in_the_shell_this_machine_has() {
        let dir = tempfile::TempDir::new().unwrap();
        let condition = HardCondition {
            command: "echo hola".to_string(),
        };
        let result = condition.run(dir.path()).await;
        assert!(result.passed, "{}", result.output);
        assert!(result.output.contains("hola"), "{}", result.output);
    }

    #[tokio::test]
    async fn a_failing_condition_reports_its_exit_code_as_a_failure() {
        let dir = tempfile::TempDir::new().unwrap();
        let condition = HardCondition {
            command: "exit 3".to_string(),
        };
        let result = condition.run(dir.path()).await;
        assert!(!result.passed, "{}", result.output);
    }

    // Runs everywhere: a command nothing knows fails in every shell.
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
    fn the_judge_can_pass_fail_or_call_it_impossible() {
        assert_eq!(
            parse_judge_verdict("PASS: looks complete"),
            Verdict::Met("looks complete".into())
        );
        assert_eq!(
            parse_judge_verdict("FAIL: missing the logout button"),
            Verdict::NotYet("missing the logout button".into())
        );
        assert_eq!(
            parse_judge_verdict("IMPOSSIBLE: the API was removed"),
            Verdict::Impossible("the API was removed".into())
        );
    }

    #[test]
    fn a_verdict_after_a_word_of_preamble_is_still_read() {
        assert_eq!(
            parse_judge_verdict("Looking at the evidence:\n**PASS: tests ran green"),
            Verdict::Met("tests ran green".into())
        );
    }

    #[test]
    fn an_active_goal_survives_a_new_agent() {
        let state = tempfile::TempDir::new().unwrap();
        let store = GoalStore::in_state_dir(state.path());
        assert!(store.load().is_none());
        store.save(&Goal {
            objective: "ship it".into(),
            checks: 2,
            ..Default::default()
        });
        let loaded = GoalStore::in_state_dir(state.path()).load().unwrap();
        assert_eq!(loaded.objective, "ship it");
        assert_eq!(loaded.checks, 2);
        store.clear();
        assert!(store.load().is_none());
    }

    #[test]
    fn the_evidence_keeps_the_newest_output_within_its_cap() {
        let mut evidence = VecDeque::new();
        push_evidence(&mut evidence, &"a".repeat(GOAL_EVIDENCE_MAX_CHARS));
        push_evidence(&mut evidence, "cargo test: ok");
        let text = evidence_text(&evidence);
        assert!(
            text.ends_with("cargo test: ok"),
            "{}",
            &text[text.len() - 40..]
        );
        assert!(text.len() <= GOAL_EVIDENCE_MAX_CHARS + 30);
    }

    #[test]
    fn the_continuation_note_carries_the_objective_and_asks_for_evidence() {
        let goal = Goal {
            objective: "all tests pass".into(),
            ..Default::default()
        };
        let note = continuation_note(&goal, "`cargo test` failed");
        assert!(note.contains("all tests pass") && note.contains("cargo test"));
        assert!(note.contains("evidence"));
    }
}

#[cfg(test)]
mod judge_tests {
    use super::*;
    use crate::agent::goal_judge_test_support::FakeLlmProvider;
    use std::sync::Arc;

    fn judge(response: &str) -> Arc<dyn blazer_common::llm::LlmProvider> {
        Arc::new(FakeLlmProvider {
            response: response.to_string(),
        })
    }

    #[tokio::test]
    async fn the_judge_answer_becomes_the_verdict() {
        let verdict = run_goal_judge(
            &judge("FAIL: has añadido login pero falta logout"),
            "Add OAuth login and logout",
            "+ fn login() {}",
            "",
            "I added login",
            tokio_util::sync::CancellationToken::new(),
        )
        .await;
        assert!(matches!(verdict, Verdict::NotYet(ref r) if r.contains("logout")));
    }

    #[tokio::test]
    async fn an_unparseable_answer_is_not_yet_never_met() {
        let verdict = run_goal_judge(
            &judge("the weather is nice today"),
            "Add OAuth login",
            "",
            "",
            "done",
            tokio_util::sync::CancellationToken::new(),
        )
        .await;
        assert!(matches!(verdict, Verdict::NotYet(_)));
    }

    #[tokio::test]
    async fn the_review_says_rethink_only_when_it_means_it() {
        let cancel = tokio_util::sync::CancellationToken::new();
        let rethink = run_goal_review(
            judge("RETHINK: you keep editing the wrong file"),
            "fix login".into(),
            "edit a.rs".into(),
            cancel.clone(),
        )
        .await;
        assert_eq!(rethink.as_deref(), Some("you keep editing the wrong file"));
        let fine = run_goal_review(judge("CONTINUE"), "fix login".into(), "".into(), cancel).await;
        assert!(fine.is_none());
    }
}

#[cfg(test)]
mod completion_check_tests {
    use super::*;
    use crate::agent::goal_judge_test_support::FakeLlmProvider;
    use std::sync::Arc;

    fn judge(response: &str) -> Arc<dyn blazer_common::llm::LlmProvider> {
        Arc::new(FakeLlmProvider {
            response: response.to_string(),
        })
    }

    async fn check(goal: &Goal, judge_says: &str) -> Verdict {
        let dir = tempfile::TempDir::new().unwrap();
        check_goal_completion(
            goal,
            dir.path(),
            &judge(judge_says),
            "",
            "done",
            tokio_util::sync::CancellationToken::new(),
        )
        .await
    }

    #[tokio::test]
    async fn a_failing_hard_condition_fails_without_asking_the_judge() {
        let goal = Goal {
            objective: "test".into(),
            hard_conditions: vec![HardCondition {
                command: "false".into(),
            }],
            soft_criteria: vec!["docs updated".into()],
            ..Default::default()
        };
        // A judge that would PASS: if it were asked, this would be Met.
        let verdict = check(&goal, "PASS: fine").await;
        assert!(matches!(verdict, Verdict::NotYet(ref r) if r.contains("false")));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn passing_hard_conditions_alone_are_proof_enough() {
        let goal = Goal {
            objective: "test".into(),
            hard_conditions: vec![HardCondition {
                command: "true".into(),
            }],
            ..Default::default()
        };
        assert!(matches!(check(&goal, "FAIL: no").await, Verdict::Met(_)));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn soft_criteria_go_to_the_judge_after_the_commands_pass() {
        let goal = Goal {
            objective: "Add login and logout".into(),
            hard_conditions: vec![HardCondition {
                command: "true".into(),
            }],
            soft_criteria: vec!["both login and logout exist".into()],
            ..Default::default()
        };
        let verdict = check(&goal, "FAIL: falta logout").await;
        assert!(matches!(verdict, Verdict::NotYet(ref r) if r.contains("logout")));
    }

    // Before 2026-10-31 a goal with only an objective passed at the first
    // stop, so `activate_goal` with no conditions did nothing.
    #[tokio::test]
    async fn a_goal_with_no_conditions_is_judged_not_waved_through() {
        let goal = Goal {
            objective: "the server answers on :8080".into(),
            ..Default::default()
        };
        assert!(matches!(
            check(&goal, "FAIL: nothing shows it answering").await,
            Verdict::NotYet(_)
        ));
        assert!(matches!(
            check(&goal, "IMPOSSIBLE: port 8080 is reserved").await,
            Verdict::Impossible(_)
        ));
    }
}
