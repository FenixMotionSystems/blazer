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
    /// The folder is not inside a git repository (encargo 272).
    NotARepo(PathBuf),
    /// The requested worktree name is not a single folder name (encargo 272).
    InvalidName(String),
    /// The target path already exists: an existing worktree is never reused
    /// and never overwritten (encargo 272).
    AlreadyExists(PathBuf),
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
            WorktreeError::NotARepo(path) => {
                write!(f, "not a git repository: {}", path.display())
            }
            WorktreeError::InvalidName(name) => {
                write!(f, "invalid worktree name {name:?}: a single folder name")
            }
            WorktreeError::AlreadyExists(path) => write!(
                f,
                "a worktree already exists at {}: it is never reused or overwritten",
                path.display()
            ),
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

/// The git worktree a folder belongs to: `git rev-parse --show-toplevel`,
/// canonicalized so two spellings of one folder compare equal.
///
/// `None` outside a git repository. That is the answer the shared-folder
/// notice needs: outside git there is no worktree to step on, and two
/// worktrees of one repository have two different roots, so they never
/// warn each other.
pub fn worktree_root(dir: &Path) -> Option<PathBuf> {
    let out = Command::new("git")
        .args(["rev-parse", "--show-toplevel"])
        .current_dir(dir)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let raw = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if raw.is_empty() {
        return None;
    }
    let path = PathBuf::from(raw);
    Some(path.canonicalize().unwrap_or(path))
}

/// A worktree of one's own, created on request (encargo 272): outside the
/// repository, under Blazer's base folder, on a branch of its own from the
/// current HEAD. Nothing existing is ever reused or overwritten, and nothing
/// is deleted when the agent finishes — the path is reported so it is not
/// forgotten.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnWorktree {
    /// The worktree directory, `<base>/<repo>/<name>`.
    pub path: PathBuf,
    /// The branch the worktree was created on, from the origin's HEAD.
    pub branch: String,
    /// The origin had unsaved changes when the worktree was created. They
    /// stay in the origin and do not travel to the worktree; the answer says
    /// so.
    pub origin_dirty: bool,
}

