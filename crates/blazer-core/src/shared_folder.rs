//! Sessions that share one git worktree (encargo 272).
//!
//! Two live sessions working in the same git worktree step on each other:
//! edits, uncommitted changes and commits interleave, and neither session
//! knows the other is there (three sessions did exactly that on 20-12). This
//! module is the pure half of the notice: given the folders the other live
//! sessions work in, it says which of them share our worktree, and words the
//! note the model reads. Who counts as live, and where the note goes, is the
//! surface's job (the TUI and the headless host).

use std::path::Path;

use crate::worktree::worktree_root;

/// One other live session, as far as the shared-folder check needs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    /// The session id: what tells one session from another.
    pub id: String,
    /// The name the person knows it by.
    pub name: String,
    /// The folder it works in. `None` when its process did not say: what is
    /// not known cannot be compared, so it is skipped.
    pub cwd: Option<std::path::PathBuf>,
}

/// A live session that works in the same git worktree as ours.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sharer {
    pub id: String,
    pub name: String,
}

/// Which of the `candidates` share the git worktree that `our_dir` belongs
/// to.
///
/// The comparison is the worktree root, not the folder: two subfolders of
/// one worktree share its root and do step on each other, while two
/// worktrees of one repository have two roots and never match. Outside git
/// there is no worktree to share, so the answer is empty. Each candidate's
/// root is resolved with git, so a folder that is not in a repository is
/// skipped too.
pub fn sharers(our_dir: &Path, candidates: &[Candidate]) -> Vec<Sharer> {
    let Some(our_root) = worktree_root(our_dir) else {
        return Vec::new();
    };
    let mut found: Vec<Sharer> = Vec::new();
    for candidate in candidates {
        let Some(cwd) = candidate.cwd.as_deref() else {
            continue;
        };
        let Some(root) = worktree_root(cwd) else {
            continue;
        };
        if root == our_root && !found.iter().any(|sharer| sharer.id == candidate.id) {
            found.push(Sharer {
                id: candidate.id.clone(),
                name: candidate.name.clone(),
            });
        }
    }
    found
}

/// The note the model reads when other live sessions share its worktree.
///
/// English, like every note the model reads. It rides the turn's tail as a
/// runtime note — never the system prompt, which is frozen per session so
/// the prompt cache survives — and it is not shown as a message of the
/// person. It says who else is there, that some changes may not be yours,
/// and what to do about them.
pub fn model_note(sharers: &[Sharer]) -> String {
    let names = sharers
        .iter()
        .map(|sharer| sharer.name.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "[System note: other Blazer session(s) alive in this same git worktree: {names}. \
         There may be changes in this folder that are not yours — another session is working \
         here too. Do not undo changes that are not yours, and do not include them in your \
         commits. For long work, ask the person for a git worktree of your own instead of \
         working in this folder.]"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every git call in these tests runs with its own identity and without
    /// the machine's config, like the worktree and review tests do.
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

    /// A repository with one commit. `None` when this machine has no git.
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

    fn candidate(id: &str, name: &str, cwd: Option<std::path::PathBuf>) -> Candidate {
        Candidate {
            id: id.into(),
            name: name.into(),
            cwd,
        }
    }

    #[test]
    fn two_live_sessions_in_the_same_worktree_share_it() {
        let Some(dir) = repo() else { return };
        let found = sharers(
            dir.path(),
            &[candidate("b", "fix-build", Some(dir.path().to_path_buf()))],
        );
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].name, "fix-build");
    }

    #[test]
    fn two_subfolders_of_one_worktree_share_it() {
        let Some(dir) = repo() else { return };
        let sub = dir.path().join("crates").join("deep");
        std::fs::create_dir_all(&sub).unwrap();
        let found = sharers(&sub, &[candidate("b", "otra", Some(dir.path().to_path_buf()))]);
        assert_eq!(found.len(), 1, "subfolders of one worktree do step on each other");
        let found = sharers(
            dir.path(),
            &[candidate("b", "otra", Some(sub.clone()))],
        );
        assert_eq!(found.len(), 1, "and the other way round");
    }

    #[test]
    fn two_worktrees_of_one_repo_do_not_share() {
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
        let found = sharers(
            dir.path(),
            &[candidate("b", "otra", Some(other.clone()))],
        );
        assert!(found.is_empty(), "two worktrees never warn each other");
        let found = sharers(&other, &[candidate("a", "esta", Some(dir.path().to_path_buf()))]);
        assert!(found.is_empty(), "and the other way round");
    }

    #[test]
    fn outside_git_nobody_shares() {
        let dir = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let found = sharers(
            dir.path(),
            &[candidate("b", "otra", Some(other.path().to_path_buf()))],
        );
        assert!(found.is_empty());
    }

    #[test]
    fn a_candidate_without_a_folder_is_skipped() {
        let Some(dir) = repo() else { return };
        let found = sharers(dir.path(), &[candidate("b", "otra", None)]);
        assert!(found.is_empty());
    }

    #[test]
    fn the_same_session_is_counted_once() {
        let Some(dir) = repo() else { return };
        let found = sharers(
            dir.path(),
            &[
                candidate("b", "fix", Some(dir.path().to_path_buf())),
                candidate("b", "fix", Some(dir.path().to_path_buf())),
            ],
        );
        assert_eq!(found.len(), 1);
    }

    #[test]
    fn the_note_names_the_others_and_says_what_not_to_do() {
        let note = model_note(&[
            Sharer {
                id: "b".into(),
                name: "fix-build".into(),
            },
            Sharer {
                id: "c".into(),
                name: "diseño".into(),
            },
        ]);
        assert!(note.contains("fix-build"), "{note}");
        assert!(note.contains("diseño"), "{note}");
        assert!(note.contains("not yours"), "{note}");
        assert!(note.contains("Do not undo"), "{note}");
        assert!(note.contains("worktree"), "{note}");
        assert!(
            note.is_ascii() || note.contains("diseño"),
            "the note is English but may carry a session name in any language: {note}"
        );
    }
}
