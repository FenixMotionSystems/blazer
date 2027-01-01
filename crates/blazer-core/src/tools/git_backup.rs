//! Safety net for the `git` tool: before an operation that can lose work
//! (`reset --hard`, discarding changes, `clean -f`, force-deleting a branch,
//! force-pushing, rewriting history, dropping stashes), save a recovery point
//! and say where it is. If the recovery point cannot be saved, the operation
//! does not run.
//!
//! Recovery points live where they cannot get in the way:
//! - commits and branch tips as refs under `refs/blazer/respaldo/`, invisible
//!   to `git branch`/`git log` but kept by gc as long as the ref exists;
//! - uncommitted changes via `git stash create`, which snapshots them without
//!   touching the working tree or the stash list;
//! - untracked files `clean` would delete, copied under
//!   `.git/blazer/respaldos/<stamp>/` (ignored files are not copied: they are
//!   build output that regenerates, and can be huge).

use std::path::{Path, PathBuf};

use anyhow::{anyhow, Context, Result};
use blazer_common::tx;

/// Refuse to copy more than this of untracked files for `clean`.
const MAX_CLEAN_BACKUP_BYTES: u64 = 200 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Destructive {
    ResetHard,
    DiscardChanges,
    Clean,
    ForceDeleteBranch,
    ForcePush,
    RewriteHistory,
    DropStash,
}

fn has(args: &[String], flags: &[&str]) -> bool {
    args.iter().any(|a| flags.contains(&a.as_str()))
}

/// Short flags can be bundled (`-fd`, `-fdx`): true when any bundled short
/// option contains `letter`.
fn has_short(args: &[String], letter: char) -> bool {
    args.iter().any(|a| {
        a.starts_with('-') && !a.starts_with("--") && a.len() > 1 && a[1..].contains(letter)
    })
}

pub(crate) fn destructive_kind(subcommand: &str, args: &[String]) -> Option<Destructive> {
    match subcommand {
        "reset" if has(args, &["--hard", "--merge", "--keep"]) => Some(Destructive::ResetHard),
        "checkout" => {
            // `checkout -- path`, `checkout .`, `checkout -f`: overwrite edits.
            let discards = has(args, &["--", ".", "-f", "--force", "--ours", "--theirs"]);
            discards.then_some(Destructive::DiscardChanges)
        }
        "restore" => {
            // `restore --staged` alone only unstages; anything touching the
            // worktree throws edits away.
            let staged_only = has(args, &["--staged", "-S"]) && !has(args, &["--worktree", "-W"]);
            (!staged_only).then_some(Destructive::DiscardChanges)
        }
        "switch" if has(args, &["--discard-changes", "-f", "--force"]) => {
            Some(Destructive::DiscardChanges)
        }
        "clean" => {
            let dry = has(args, &["-n", "--dry-run"]) || has_short(args, 'n');
            let force = has(args, &["--force"]) || has_short(args, 'f');
            (force && !dry).then_some(Destructive::Clean)
        }
        "branch" => {
            let force_delete = has(args, &["-D"])
                || (has(args, &["-d", "--delete"]) && has(args, &["-f", "--force"]));
            force_delete.then_some(Destructive::ForceDeleteBranch)
        }
        "push" => {
            let forced = has(
                args,
                &[
                    "-f",
                    "--force",
                    "--force-with-lease",
                    "--force-if-includes",
                    "--mirror",
                    "--delete",
                    "-d",
                ],
            ) || args.iter().any(|a| {
                a.starts_with("--force-with-lease=") || (a.starts_with('+') && a.len() > 1)
            });
            forced.then_some(Destructive::ForcePush)
        }
        "rebase"
            if !has(
                args,
                &[
                    "--continue",
                    "--skip",
                    "--edit-todo",
                    "--show-current-patch",
                ],
            ) =>
        {
            Some(Destructive::RewriteHistory)
        }
        "commit" if has(args, &["--amend"]) => Some(Destructive::RewriteHistory),
        "filter-branch" | "filter-repo" => Some(Destructive::RewriteHistory),
        "stash" if matches!(args.first().map(String::as_str), Some("drop" | "clear")) => {
            Some(Destructive::DropStash)
        }
        _ => None,
    }
}

