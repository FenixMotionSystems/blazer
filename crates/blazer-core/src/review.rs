//! `/review`: the reviewer's brief, and the reading of the repository's diff
//! that it reviews.
//!
//! A review is a side call: the surface that owns the conversation collects
//! what changed, asks a model once, and puts the answer in the chat. Codex and
//! opencode spell this order `/review`; Javiju asked for it on 03-12 (block A,
//! point 4) and explicitly *not* for `/init`.
//!
//! What is collected is the uncommitted work — the staged half, the unstaged
//! half and the names of the untracked files, which carry no diff at all — and
//! when there is none of it, the last commit: a clean tree still has something
//! to review, and a person who types `/review` on a clean tree wants a second
//! pair of eyes on what they just committed.
//!
//! Nothing here calls a model or knows where the answer goes.

use std::path::Path;

/// Room for a real review: findings with a file, a line, a severity and the
/// scenario that breaks. `/no_think` is a request, not a guarantee — a model
/// that reasons first spends part of this before writing, and a cap that cuts
/// the third finding in half is worse than no cap at all.
pub const REVIEW_MAX_TOKENS: u32 = 4096;

/// How much of the diff the side call may carry, in characters (~30k tokens).
///
/// It is a bound, not a target: a big change is exactly what needs reviewing,
/// and the model is told, in the diff itself, when it is not seeing all of it.
pub const REVIEW_DIFF_BUDGET: usize = 120_000;

/// The reviewer's system prompt. Ours, not a copy: codex's rubric and
/// opencode's `review.txt` say the same three things this does — bugs first,
/// be certain before calling something a bug, and say so when you are not —
/// and this one adds the order and the shape of the answer.
pub const REVIEW_SYSTEM: &str = "You review a code change before it is committed. You get a diff and \
the shape of it, and nothing else: you do not have the files, so judge what \
the diff shows and say plainly when the surrounding code would decide the \
question and you cannot see it.\n\
\n\
What to look for, in this order:\n\
1. Bugs. Wrong conditions, missing guards, off-by-one, unreachable paths, \
empty or huge input, races, errors that are swallowed or thrown where nobody \
catches them, injection and leaked secrets. A bug you name has to be one: \
show the input or the state that makes it break, and if you cannot, write \
«I'm not sure about X» instead of flagging it. Only what this change \
introduces — code that was already there is not a finding.\n\
2. Fit. Does it use the patterns, the abstractions and the vocabulary of the \
code around it? Name the existing thing it should have used, if there is one.\n\
3. Behaviour. What changes for the person using it: a different answer, a new \
request, a file gone, a turn that now costs more. Say it even when it looks \
intentional.\n\
\n\
Do not be a zealot about style. Formatting, naming and «could be shorter» \
are not findings unless they hide a defect or break a rule the repository \
wrote down.\n\
\n\
One finding per paragraph, most severe first, each like this:\n\
path/to/file.rs:120 — high: what goes wrong, and the input or the state that \
makes it go wrong.\n\
When the diff does not tell you the line, cite the file and the function.\n\
\n\
If there is nothing worth flagging, say that in one sentence and what you \
checked. Close with at most two sentences on what you would do next. Be \
matter-of-fact: no praise, no apology, no summary of the diff, no restating \
the code you were shown.\n\
\n\
Write the review in the language of the request. This request is in English.";

/// What the model is looking at, which decides what the prompt asks for and
/// what the message says when it lands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReviewTarget {
    /// The uncommitted work: staged, unstaged and the untracked files.
    Working,
    /// The last commit, because the working tree had nothing in it.
    LastCommit,
}

impl ReviewTarget {
    /// How the target is named in English, for the prompt.
    pub fn as_str(self) -> &'static str {
        match self {
            ReviewTarget::Working => "the uncommitted changes",
            ReviewTarget::LastCommit => "the last commit",
        }
    }
}

/// What `collect_diff` found, ready for [`review_prompt`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CollectedDiff {
    pub target: ReviewTarget,
    /// The diff itself, or — when the change is over [`REVIEW_DIFF_BUDGET`] —
    /// its head, closed with a line that says the rest is missing.
    pub diff: String,
    /// `git show --stat` of a commit: the files and how much moved, before the
    /// detail. Empty for the working tree, whose diff already opens every file
    /// with its own header.
    pub stat: String,
    /// Whether `diff` was cut. The text says so; this is for callers that want
    /// to say it too.
    pub cut: bool,
}

