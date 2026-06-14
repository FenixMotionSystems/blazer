//! Shadow Git Snapshots
//!
//! Every file edit made by the agent is automatically committed to a separate
//! shadow git repository (`.blazer/snapshots/`). This enables:
//!
//! - **Granular rollback** of individual agent edits
//! - **Diff history** of what the agent changed across a session
//! - **Revert to any point** without affecting the user's actual git state
//!
//! The shadow repo uses the same working tree as the user's project but
//! stores its git objects in a completely separate `.git` directory. This
//! means the user's real git history, staging area, and branches are never
//! touched by the snapshot system.
//!
//! ## How it works
//!
//! 1. On first use, `SnapshotManager::new()` creates a bare-ish git repo at
//!    `<workspace>/.blazer/snapshots/` with an empty initial commit.
//! 2. Every time the agent writes or edits a file (via `WriteFile` or
//!    `EditFile`), `take_snapshot()` stages that single file and commits it
//!    to the shadow repo with structured metadata in the commit message.
//! 3. The user (or TUI) can list snapshots, view diffs, revert individual
//!    snapshots, or rollback to a specific point in time.
//!
//! ## Security
//!
//! The `.blazer/snapshots/` directory is added to the global `SecurityRules`
//! blocked paths so the agent itself cannot tamper with the snapshot repo.

use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};

/// A single snapshot representing one agent edit committed to the shadow repo.
///
/// Each snapshot corresponds to exactly one git commit in the shadow
/// repository. The commit message encodes structured metadata (session,
/// tool, file) that is parsed back out when listing snapshots.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Snapshot {
    /// Git commit hash (full SHA-1)
    pub id: String,
    /// The session that produced this edit
    pub session_id: String,
    /// Which tool triggered the snapshot (`write_file`, `edit_file`)
    pub tool: String,
    /// Absolute or workspace-relative path of the modified file
    pub file_path: String,
    /// Human-readable description of what changed
    pub description: String,
    /// Unix timestamp (seconds since epoch)
    pub timestamp: u64,
}

/// Manages the shadow git repository used for snapshots.
///
/// All git operations go through the private [`git`](Self::git) helper which
/// passes `--git-dir` and `--work-tree` so that the shadow repo's object
/// store is completely isolated from the user's real `.git`.
pub struct SnapshotManager {
    /// Path to the workspace root (the actual project directory)
    workspace: PathBuf,
    /// Path to the shadow `.git` directory (`.blazer/snapshots/`)
    git_dir: PathBuf,
}

impl SnapshotManager {
    /// Create a new `SnapshotManager` for the given workspace.
    ///
    /// If the shadow git repo does not yet exist it will be initialized
    /// with an empty commit so there is always a valid `HEAD` to diff
    /// against.
    pub fn new(workspace: &Path) -> Result<Self, SnapshotError> {
        let git_dir = workspace.join(".blazer").join("snapshots");
        let mgr = Self {
            workspace: workspace.to_path_buf(),
            git_dir,
        };
        mgr.ensure_initialized()?;
        Ok(mgr)
    }

    /// Initialize the shadow git repo if it doesn't already exist.
    ///
    /// Creates the directory structure and runs `git init`, then makes an
    /// empty initial commit so that subsequent diffs have a parent.
    fn ensure_initialized(&self) -> Result<(), SnapshotError> {
        if !self.git_dir.exists() {
            std::fs::create_dir_all(&self.git_dir)?;
            // Initialize a new git repo with a separate git-dir
            self.git(&["init"])?;
            // Create an initial empty commit so HEAD is valid
            self.git(&["commit", "--allow-empty", "-m", "snapshot: init"])?;
        }
        Ok(())
    }

    /// Record a snapshot after the agent edits a file.
    ///
    /// Only the specific `file_path` is staged (with `--force` to bypass
    /// `.gitignore`). The commit message is structured so that
    /// [`list`](Self::list) can parse it back into a [`Snapshot`].
    ///
    /// # Arguments
    ///
    /// * `session_id` - Identifier of the current agent session.
    /// * `tool` - The tool name that triggered the edit (e.g. `"write_file"`).
    /// * `file_path` - Path to the file that was modified (relative to workspace).
    /// * `description` - Short human-readable summary of the change.
    pub fn take_snapshot(
        &self,
        session_id: &str,
        tool: &str,
        file_path: &str,
        description: &str,
    ) -> Result<Snapshot, SnapshotError> {
        // Stage only the specific file that was edited
        self.git(&["add", "--force", file_path])?;

        // Build a structured commit message with metadata in the body. Git
        // expects a blank line between subject and body, otherwise all of
        // it is treated as one long subject and `%b` is empty.
        let message = format!(
            "snapshot: {} {}\n\nsession: {}\ntool: {}\nfile: {}",
            tool, description, session_id, tool, file_path
        );
        self.git(&["commit", "-m", &message, "--allow-empty"])?;

        // Retrieve the commit hash we just created
        let hash = self.git(&["rev-parse", "HEAD"])?;

        Ok(Snapshot {
            id: hash.trim().to_string(),
            session_id: session_id.to_string(),
            tool: tool.to_string(),
            file_path: file_path.to_string(),
            description: description.to_string(),
            timestamp: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs(),
        })
    }

