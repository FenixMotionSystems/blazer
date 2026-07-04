//! Git Worktree Management for Remote Agent Mode
//!
//! In remote mode, the agent works autonomously on a separate branch via
//! git worktrees. This keeps the main branch untouched and allows the agent
//! to freely edit, create, and delete files without risk.
//!
//! Workflow:
//! 1. User dispatches task from blazer-server: "fix the auth bug in repo X"
//! 2. WorktreeManager creates a worktree: `blazer/<task-slug>`
//! 3. Agent works in the worktree directory (all tools scoped here)
//! 4. Agent commits + optionally creates a PR
//! 5. Worktree is cleaned up (or kept for review)

use std::fmt;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------------------
// Error type
// ---------------------------------------------------------------------------

/// Errors that can occur during worktree operations.
#[derive(Debug)]
pub enum WorktreeError {
    /// Wrapper around [`std::io::Error`].
    Io(std::io::Error),
    /// Git executable could not be found or failed to start.
    GitExec(String),
    /// Git command ran but returned a non-zero exit code.
    GitFailed { args: Vec<String>, stderr: String },
}

impl From<std::io::Error> for WorktreeError {
    fn from(err: std::io::Error) -> Self {
        WorktreeError::Io(err)
    }
}

impl fmt::Display for WorktreeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WorktreeError::Io(err) => write!(f, "IO error: {err}"),
            WorktreeError::GitExec(msg) => write!(f, "Git execution error: {msg}"),
            WorktreeError::GitFailed { args, stderr } => {
                write!(f, "git {} failed: {}", args.join(" "), stderr)
            }
        }
    }
}

impl std::error::Error for WorktreeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            WorktreeError::Io(err) => Some(err),
            _ => None,
        }
    }
}

// ---------------------------------------------------------------------------
// Data types
// ---------------------------------------------------------------------------

/// Status of a worktree throughout its lifecycle.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum WorktreeStatus {
    /// The worktree is active and the agent is (or can be) working in it.
    Active,
    /// The agent finished its task inside this worktree.
    Completed,
    /// A pull request was created from the worktree branch.
    PrCreated { pr_url: String },
    /// The worktree (and optionally the branch) have been removed.
    CleanedUp,
    /// Something went wrong.
    Failed { reason: String },
}

/// Represents an active git worktree managed by Blazer.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Worktree {
    /// Branch name, e.g. `"blazer/fix-auth-bug"`.
    pub branch: String,
    /// The branch this worktree was forked from, e.g. `"main"`.
    pub base_branch: String,
    /// Filesystem path to the worktree directory.
    pub path: PathBuf,
    /// Unique session identifier that owns this worktree.
    pub session_id: String,
    /// Human-readable description of the task.
    pub task_description: String,
    /// Current lifecycle status.
    pub status: WorktreeStatus,
    /// Unix timestamp (seconds) when the worktree was created.
    pub created_at: u64,
}

/// Brief information parsed from `git worktree list --porcelain`.
#[derive(Debug, Clone, PartialEq)]
pub struct WorktreeInfo {
    /// Filesystem path of the worktree.
    pub path: PathBuf,
    /// HEAD commit hash.
    pub head: String,
    /// Branch name (if any; detached worktrees have `None`).
    pub branch: Option<String>,
}

// ---------------------------------------------------------------------------
// Helper functions
// ---------------------------------------------------------------------------

/// Create a URL-safe slug from a task description.
///
/// - Lowercased
/// - Non-alphanumeric characters replaced with `-`
/// - Consecutive dashes collapsed
/// - Leading/trailing dashes stripped
/// - Truncated to at most 50 characters (on a dash boundary when possible)
pub fn slugify(description: &str) -> String {
    let slug: String = description
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();

    // Collapse consecutive dashes.
    let mut collapsed = String::with_capacity(slug.len());
    let mut prev_dash = false;
    for c in slug.chars() {
        if c == '-' {
            if !prev_dash {
                collapsed.push('-');
            }
            prev_dash = true;
        } else {
            collapsed.push(c);
            prev_dash = false;
        }
    }

    // Trim leading/trailing dashes.
    let trimmed = collapsed.trim_matches('-');

    // Truncate to 50 chars, preferring a dash boundary.
    if trimmed.len() <= 50 {
        return trimmed.to_string();
    }

    let truncated = crate::char_safe_prefix(trimmed, 50);
    if let Some(pos) = truncated.rfind('-') {
        truncated[..pos].to_string()
    } else {
        truncated.to_string()
    }
}