/// Read what is worth reviewing in `dir`: the uncommitted work, or the last
/// commit when the tree is clean.
///
/// The four `git` calls are the ones a reviewer would run by hand
/// (`status --porcelain`, `diff`, `diff --cached`, and `show` when all of them
/// come back empty). Synchronous on purpose: the caller hands it to a blocking
/// thread, and a TUI that runs `git diff` on a large tree on its own event
/// thread freezes for exactly as long as the diff takes.
pub fn collect_diff(dir: &Path) -> Result<CollectedDiff, String> {
    let status = run_git(dir, &["status", "--porcelain"]).map_err(|error| {
        format!("cannot read the state of {}: {error}", dir.display())
    })?;
    let unstaged = run_git(dir, &["diff", "--no-color"])?;
    let staged = run_git(dir, &["diff", "--cached", "--no-color"])?;
    let untracked: Vec<&str> = status
        .lines()
        .filter_map(|line| line.strip_prefix("?? "))
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .collect();

    if staged.trim().is_empty() && unstaged.trim().is_empty() && untracked.is_empty() {
        // A clean tree with no commit is the one case with nothing to show:
        // `git show HEAD` fails there, and saying «clean» would be a lie.
        let stat = run_git(dir, &["show", "--stat", "--no-color", "HEAD"])
            .map_err(|error| format!("nothing to review: the working tree is clean and {error}"))?;
        let diff = run_git(dir, &["show", "--format=", "--no-color", "HEAD"])?;
        return Ok(assemble(ReviewTarget::LastCommit, stat, diff));
    }

    let mut text = String::new();
    if !untracked.is_empty() {
        // A new file has no diff to read: the model has to know the file is
        // there, and that its content is not in what it was given.
        text.push_str("Untracked files (new, so their content is not below):\n");
        for path in untracked {
            text.push_str("  ");
            text.push_str(path);
            text.push('\n');
        }
    }
    if !staged.trim().is_empty() {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str("Staged changes:\n");
        text.push_str(&staged);
        if !staged.ends_with('\n') {
            text.push('\n');
        }
    }
    if !unstaged.trim().is_empty() {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str("Unstaged changes:\n");
        text.push_str(&unstaged);
    }
    // No stat for the working tree: each file already opens with its own
    // `diff --git` header, so a `--stat` in front of it would be a second copy
    // of the same list. A commit's stat earns its place because the message of
    // that commit is the one thing the diff does not carry.
    Ok(assemble(ReviewTarget::Working, String::new(), text))
}

/// The prompt the side call is asked with: what to review, the shape of it,
/// then the diff. Never empty — a call that carries nothing gets a review of
/// nothing, which is worse than an error.
pub fn review_prompt(target: ReviewTarget, diff: &str, stat: &str) -> String {
    let mut prompt = String::new();
    match target {
        ReviewTarget::Working => prompt.push_str(
            "Review the uncommitted changes of this repository: the staged ones, \
             the unstaged ones and the untracked files that are named but whose \
             content is not here.",
        ),
        ReviewTarget::LastCommit => prompt.push_str(
            "Review the last commit of this repository. The working tree is clean, \
             so it is the only change there is.",
        ),
    }
    if !stat.trim().is_empty() {
        prompt.push_str("\n\nShape of the change:\n");
        prompt.push_str(stat.trim_end());
    }
    prompt.push_str("\n\nDiff:\n");
    prompt.push_str(diff.trim_end());
    prompt.push('\n');
    prompt
}

/// Close a collection: the diff cut to the budget when it does not fit.
fn assemble(target: ReviewTarget, stat: String, text: String) -> CollectedDiff {
    let (diff, cut) = cut_to_budget(text, REVIEW_DIFF_BUDGET);
    CollectedDiff {
        target,
        diff,
        stat,
        cut,
    }
}

/// The head of `text` that fits `budget` characters (on a char boundary), with
/// a closing line that says the rest is missing.
///
/// A reviewer that believes it read everything praises code it never saw, so
/// the cut is part of the diff, not a note the caller may forget.
fn cut_to_budget(text: String, budget: usize) -> (String, bool) {
    let total = text.chars().count();
    if total <= budget {
        return (text, false);
    }
    let mut kept: String = text.chars().take(budget).collect();
    kept.push_str(&format!(
        "\n\n[diff cut: the change is {total} characters long and only the first \
         {budget} are here. Say so when a finding needs what you cannot see.]"
    ));
    (kept, true)
}