    /// List recent snapshots, most recent first.
    ///
    /// Returns at most `limit` entries. The snapshots are reconstructed by
    /// parsing the structured commit messages written by [`take_snapshot`](Self::take_snapshot).
    pub fn list(&self, limit: usize) -> Result<Vec<Snapshot>, SnapshotError> {
        // Use a sentinel between commits to robustly split: subjects may legitimately
        // contain "---" if a description carries it.
        let output = self.git(&[
            "log",
            "--format=%H%n%ct%n%s%n%b%n--END--",
            &format!("-{}", limit),
        ])?;
        parse_snapshot_log(&output)
    }

    /// Return the unified diff introduced by a single snapshot.
    ///
    /// Compares the snapshot's commit against its parent (`id~1..id`).
    pub fn diff(&self, snapshot_id: &str) -> Result<String, SnapshotError> {
        ensure_safe_snapshot_id(snapshot_id)?;
        self.git(&["diff", &format!("{}~1..{}", snapshot_id, snapshot_id)])
    }

    /// Revert a single snapshot (undo exactly that one change).
    ///
    /// Uses `git revert --no-commit` followed by a commit so the revert
    /// itself is recorded in the shadow history.
    pub fn revert(&self, snapshot_id: &str) -> Result<(), SnapshotError> {
        ensure_safe_snapshot_id(snapshot_id)?;
        self.git(&["revert", "--no-commit", snapshot_id])?;
        self.git(&["commit", "-m", &format!("revert: {}", snapshot_id)])?;
        Ok(())
    }

    /// Rollback to a specific snapshot, undoing ALL changes made after it.
    ///
    /// **WARNING**: This modifies the working tree! Files will be restored
    /// to the state they were in at the given snapshot. The rollback is
    /// recorded as a new commit in the shadow repo.
    pub fn rollback_to(&self, snapshot_id: &str) -> Result<(), SnapshotError> {
        ensure_safe_snapshot_id(snapshot_id)?;
        self.git(&["checkout", snapshot_id, "--", "."])?;
        self.git(&["commit", "-m", &format!("rollback to: {}", snapshot_id)])?;
        Ok(())
    }

    /// Run garbage collection on the shadow repo, pruning objects older
    /// than the given number of days.
    pub fn cleanup(&self, older_than_days: u32) -> Result<(), SnapshotError> {
        let prune_arg = format!("--prune={}.days", older_than_days);
        self.git(&["gc", &prune_arg])?;
        Ok(())
    }

    /// Execute a git command against the shadow repository.
    ///
    /// Every call passes `--git-dir` and `--work-tree` so that the shadow
    /// repo's object database is used while operating on the real working
    /// tree.
    fn git(&self, args: &[&str]) -> Result<String, SnapshotError> {
        let output = Command::new("git")
            .arg("--git-dir")
            .arg(&self.git_dir)
            .arg("--work-tree")
            .arg(&self.workspace)
            .args(args)
            .output()
            .map_err(|e| SnapshotError::GitExec(e.to_string()))?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(SnapshotError::GitFailed {
                args: args.iter().map(|s| s.to_string()).collect(),
                stderr: stderr.to_string(),
            });
        }

        Ok(String::from_utf8_lossy(&output.stdout).to_string())
    }
}

/// Parse the structured git log output into [`Snapshot`] structs.
///
/// Expects entries separated by `---\n`, where each entry has the format:
///
/// ```text
/// <commit-hash>
/// <subject line>
/// session: <session_id>
/// tool: <tool>
/// file: <file_path>
/// ---
/// ```
fn parse_snapshot_log(log: &str) -> Result<Vec<Snapshot>, SnapshotError> {
    let mut snapshots = Vec::new();

    for entry in log.split("--END--\n") {
        let entry = entry.trim();
        if entry.is_empty() {
            continue;
        }

        let lines: Vec<&str> = entry.lines().collect();
        if lines.len() < 2 {
            continue;
        }

        let id = lines[0].trim().to_string();
        // Second line is committer timestamp (%ct) in seconds since epoch
        let timestamp = lines[1].trim().parse::<u64>().unwrap_or(0);
        let description = lines.get(2).unwrap_or(&"").trim().to_string();

        // Parse structured metadata from the commit body
        let mut session_id = String::new();
        let mut tool = String::new();
        let mut file_path = String::new();

        for line in lines.iter().skip(3) {
            if let Some(val) = line.strip_prefix("session: ") {
                session_id = val.trim().to_string();
            } else if let Some(val) = line.strip_prefix("tool: ") {
                tool = val.trim().to_string();
            } else if let Some(val) = line.strip_prefix("file: ") {
                file_path = val.trim().to_string();
            }
        }

        snapshots.push(Snapshot {
            id,
            session_id,
            tool,
            file_path,
            description,
            timestamp,
        });
    }

    Ok(snapshots)
}