async fn git(cwd: Option<&Path>, args: &[&str]) -> Result<String> {
    let mut cmd = tokio::process::Command::new("git");
    cmd.args(args);
    // Messages in a fixed language: a Spanish git says «Será borrado», not
    // «Would remove». Nothing here should parse prose anyway, but errors we
    // pass on should read the same everywhere.
    cmd.env("LC_ALL", "C").env("LANGUAGE", "C");
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    cmd.stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child = crate::tools::process_tree::ChildTree::spawn(cmd)
        .context("spawning git for the backup")?;
    let out = child
        .wait_with_output()
        .await
        .context("running git for the backup")?;
    if !out.status.success() {
        return Err(anyhow!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

async fn save_ref(cwd: Option<&Path>, name: &str, target: &str) -> Result<String> {
    let full = format!("refs/blazer/respaldo/{name}");
    git(cwd, &["update-ref", &full, target]).await?;
    Ok(full)
}

/// Save the recovery point for a destructive git call. `Ok(None)` when the
/// call is not destructive; `Ok(Some(note))` with what was saved and how to
/// get it back; `Err` when nothing could be saved — then the call must not run.
pub(crate) async fn backup_before(
    subcommand: &str,
    args: &[String],
    cwd: Option<&Path>,
) -> Result<Option<String>> {
    let Some(kind) = destructive_kind(subcommand, args) else {
        return Ok(None);
    };
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
    let mut saved: Vec<String> = Vec::new();

    // Current commit, for every kind that can move or rewrite it.
    if matches!(
        kind,
        Destructive::ResetHard | Destructive::RewriteHistory | Destructive::DiscardChanges
    ) {
        if let Ok(head) = git(cwd, &["rev-parse", "--verify", "HEAD"]).await {
            let r = save_ref(cwd, &format!("{stamp}-head"), &head).await?;
            saved.push(tx!(
                "previous commit: {r} (recover: git reset --hard {r})",
                "commit anterior: {r} (recuperar: git reset --hard {r})"
            ));
        }
    }

    // Uncommitted changes, snapshotted without touching the worktree.
    if matches!(
        kind,
        Destructive::ResetHard | Destructive::DiscardChanges | Destructive::RewriteHistory
    ) {
        let snap = git(cwd, &["stash", "create", "blazer: respaldo antes de git"]).await?;
        if !snap.is_empty() {
            let r = save_ref(cwd, &format!("{stamp}-cambios"), &snap).await?;
            saved.push(tx!(
                "uncommitted changes: {r} (recover: git stash apply {r})",
                "cambios sin commit: {r} (recuperar: git stash apply {r})"
            ));
        }
    }

    match kind {
        Destructive::Clean => {
            if let Some(note) = backup_untracked(args, cwd, &stamp).await? {
                saved.push(note);
            }
        }
        Destructive::ForceDeleteBranch => {
            for branch in args.iter().filter(|a| !a.starts_with('-')) {
                if let Ok(tip) = git(
                    cwd,
                    &["rev-parse", "--verify", &format!("refs/heads/{branch}")],
                )
                .await
                {
                    let r = save_ref(
                        cwd,
                        &format!("{stamp}-rama-{}", branch.replace('/', "_")),
                        &tip,
                    )
                    .await?;
                    saved.push(tx!(
                        "branch {branch}: {r} (recover: git branch {branch} {r})",
                        "rama {branch}: {r} (recuperar: git branch {branch} {r})"
                    ));
                }
            }
        }
        Destructive::ForcePush => {
            // What the remote had last time we looked. Best effort: without an
            // upstream there is nothing known to save, and the push still runs.
            if let Ok(upstream) = git(cwd, &["rev-parse", "--verify", "@{upstream}"]).await {
                let r = save_ref(cwd, &format!("{stamp}-remoto"), &upstream).await?;
                saved.push(tx!(
                    "what the remote had: {r} (recover: git push --force <remote> {r}:<branch>)",
                    "lo que tenía el remoto: {r} (recuperar: git push --force <remoto> {r}:<rama>)"
                ));
            }
        }
        Destructive::DropStash => {
            let listing = git(cwd, &["stash", "list", "--format=%H"])
                .await
                .unwrap_or_default();
            let wanted: Vec<&str> = if args.first().map(String::as_str) == Some("clear") {
                listing.lines().collect()
            } else {
                // `stash drop` without an argument drops stash@{0}.
                let idx = args
                    .get(1)
                    .and_then(|s| {
                        s.trim_start_matches("stash@{")
                            .trim_end_matches('}')
                            .parse::<usize>()
                            .ok()
                    })
                    .unwrap_or(0);
                listing.lines().nth(idx).into_iter().collect()
            };
            for (i, sha) in wanted.iter().enumerate() {
                let r = save_ref(cwd, &format!("{stamp}-stash-{i}"), sha).await?;
                saved.push(tx!(
                    "stash: {r} (recover: git stash apply {r})",
                    "stash: {r} (recuperar: git stash apply {r})"
                ));
            }
        }
        _ => {}
    }

    if saved.is_empty() {
        return Ok(Some(tx!(
            "Blazer backup: there was nothing to save (no changes and no commits touched).",
            "Respaldo de Blazer: no había nada que guardar (sin cambios ni commits afectados)."
        )));
    }
    Ok(Some(tx!(
        "Blazer backup before this operation:\n- {}",
        "Respaldo de Blazer antes de esta operación:\n- {}",
        saved.join("\n- ")
    )))
}

/// The recovery point for a destructive git call that comes through a shell
/// instead of the `git` tool, whose line is what it is.
///
/// `None` when there is nothing to save. `Some(note)` is what the tool's result
/// carries: where the recovery point is, or — when it could not be saved — that
/// it was not. A shell line is not refused for a backup that failed, which is
/// the whole point of the decision of 13-12-2026 (the dry rejection is gone);
/// saying it is what keeps «se guarda un punto de recuperación» from being a
/// promise nobody kept. The `git` tool is stricter on purpose: there the call
/// does not run without its net.
pub(crate) async fn backup_before_shell(command: &str, cwd: Option<&Path>) -> Option<String> {
    let call = crate::tools::guardrails::destructive_git_in_shell_call(command, cwd)?;
    let dir = call.cwd.as_deref().or(cwd);
    match backup_before(&call.subcommand, &call.args, dir).await {
        Ok(note) => note,
        Err(error) => Some(format!(
            "Blazer could not save a recovery point before `git {}` ({error}). The command runs anyway: check the line before you trust what it left behind.",
            call.subcommand
        )),
    }
}

/// Copy what `clean` is about to delete (non-ignored untracked files only).
async fn backup_untracked(
    args: &[String],
    cwd: Option<&Path>,
    stamp: &str,
) -> Result<Option<String>> {
    // Machine-readable list of untracked, non-ignored files (never parse
    // `clean -n` prose: it is translated). A superset of what `clean` without
    // `-d` removes — backing up a little more is harmless.
    let mut list: Vec<&str> = vec![
        "ls-files",
        "--others",
        "--exclude-standard",
        "--full-name",
        "-z",
    ];
    if let Some(i) = args.iter().position(|a| a == "--") {
        list.push("--");
        list.extend(args[i + 1..].iter().map(String::as_str));
    }
    let listing = git(cwd, &list).await?;
    let top = PathBuf::from(git(cwd, &["rev-parse", "--show-toplevel"]).await?);
    let targets: Vec<PathBuf> = listing
        .split('\0')
        .filter(|p| !p.is_empty())
        .map(|p| top.join(p))
        .collect();
    if targets.is_empty() {
        return Ok(None);
    }
    let mut total = 0u64;
    for t in &targets {
        for entry in walkdir::WalkDir::new(t).into_iter().flatten() {
            if entry.file_type().is_file() {
                total += entry.metadata().map(|m| m.len()).unwrap_or(0);
            }
        }
    }
    if total > MAX_CLEAN_BACKUP_BYTES {
        return Err(anyhow!(tx!(
            "git clean would delete {:.0} MiB of untracked files that cannot be backed up (the limit is {} MiB). Clean it in parts with a concrete path (`git clean -fd -- <folder>`) or commit first.",
            "git clean borraría {:.0} MiB de archivos sin seguimiento que no se pueden respaldar (el límite es {} MiB). Límpialo por partes con una ruta concreta (`git clean -fd -- <carpeta>`) o haz commit antes.",
            total as f64 / 1_048_576.0,
            MAX_CLEAN_BACKUP_BYTES / 1_048_576
        )));
    }
    let git_dir = PathBuf::from(git(cwd, &["rev-parse", "--absolute-git-dir"]).await?);
    let dest_root = git_dir.join("blazer").join("respaldos").join(stamp);
    for t in &targets {
        let rel = t.strip_prefix(&top).unwrap_or(t);
        for entry in walkdir::WalkDir::new(t).into_iter().flatten() {
            let src = entry.path();
            let inner = src.strip_prefix(t).unwrap_or(Path::new(""));
            // `join("")` would add a trailing slash and turn a file into a "dir".
            let dst = if inner.as_os_str().is_empty() {
                dest_root.join(rel)
            } else {
                dest_root.join(rel).join(inner)
            };
            if entry.file_type().is_dir() {
                std::fs::create_dir_all(&dst)?;
            } else if entry.file_type().is_file() {
                if let Some(parent) = dst.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                std::fs::copy(src, &dst)
                    .with_context(|| tx!("copying {} to the backup", "copiando {} al respaldo", src.display()))?;
            }
        }
    }
    Ok(Some(tx!(
        "untracked files: copied to {} (ignored ones are not copied: they regenerate)",
        "archivos sin seguimiento: copiados en {} (los ignorados no se copian: se regeneran)",
        dest_root.display()
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn classifies_what_can_lose_work_and_leaves_the_rest() {
        assert_eq!(
            destructive_kind("reset", &s(&["--hard", "HEAD~1"])),
            Some(Destructive::ResetHard)
        );
        assert_eq!(destructive_kind("reset", &s(&["--soft", "HEAD~1"])), None);
        assert_eq!(
            destructive_kind("checkout", &s(&["--", "src/a.rs"])),
            Some(Destructive::DiscardChanges)
        );
        assert_eq!(destructive_kind("checkout", &s(&["main"])), None);
        assert_eq!(
            destructive_kind("restore", &s(&["src/a.rs"])),
            Some(Destructive::DiscardChanges)
        );
        assert_eq!(
            destructive_kind("restore", &s(&["--staged", "src/a.rs"])),
            None
        );
        assert_eq!(
            destructive_kind("clean", &s(&["-fd"])),
            Some(Destructive::Clean)
        );
        assert_eq!(destructive_kind("clean", &s(&["-nd"])), None);
        assert_eq!(
            destructive_kind("branch", &s(&["-D", "feat"])),
            Some(Destructive::ForceDeleteBranch)
        );
        assert_eq!(destructive_kind("branch", &s(&["-d", "feat"])), None);
        assert_eq!(
            destructive_kind("push", &s(&["--force", "origin", "main"])),
            Some(Destructive::ForcePush)
        );
        assert_eq!(
            destructive_kind("push", &s(&["origin", "+main"])),
            Some(Destructive::ForcePush)
        );
        assert_eq!(destructive_kind("push", &s(&["origin", "main"])), None);
        assert_eq!(
            destructive_kind("rebase", &s(&["-i", "HEAD~3"])),
            Some(Destructive::RewriteHistory)
        );
        assert_eq!(destructive_kind("rebase", &s(&["--continue"])), None);
        assert_eq!(
            destructive_kind("commit", &s(&["--amend", "-m", "x"])),
            Some(Destructive::RewriteHistory)
        );
        assert_eq!(
            destructive_kind("stash", &s(&["drop"])),
            Some(Destructive::DropStash)
        );
        assert_eq!(destructive_kind("stash", &s(&["pop"])), None);
        assert_eq!(destructive_kind("status", &s(&[])), None);
    }

    async fn run(repo: &Path, args: &[&str]) {
        let out = tokio::process::Command::new("git")
            .args(args)
            .current_dir(repo)
            .output()
            .await
            .unwrap();
        assert!(
            out.status.success(),
            "git {:?}: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    }

    async fn repo_with_commit() -> Option<(tempfile::TempDir, PathBuf)> {
        if std::process::Command::new("git")
            .arg("--version")
            .output()
            .is_err()
        {
            return None;
        }
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().to_path_buf();
        run(&repo, &["init", "-q"]).await;
        run(&repo, &["config", "user.name", "t"]).await;
        run(&repo, &["config", "user.email", "t@t"]).await;
        run(&repo, &["config", "commit.gpgsign", "false"]).await;
        // The bytes this fixture writes are the bytes it reads back. Windows
        // checks out and commits with `core.autocrlf=true` by default, so a
        // file written as `v1\n` comes back as `v1\r\n` after a `reset --hard`
        // and the test reads its own line endings, not the backup's.
        run(&repo, &["config", "core.autocrlf", "false"]).await;
        std::fs::write(repo.join("a.txt"), "v1\n").unwrap();
        run(&repo, &["add", "a.txt"]).await;
        run(&repo, &["commit", "-q", "-m", "one"]).await;
        Some((dir, repo))
    }

    async fn out(repo: &Path, args: &[&str]) -> String {
        let o = tokio::process::Command::new("git")
            .args(args)
            .current_dir(repo)
            .output()
            .await
            .unwrap();
        String::from_utf8_lossy(&o.stdout).trim().to_string()
    }

    #[tokio::test]
    async fn reset_hard_keeps_uncommitted_edits_recoverable() {
        let Some((_d, repo)) = repo_with_commit().await else {
            return;
        };
        std::fs::write(repo.join("a.txt"), "edited but not committed\n").unwrap();

        let note = backup_before("reset", &s(&["--hard"]), Some(&repo))
            .await
            .unwrap()
            .unwrap();
        assert!(note.contains("refs/blazer/respaldo/"), "{note}");
        run(&repo, &["reset", "--hard", "-q"]).await;
        assert_eq!(std::fs::read_to_string(repo.join("a.txt")).unwrap(), "v1\n");

        let refs = out(
            &repo,
            &[
                "for-each-ref",
                "--format=%(refname)",
                "refs/blazer/respaldo/",
            ],
        )
        .await;
        let changes = refs
            .lines()
            .find(|r| r.ends_with("-cambios"))
            .expect("changes ref saved");
        run(&repo, &["stash", "apply", "-q", changes]).await;
        assert_eq!(
            std::fs::read_to_string(repo.join("a.txt")).unwrap(),
            "edited but not committed\n"
        );
    }

    #[tokio::test]
    async fn clean_copies_untracked_files_before_they_go() {
        let Some((_d, repo)) = repo_with_commit().await else {
            return;
        };
        std::fs::create_dir_all(repo.join("scratch")).unwrap();
        std::fs::write(repo.join("scratch/notes.md"), "keep me\n").unwrap();
        std::fs::write(repo.join("loose.txt"), "me too\n").unwrap();

        let note = backup_before("clean", &s(&["-fd"]), Some(&repo))
            .await
            .unwrap()
            .unwrap();
        run(&repo, &["clean", "-fdq"]).await;
        assert!(!repo.join("scratch").exists());

        let backups = repo.join(".git/blazer/respaldos");
        let stamp = std::fs::read_dir(&backups)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        assert_eq!(
            std::fs::read_to_string(stamp.join("scratch/notes.md")).unwrap(),
            "keep me\n"
        );
        assert_eq!(
            std::fs::read_to_string(stamp.join("loose.txt")).unwrap(),
            "me too\n"
        );
        assert!(note.contains("respaldos"), "{note}");
    }

    #[tokio::test]
    async fn force_deleting_a_branch_keeps_its_tip() {
        let Some((_d, repo)) = repo_with_commit().await else {
            return;
        };
        run(&repo, &["checkout", "-q", "-b", "feat"]).await;
        std::fs::write(repo.join("b.txt"), "feature work\n").unwrap();
        run(&repo, &["add", "b.txt"]).await;
        run(&repo, &["commit", "-q", "-m", "feat work"]).await;
        let tip = out(&repo, &["rev-parse", "HEAD"]).await;
        run(&repo, &["checkout", "-q", "-"]).await;

        backup_before("branch", &s(&["-D", "feat"]), Some(&repo))
            .await
            .unwrap()
            .unwrap();
        run(&repo, &["branch", "-q", "-D", "feat"]).await;

        let saved = out(
            &repo,
            &[
                "for-each-ref",
                "--format=%(objectname)",
                "refs/blazer/respaldo/",
            ],
        )
        .await;
        assert!(
            saved.lines().any(|l| l == tip),
            "branch tip {tip} not saved: {saved}"
        );
    }

    /// End to end through the tool: the result tells the model where the
    /// recovery point is.
    #[tokio::test]
    async fn the_git_tool_reports_the_backup_it_made() {
        let Some((_d, repo)) = repo_with_commit().await else {
            return;
        };
        std::fs::write(repo.join("a.txt"), "unsaved\n").unwrap();
        let result = crate::tools::bash::execute_git(
            &serde_json::json!({
                "subcommand": "reset",
                "args": ["--hard"],
                "cwd": repo.display().to_string(),
            }),
            None,
            None,
        )
        .await
        .unwrap();
        assert!(result.contains("Respaldo de Blazer"), "{result}");
        assert!(result.contains("git stash apply"), "{result}");
    }

    /// No recovery point, no destructive command.
    #[tokio::test]
    async fn a_failed_backup_stops_the_command() {
        let Some((_d, repo)) = repo_with_commit().await else {
            return;
        };
        // Something in the way of the ref makes `update-ref` fail on every
        // platform. A read-only folder used to stand in for it, which is a Unix
        // idea: Windows ignores the bit on a directory and the backup it was
        // supposed to break went through.
        std::fs::write(repo.join(".git/refs/blazer"), "not a directory\n").unwrap();
        std::fs::write(repo.join("a.txt"), "unsaved\n").unwrap();

        let err = crate::tools::bash::execute_git(
            &serde_json::json!({
                "subcommand": "reset",
                "args": ["--hard"],
                "cwd": repo.display().to_string(),
            }),
            None,
            None,
        )
        .await;

        assert!(err.is_err(), "the reset must not run without its backup");
        assert_eq!(
            std::fs::read_to_string(repo.join("a.txt")).unwrap(),
            "unsaved\n"
        );
    }

    #[tokio::test]
    async fn harmless_commands_save_nothing() {
        let Some((_d, repo)) = repo_with_commit().await else {
            return;
        };
        assert!(backup_before("status", &s(&[]), Some(&repo))
            .await
            .unwrap()
            .is_none());
        assert!(backup_before("checkout", &s(&["-b", "x"]), Some(&repo))
            .await
            .unwrap()
            .is_none());
        let refs = out(&repo, &["for-each-ref", "refs/blazer/"]).await;
        assert!(refs.is_empty());
    }
}