/// `git -C dir <args>`, with the error git printed when it fails.
fn run_git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .map_err(|error| format!("git did not run: {error}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(format!("git {}: {stderr}", args.join(" ")));
    }
    Ok(String::from_utf8_lossy(&output.stdout).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every git call in these tests runs with its own identity and without
    /// the machine's config: a `commit.gpgsign` or a missing `user.email` in
    /// somebody's global file must not turn a review test red.
    fn git(dir: &Path, args: &[&str]) -> std::process::Output {
        std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(["-c", "commit.gpgsign=false", "-c", "tag.gpgsign=false"])
            .args(args)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .output()
            .expect("git runs")
    }

    fn run(dir: &Path, args: &[&str]) {
        let out = git(dir, args);
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    fn git_available() -> bool {
        std::process::Command::new("git")
            .arg("--version")
            .output()
            .map(|out| out.status.success())
            .unwrap_or(false)
    }

    /// A repository with one commit holding `a.txt` = "v1". `None` when this
    /// machine has no git: the suite runs in places that have none.
    fn repo() -> Option<tempfile::TempDir> {
        if !git_available() {
            return None;
        }
        let dir = tempfile::tempdir().unwrap();
        run(dir.path(), &["init", "-q"]);
        std::fs::write(dir.path().join("a.txt"), "v1\n").unwrap();
        run(dir.path(), &["add", "a.txt"]);
        run(dir.path(), &["commit", "-q", "-m", "uno"]);
        Some(dir)
    }

    // ---- what is collected ------------------------------------------------

    /// The case the order exists for: a half staged, a half not, and a file
    /// nobody added yet. All three have to reach the model, and the target has
    /// to say it is the working tree — not the last commit.
    #[test]
    fn a_dirty_tree_carries_both_halves_and_the_untracked_names() {
        let Some(dir) = repo() else { return };
        std::fs::write(dir.path().join("a.txt"), "v2 unstaged\n").unwrap();
        std::fs::write(dir.path().join("b.txt"), "b new\n").unwrap();
        run(dir.path(), &["add", "b.txt"]);
        std::fs::write(dir.path().join("b.txt"), "b new and touched\n").unwrap();
        std::fs::write(dir.path().join("nota.txt"), "sin añadir\n").unwrap();

        let collected = collect_diff(dir.path()).expect("a repo with changes reviews");
        assert_eq!(collected.target, ReviewTarget::Working);
        let text = &collected.diff;
        assert!(
            text.contains("v2 unstaged"),
            "the unstaged half is missing: {text}"
        );
        assert!(
            text.contains("b new"),
            "the staged half is missing: {text}"
        );
        assert!(
            text.contains("nota.txt"),
            "the untracked file is missing: {text}"
        );
        assert!(!collected.cut, "nothing was cut, nothing to announce");
    }

    /// Only staged work is still work: the target is the working tree, and the
    /// unstaged section must not appear out of nowhere.
    #[test]
    fn staged_only_is_the_working_target() {
        let Some(dir) = repo() else { return };
        std::fs::write(dir.path().join("c.txt"), "c\n").unwrap();
        run(dir.path(), &["add", "c.txt"]);

        let collected = collect_diff(dir.path()).expect("a staged file reviews");
        assert_eq!(collected.target, ReviewTarget::Working);
        assert!(collected.diff.contains("c.txt"), "{}", collected.diff);
        assert!(
            !collected.diff.contains("Unstaged changes"),
            "there is no unstaged half: {}",
            collected.diff
        );
    }

    /// A new file has no diff, so its name is all the model can be given — and
    /// a tree with only that is still a tree with something to review.
    #[test]
    fn untracked_only_names_the_files_and_stays_on_the_working_target() {
        let Some(dir) = repo() else { return };
        std::fs::write(dir.path().join("suelto.rs"), "fn main() {}\n").unwrap();

        let collected = collect_diff(dir.path()).expect("an untracked file reviews");
        assert_eq!(collected.target, ReviewTarget::Working);
        assert!(
            collected.diff.contains("suelto.rs"),
            "{}",
            collected.diff
        );
    }

    /// A clean tree is not "nothing to review": it is the commit that just
    /// went in, with its message and its diff.
    #[test]
    fn a_clean_tree_reviews_the_last_commit() {
        let Some(dir) = repo() else { return };

        let collected = collect_diff(dir.path()).expect("a clean tree reviews the commit");
        assert_eq!(collected.target, ReviewTarget::LastCommit);
        assert!(
            collected.stat.contains("a.txt"),
            "the stat names the files the commit touched: {}",
            collected.stat
        );
        assert!(
            collected.diff.contains("+v1"),
            "the commit's diff is missing: {}",
            collected.diff
        );
        assert!(
            !collected.diff.contains("commit "),
            "the message belongs to the stat, not to the diff: {}",
            collected.diff
        );
    }

    /// git localizes its own stderr (this machine's is in Spanish), so the
    /// test pins what is OUR text: that the failure names the folder it could
    /// not read and carries git's own words through.
    #[test]
    fn a_folder_that_is_not_a_repository_is_an_error_that_says_so() {
        if !git_available() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let error = collect_diff(dir.path()).expect_err("there is nothing to review");
        assert!(
            error.contains("cannot read the state of"),
            "the error has to say what it was doing: {error}"
        );
        assert!(
            error.contains(&dir.path().display().to_string()),
            "and where: {error}"
        );
        assert!(
            error.contains("git status --porcelain"),
            "and what git said: {error}"
        );
    }

    /// The one clean case with nothing behind it: no commit yet, no change.
    #[test]
    fn a_repository_with_no_commit_and_nothing_uncommitted_is_an_error() {
        if !git_available() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        run(dir.path(), &["init", "-q"]);
        let error = collect_diff(dir.path()).expect_err("a fresh repo has nothing to review");
        assert!(
            error.contains("nothing to review"),
            "the error has to say there is nothing: {error}"
        );
    }

    /// A diff nobody can fit is cut, and the text says so: a model that
    /// believes it read everything praises code it never saw.
    #[test]
    fn a_change_over_the_budget_is_cut_and_says_so() {
        let Some(dir) = repo() else { return };
        let big = "linea de relleno\n".repeat(REVIEW_DIFF_BUDGET / 8);
        std::fs::write(dir.path().join("a.txt"), big).unwrap();

        let collected = collect_diff(dir.path()).expect("a huge diff still reviews");
        assert!(collected.cut, "the text is over the budget");
        assert!(
            collected.diff.chars().count() < REVIEW_DIFF_BUDGET + 600,
            "the cut keeps the budget: {}",
            collected.diff.chars().count()
        );
        let tail: String = {
            let chars: Vec<char> = collected.diff.chars().collect();
            chars[chars.len().saturating_sub(220)..].iter().collect()
        };
        assert!(
            collected.diff.contains("diff cut"),
            "the model must be told it is not seeing everything: {tail}"
        );
    }

    // ---- the prompt ------------------------------------------------------

    /// The prompt names what is being reviewed and carries the diff. It is not
    /// allowed to be a polite request with nothing in it.
    #[test]
    fn the_prompt_names_the_target_and_carries_the_diff() {
        let prompt = review_prompt(
            ReviewTarget::Working,
            "diff --git a/a.txt b/a.txt\n+fila nueva\n",
            " a.txt | 1 +",
        );
        assert!(prompt.contains("uncommitted"), "{prompt}");
        assert!(prompt.contains("+fila nueva"), "{prompt}");
        assert!(prompt.contains(" a.txt | 1 +"), "{prompt}");
        assert!(
            prompt.len() > "+fila nueva".len() + 40,
            "an empty shell of a prompt: {prompt}"
        );

        let commit = review_prompt(ReviewTarget::LastCommit, "+v1\n", "a.txt | 1 +");
        assert!(commit.contains("last commit"), "{commit}");
        assert!(commit.contains("+v1"), "{commit}");
    }

    /// The reviewer is told the things that keep a review useful: bugs first,
    /// certainty before an accusation, a place and a severity per finding, and
    /// no flattery. Written out here so a rewrite that loses one of them fails
    /// instead of quietly changing what `/review` is.
    #[test]
    fn the_system_prompt_keeps_the_rules_a_review_is_worth() {
        let rules = [
            "Bugs",
            "I'm not sure about X",
            "high:",
            "Fit",
            "Behaviour",
            "zealot about style",
            "path/to/file.rs:120",
            "no praise",
        ];
        for rule in rules {
            assert!(
                REVIEW_SYSTEM.contains(rule),
                "the reviewer's brief lost «{rule}»"
            );
        }
    }

    /// 4 096 is a review with findings in it; a smaller cap cuts the third one
    /// in half, and 120 000 characters is what a real change takes.
    #[test]
    fn the_budgets_are_what_a_change_needs() {
        assert!(REVIEW_MAX_TOKENS >= 2048, "{REVIEW_MAX_TOKENS}");
        assert!(REVIEW_DIFF_BUDGET >= 60_000, "{REVIEW_DIFF_BUDGET}");
    }
}