/// Create a worktree of one's own for `name`, at `base_dir/<repo>/<name>`,
/// on branch `blazer/<name>` from the current HEAD of the repository that
/// holds `dir` (any folder inside it will do).
///
/// The errors are clear and never destructive: a folder outside git
/// ([`WorktreeError::NotARepo`]), a name that is not a single folder name
/// ([`WorktreeError::InvalidName`]) and a target that already exists
/// ([`WorktreeError::AlreadyExists`]).
pub fn create_own_worktree(
    dir: &Path,
    base_dir: &Path,
    name: &str,
) -> Result<OwnWorktree, WorktreeError> {
    let name = name.trim();
    if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\\']) {
        return Err(WorktreeError::InvalidName(name.to_string()));
    }
    let root = worktree_root(dir).ok_or_else(|| WorktreeError::NotARepo(dir.to_path_buf()))?;
    let repo_name = root
        .file_name()
        .map(|folder| folder.to_string_lossy().to_string())
        .unwrap_or_else(|| "repo".to_string());
    let target = base_dir.join(&repo_name).join(name);
    if target.exists() {
        return Err(WorktreeError::AlreadyExists(target));
    }
    let branch = format!("blazer/{name}");
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let target_str = target.to_string_lossy().to_string();
    run_git(
        &root,
        &["worktree", "add", "-b", &branch, &target_str, "HEAD"],
    )?;
    // Unsaved changes in the origin are reported, not moved: they stay where
    // they are and do not travel to the new worktree.
    let status = run_git(&root, &["status", "--porcelain"])?;
    Ok(OwnWorktree {
        path: target,
        branch,
        origin_dirty: !status.is_empty(),
    })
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

    // -- git helpers for the worktree tests (encargo 272) -------------------

    /// Every git call in these tests runs with its own identity and without
    /// the machine's config: a `commit.gpgsign` or a missing `user.email` in
    /// somebody's global file must not turn a worktree test red.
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

    fn run_ok(dir: &Path, args: &[&str]) {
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
        run_ok(dir.path(), &["init", "-q"]);
        std::fs::write(dir.path().join("a.txt"), "v1\n").unwrap();
        run_ok(dir.path(), &["add", "a.txt"]);
        run_ok(dir.path(), &["commit", "-q", "-m", "uno"]);
        Some(dir)
    }

    // -- worktree_root and create_own_worktree (encargo 272) ----------------

    #[test]
    fn the_root_of_a_subfolder_is_the_worktree_root() {
        let Some(dir) = repo() else { return };
        let sub = dir.path().join("a").join("b");
        std::fs::create_dir_all(&sub).unwrap();
        let root = worktree_root(&sub).expect("inside a repo");
        assert_eq!(root, dir.path().canonicalize().unwrap());
    }

    #[test]
    fn outside_git_there_is_no_root() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(worktree_root(dir.path()), None);
    }

    #[test]
    fn two_worktrees_of_one_repo_have_two_roots() {
        let Some(dir) = repo() else { return };
        let holder = tempfile::tempdir().unwrap();
        let other = holder.path().join("other");
        run_ok(
            dir.path(),
            &[
                "worktree",
                "add",
                "-b",
                "blazer/other",
                &other.to_string_lossy(),
                "HEAD",
            ],
        );
        let root_a = worktree_root(dir.path()).expect("the main worktree");
        let root_b = worktree_root(&other).expect("the second worktree");
        assert_ne!(root_a, root_b, "two worktrees do not step on each other");
        // A subfolder of each still maps to its own worktree's root.
        let sub_b = other.join("deep");
        std::fs::create_dir_all(&sub_b).unwrap();
        assert_eq!(worktree_root(&sub_b).expect("subfolder"), root_b);
    }

    #[test]
    fn an_own_worktree_is_created_outside_the_repo_with_its_own_branch() {
        let Some(dir) = repo() else { return };
        let base = tempfile::tempdir().unwrap();
        let wt = create_own_worktree(dir.path(), base.path(), "fix-auth").expect("created");
        assert!(
            wt.path.starts_with(base.path()),
            "outside the repo, under the base folder: {}",
            wt.path.display()
        );
        assert!(!wt.path.starts_with(dir.path()));
        assert_eq!(wt.branch, "blazer/fix-auth");
        // The branch starts at the origin's current HEAD.
        let head = run_git(dir.path(), &["rev-parse", "HEAD"]).expect("head");
        let branch_head = run_git(&wt.path, &["rev-parse", "HEAD"]).expect("branch head");
        assert_eq!(head, branch_head);
        // Git knows the worktree, and nothing was cleaned up behind our back.
        let list = run_git(dir.path(), &["worktree", "list"]).expect("list");
        assert!(list.contains("fix-auth"), "{list}");
        assert!(wt.path.is_dir(), "the worktree is kept, not deleted");
    }

    #[test]
    fn a_repeated_name_is_refused_and_nothing_is_overwritten() {
        let Some(dir) = repo() else { return };
        let base = tempfile::tempdir().unwrap();
        let first = create_own_worktree(dir.path(), base.path(), "fix").expect("first");
        std::fs::write(first.path.join("mine.txt"), "work").unwrap();
        let err = create_own_worktree(dir.path(), base.path(), "fix").unwrap_err();
        assert!(
            matches!(err, WorktreeError::AlreadyExists(_)),
            "{err:?}"
        );
        assert!(
            first.path.join("mine.txt").exists(),
            "the existing worktree is never overwritten"
        );
    }

    #[test]
    fn a_folder_without_git_is_a_clear_error() {
        let dir = tempfile::tempdir().unwrap();
        let base = tempfile::tempdir().unwrap();
        let err = create_own_worktree(dir.path(), base.path(), "fix").unwrap_err();
        assert!(matches!(err, WorktreeError::NotARepo(_)), "{err:?}");
    }

    #[test]
    fn a_name_that_is_not_a_folder_name_is_refused() {
        let Some(dir) = repo() else { return };
        let base = tempfile::tempdir().unwrap();
        for bad in ["", "   ", "a/b", "a\\b", "..", "."] {
            assert!(
                matches!(
                    create_own_worktree(dir.path(), base.path(), bad),
                    Err(WorktreeError::InvalidName(_))
                ),
                "{bad:?} must be refused"
            );
        }
    }

    #[test]
    fn unsaved_changes_in_the_origin_are_reported_and_do_not_travel() {
        let Some(dir) = repo() else { return };
        let base = tempfile::tempdir().unwrap();
        let clean = create_own_worktree(dir.path(), base.path(), "limpio").expect("clean");
        assert!(!clean.origin_dirty, "a clean origin is not dirty");
        std::fs::write(dir.path().join("a.txt"), "v2 sin guardar\n").unwrap();
        let dirty = create_own_worktree(dir.path(), base.path(), "sucio").expect("dirty");
        assert!(dirty.origin_dirty, "the unsaved change is reported");
        let text = std::fs::read_to_string(dirty.path.join("a.txt")).unwrap();
        assert_eq!(text, "v1\n", "unsaved changes do not travel to the worktree");
    }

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