/// A snapshot id must be a git object hash (hex). Reject anything else so a
/// client-supplied id (e.g. the WS `RevertToSnapshot` message) can't smuggle
/// git options like `--output=…` into `git checkout/diff/revert <id>`.
fn ensure_safe_snapshot_id(id: &str) -> Result<(), SnapshotError> {
    let trimmed = id.trim();
    let ok =
        (7..=64).contains(&trimmed.len()) && trimmed.chars().all(|c| c.is_ascii_hexdigit());
    if ok {
        Ok(())
    } else {
        Err(SnapshotError::GitExec(format!(
            "refusing unsafe snapshot id '{}'",
            id
        )))
    }
}

/// Errors that can occur during snapshot operations.
#[derive(Debug)]
pub enum SnapshotError {
    /// An I/O error (e.g. creating the `.blazer/snapshots/` directory).
    Io(std::io::Error),
    /// Failed to spawn the `git` process at all.
    GitExec(String),
    /// A git command ran but exited with a non-zero status.
    GitFailed {
        /// The arguments that were passed to git.
        args: Vec<String>,
        /// The captured stderr output.
        stderr: String,
    },
    /// Failed to parse git log output into snapshot metadata.
    ParseError(String),
}

impl From<std::io::Error> for SnapshotError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

impl std::fmt::Display for SnapshotError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "IO error: {}", e),
            Self::GitExec(e) => write!(f, "Failed to execute git: {}", e),
            Self::GitFailed { args, stderr } => {
                write!(f, "git {} failed: {}", args.join(" "), stderr)
            }
            Self::ParseError(e) => write!(f, "Parse error: {}", e),
        }
    }
}

impl std::error::Error for SnapshotError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_unsafe_snapshot_ids() {
        // Valid git hashes (short and full) pass.
        assert!(ensure_safe_snapshot_id("a1b2c3d").is_ok());
        assert!(ensure_safe_snapshot_id("0123456789abcdef0123456789abcdef01234567").is_ok());
        // Anything that could be a git option or path is rejected.
        assert!(ensure_safe_snapshot_id("--output=/etc/passwd").is_err());
        assert!(ensure_safe_snapshot_id("-x").is_err());
        assert!(ensure_safe_snapshot_id("../../etc").is_err());
        assert!(ensure_safe_snapshot_id("").is_err());
        assert!(ensure_safe_snapshot_id("HEAD").is_err());
    }

    fn tmpdir() -> std::path::PathBuf {
        let id = format!("blazer-snapshot-test-{}", uuid::Uuid::new_v4());
        let dir = std::env::temp_dir().join(id);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Ensure git can commit in tests even when the running user has no
    /// global identity configured (CI/sandbox environments).
    fn ensure_identity_env() {
        // Safe in tests — Rust runs each test in the same process but these
        // env vars are read by every spawned `git` child.
        std::env::set_var("GIT_AUTHOR_NAME", "Blazer Test");
        std::env::set_var("GIT_AUTHOR_EMAIL", "test@blazer.local");
        std::env::set_var("GIT_COMMITTER_NAME", "Blazer Test");
        std::env::set_var("GIT_COMMITTER_EMAIL", "test@blazer.local");
    }

    #[test]
    fn list_returns_newest_first_with_timestamps_and_metadata() {
        ensure_identity_env();
        let dir = tmpdir();
        let mgr = SnapshotManager::new(&dir).expect("init");

        // Two files at the workspace root.
        std::fs::write(dir.join("a.txt"), "hello\n").unwrap();
        let s1 = mgr
            .take_snapshot("sess-1", "write_file", "a.txt", "create a")
            .expect("snap1");

        // Sleep a tiny bit so commit timestamps differ.
        std::thread::sleep(std::time::Duration::from_secs(1));

        std::fs::write(dir.join("b.txt"), "world\n").unwrap();
        let s2 = mgr
            .take_snapshot("sess-1", "edit_file", "b.txt", "create b")
            .expect("snap2");

        let listed = mgr.list(10).expect("list");
        // Filter to the two snapshots we created (the initial commit is also
        // present but it has no `session:` metadata so session_id is empty).
        let ours: Vec<_> = listed
            .iter()
            .filter(|s| s.session_id == "sess-1")
            .collect();
        assert_eq!(ours.len(), 2);
        // Newest first
        assert_eq!(ours[0].id, s2.id);
        assert_eq!(ours[1].id, s1.id);
        // Timestamps were parsed
        assert!(ours[0].timestamp > 0);
        assert!(ours[0].timestamp >= ours[1].timestamp);
        // File paths preserved
        assert_eq!(ours[0].file_path, "b.txt");
        assert_eq!(ours[1].file_path, "a.txt");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