/// Execute a git command in a given working directory and return stdout on
/// success or a [`WorktreeError`] on failure.
pub fn run_git(cwd: &Path, args: &[&str]) -> Result<String, WorktreeError> {
    let output = Command::new("git")
        .args(args)
        .current_dir(cwd)
        .output()
        .map_err(|e| WorktreeError::GitExec(format!("failed to run git: {e}")))?;

    if !output.status.success() {
        return Err(WorktreeError::GitFailed {
            args: args.iter().map(|s| s.to_string()).collect(),
            stderr: String::from_utf8_lossy(&output.stderr).trim().to_string(),
        });
    }

    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// Parse the output of `git worktree list --porcelain` into a vec of
/// [`WorktreeInfo`].
pub fn parse_worktree_list(output: &str) -> Result<Vec<WorktreeInfo>, WorktreeError> {
    let mut worktrees = Vec::new();
    let mut path: Option<PathBuf> = None;
    let mut head: Option<String> = None;
    let mut branch: Option<String> = None;

    for line in output.lines() {
        if line.is_empty() {
            // Blank line separates entries.
            if let Some(p) = path.take() {
                worktrees.push(WorktreeInfo {
                    path: p,
                    head: head.take().unwrap_or_default(),
                    branch: branch.take(),
                });
            }
            continue;
        }

        if let Some(p) = line.strip_prefix("worktree ") {
            path = Some(PathBuf::from(p));
        } else if let Some(h) = line.strip_prefix("HEAD ") {
            head = Some(h.to_string());
        } else if let Some(b) = line.strip_prefix("branch ") {
            // Porcelain gives full ref, e.g. refs/heads/main.
            let short = b.strip_prefix("refs/heads/").unwrap_or(b);
            branch = Some(short.to_string());
        }
        // Lines like "detached" are intentionally ignored (branch stays None).
    }

    // Handle last entry if output does not end with a blank line.
    if let Some(p) = path.take() {
        worktrees.push(WorktreeInfo {
            path: p,
            head: head.take().unwrap_or_default(),
            branch: branch.take(),
        });
    }

    Ok(worktrees)
}

// ---------------------------------------------------------------------------
// WorktreeManager
// ---------------------------------------------------------------------------

/// Manages git worktrees for autonomous agent sessions.
pub struct WorktreeManager {
    /// Path to the main repository.
    pub repo_path: PathBuf,
    /// Directory where worktrees are stored (`.blazer/worktrees/` inside the repo).
    pub worktrees_dir: PathBuf,
}

impl WorktreeManager {
    fn branch_name_for_task(task_description: &str, session_id: &str, suffix: bool) -> String {
        let slug = slugify(task_description);
        let slug = if slug.is_empty() {
            "task".to_string()
        } else {
            slug
        };
        if suffix {
            let short = session_id.chars().take(8).collect::<String>();
            format!("blazer/{slug}-{short}")
        } else {
            format!("blazer/{slug}")
        }
    }

    /// Create a new manager rooted at `repo_path`.
    ///
    /// Worktrees will be placed under `<repo_path>/.blazer/worktrees/`.
    pub fn new(repo_path: impl Into<PathBuf>) -> Self {
        let repo_path = repo_path.into();
        let worktrees_dir = repo_path.join(".blazer").join("worktrees");
        Self {
            repo_path,
            worktrees_dir,
        }
    }

    /// Create a new worktree for a task.
    ///
    /// This will:
    /// 1. Ensure the worktrees directory exists.
    /// 2. Fetch `origin/<base_branch>`.
    /// 3. Create a new git worktree on branch `blazer/<slug>` based on
    ///    `origin/<base_branch>`.
    pub fn create(
        &self,
        session_id: &str,
        task_description: &str,
        base_branch: &str,
    ) -> Result<Worktree, WorktreeError> {
        let slug = slugify(task_description);
        let slug = if slug.is_empty() {
            "task".to_string()
        } else {
            slug
        };
        let branch_name = Self::branch_name_for_task(task_description, session_id, false);
        let wt_path = self.worktrees_dir.join(&slug);

        // Ensure parent directory exists.
        std::fs::create_dir_all(&self.worktrees_dir)?;

        // Fetch the latest base branch from origin.
        run_git(&self.repo_path, &["fetch", "origin", base_branch])?;

        // Create the worktree with a new branch based on origin/<base>.
        let origin_ref = format!("origin/{base_branch}");
        let wt_path_str = wt_path.to_string_lossy().to_string();
        run_git(
            &self.repo_path,
            &[
                "worktree",
                "add",
                "-b",
                &branch_name,
                &wt_path_str,
                &origin_ref,
            ],
        )?;

        let created_at = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();

        Ok(Worktree {
            branch: branch_name,
            base_branch: base_branch.to_string(),
            path: wt_path,
            session_id: session_id.to_string(),
            task_description: task_description.to_string(),
            status: WorktreeStatus::Active,
            created_at,
        })
    }

    /// Return the current branch name for the repository, or `None` when HEAD
    /// is detached.
    pub fn current_branch(&self) -> Result<Option<String>, WorktreeError> {
        let branch = run_git(&self.repo_path, &["branch", "--show-current"])?;
        let branch = branch.trim();
        if branch.is_empty() {
            Ok(None)
        } else {
            Ok(Some(branch.to_string()))
        }
    }

    /// Create a new worktree at an explicit target path, typically under a
    /// session workspace managed by the server.
    ///
    /// Unlike [`Self::create`], this does not fetch from `origin`; it uses the
    /// provided `base_ref` directly so local-only repositories and detached HEAD
    /// states still work.
    pub fn create_at_path(
        &self,
        session_id: &str,
        task_description: &str,
        base_ref: &str,
        target_path: impl AsRef<Path>,
    ) -> Result<Worktree, WorktreeError> {
        let branch_name = Self::branch_name_for_task(task_description, session_id, true);
        let wt_path = target_path.as_ref().to_path_buf();

        if let Some(parent) = wt_path.parent() {
            std::fs::create_dir_all(parent)?;
        }

        let wt_path_str = wt_path.to_string_lossy().to_string();
        run_git(
            &self.repo_path,
            &[
                "worktree",
                "add",
                "-b",
                &branch_name,
                &wt_path_str,
                base_ref,
            ],
        )?;

        let created_at = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();

        Ok(Worktree {
            branch: branch_name,
            base_branch: base_ref.to_string(),
            path: wt_path,
            session_id: session_id.to_string(),
            task_description: task_description.to_string(),
            status: WorktreeStatus::Active,
            created_at,
        })
    }

    /// Stage all changes and commit in the worktree directory.
    ///
    /// Returns the commit hash on success.
    pub fn commit(&self, worktree: &Worktree, message: &str) -> Result<String, WorktreeError> {
        run_git(&worktree.path, &["add", "-A"])?;
        run_git(&worktree.path, &["commit", "-m", message])?;
        let hash = run_git(&worktree.path, &["rev-parse", "HEAD"])?;
        Ok(hash)
    }

    /// Push the worktree branch to `origin` with tracking set up.
    pub fn push(&self, worktree: &Worktree) -> Result<String, WorktreeError> {
        run_git(&worktree.path, &["push", "-u", "origin", &worktree.branch])
    }

    /// Return the full diff between `origin/<base_branch>` and HEAD.
    pub fn diff_from_base(&self, worktree: &Worktree) -> Result<String, WorktreeError> {
        let range = format!("origin/{}...HEAD", worktree.base_branch);
        run_git(&worktree.path, &["diff", &range])
    }

    /// Return the list of changed file paths relative to `origin/<base_branch>`.
    pub fn changed_files(&self, worktree: &Worktree) -> Result<Vec<String>, WorktreeError> {
        let range = format!("origin/{}...HEAD", worktree.base_branch);
        let output = run_git(&worktree.path, &["diff", "--name-only", &range])?;
        Ok(output
            .lines()
            .filter(|l| !l.is_empty())
            .map(|l| l.to_string())
            .collect())
    }

    /// List all worktrees known to the repository.
    pub fn list(&self) -> Result<Vec<WorktreeInfo>, WorktreeError> {
        let output = run_git(&self.repo_path, &["worktree", "list", "--porcelain"])?;
        parse_worktree_list(&output)
    }

    /// Forcefully remove a worktree (but keep the branch).
    pub fn remove(&self, worktree: &Worktree) -> Result<(), WorktreeError> {
        let wt_path_str = worktree.path.to_string_lossy().to_string();
        run_git(
            &self.repo_path,
            &["worktree", "remove", "--force", &wt_path_str],
        )?;
        Ok(())
    }

    /// Remove the worktree **and** delete the branch.
    pub fn remove_with_branch(&self, worktree: &Worktree) -> Result<(), WorktreeError> {
        self.remove(worktree)?;
        run_git(&self.repo_path, &["branch", "-D", &worktree.branch])?;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    // -- slugify tests ------------------------------------------------------

    #[test]
    fn test_slugify_basic() {
        assert_eq!(slugify("Fix the auth bug"), "fix-the-auth-bug");
    }

    #[test]
    fn test_slugify_special_chars() {
        assert_eq!(slugify("Fix: login/signup (CSRF)"), "fix-login-signup-csrf");
    }

    #[test]
    fn test_slugify_upper_case() {
        assert_eq!(slugify("UPPER CASE"), "upper-case");
    }

    #[test]
    fn test_slugify_leading_trailing_dashes() {
        assert_eq!(slugify("---hello world---"), "hello-world");
    }

    #[test]
    fn test_slugify_collapsed_dashes() {
        assert_eq!(slugify("a///b///c"), "a-b-c");
    }

    #[test]
    fn test_slugify_empty() {
        assert_eq!(slugify(""), "");
    }

    #[test]
    fn test_slugify_only_special_chars() {
        assert_eq!(slugify("---!!!---"), "");
    }

    #[test]
    fn test_slugify_truncation() {
        // Build a string longer than 50 chars of valid slug characters.
        let long = "abcdefghij-".repeat(10); // 110 chars
        let result = slugify(&long);
        assert!(
            result.len() <= 50,
            "slug should be at most 50 chars, got {}",
            result.len()
        );
        assert!(!result.ends_with('-'), "slug must not end with dash");
    }

    #[test]
    fn test_slugify_truncation_on_dash_boundary() {
        // 48 chars of 'a' + dash + "final" = 54 chars total slug
        let input = format!("{}-final", "a".repeat(48));
        let result = slugify(&input);
        // Should truncate at dash boundary: the 48 'a's
        assert!(result.len() <= 50);
        assert!(!result.ends_with('-'));
    }

    // -- parse_worktree_list tests ------------------------------------------

    #[test]
    fn test_parse_worktree_list_single() {
        let output = "\
worktree /home/user/project
HEAD abc1234567890abcdef1234567890abcdef123456
branch refs/heads/main

";
        let result = parse_worktree_list(output).unwrap();
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].path, PathBuf::from("/home/user/project"));
        assert_eq!(result[0].head, "abc1234567890abcdef1234567890abcdef123456");
        assert_eq!(result[0].branch.as_deref(), Some("main"));
    }

    #[test]
    fn test_parse_worktree_list_multiple() {
        let output = "\
worktree /home/user/project
HEAD abc1234567890abcdef1234567890abcdef123456
branch refs/heads/main

worktree /home/user/project/.blazer/worktrees/fix-auth
HEAD def4567890abcdef1234567890abcdef1234567890
branch refs/heads/blazer/fix-auth

";
        let result = parse_worktree_list(output).unwrap();
        assert_eq!(result.len(), 2);
        assert_eq!(result[0].branch.as_deref(), Some("main"));
        assert_eq!(result[1].branch.as_deref(), Some("blazer/fix-auth"));
        assert_eq!(
            result[1].path,
            PathBuf::from("/home/user/project/.blazer/worktrees/fix-auth")
        );
    }

    #[test]
    fn test_parse_worktree_list_detached() {
        let output = "\
worktree /tmp/detached
HEAD 1111111111111111111111111111111111111111
detached

";
        let result = parse_worktree_list(output).unwrap();
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].branch, None);
        assert_eq!(result[0].head, "1111111111111111111111111111111111111111");
    }

    #[test]
    fn test_parse_worktree_list_no_trailing_newline() {
        let output = "\
worktree /tmp/repo
HEAD aaa111
branch refs/heads/dev";
        let result = parse_worktree_list(output).unwrap();
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].head, "aaa111");
        assert_eq!(result[0].branch.as_deref(), Some("dev"));
    }

    #[test]
    fn test_parse_worktree_list_empty() {
        let result = parse_worktree_list("").unwrap();
        assert!(result.is_empty());
    }
}
