use std::path::PathBuf;
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{ChildStdin, ChildStdout, Command};
use tokio::sync::Mutex;
use tokio::time::{timeout, Duration};
use tokio_util::sync::CancellationToken;

use super::process_tree::ChildTree;

use blazer_common::sandbox::ShellKind;

use serde::{Deserialize, Serialize};

// Lines beyond this threshold trigger truncation + temp file save
const MAX_OUTPUT_LINES: usize = 200;
// How many lines to show at the head and tail of truncated output
const HEAD_LINES: usize = 20;
const TAIL_LINES: usize = 80;
/// Most bytes of command output one result hands to the model. A line count
/// alone is no limit: a minified file, a binary or a progress bar is one line
/// of any size. OpenCode cuts at the same 50 KiB.
pub(crate) const MAX_OUTPUT_BYTES: usize = 50 * 1024;

/// Cut `text` to [`MAX_OUTPUT_BYTES`], keeping its start and (mostly) its end,
/// where a command says how it finished. The note in the middle says how much
/// is missing; the caller's footer says where the whole text is.
pub(crate) fn cap_output_bytes(text: &str) -> std::borrow::Cow<'_, str> {
    cap_output_bytes_with(text, MAX_OUTPUT_BYTES)
}

/// [`cap_output_bytes`] with the ceiling as a parameter: the history's hard
/// limit (`tools::result_cap`) is the same cut at a much higher number.
pub(crate) fn cap_output_bytes_with(text: &str, max_bytes: usize) -> std::borrow::Cow<'_, str> {
    if text.len() <= max_bytes {
        return std::borrow::Cow::Borrowed(text);
    }
    let head_end = text.floor_char_boundary(max_bytes / 5);
    let tail_start = text.ceil_char_boundary(text.len() - max_bytes * 4 / 5);
    let omitted = tail_start - head_end;
    std::borrow::Cow::Owned(format!(
        "{}\n\n...[{omitted} bytes omitted: the output was {} bytes]...\n\n{}",
        &text[..head_end],
        text.len(),
        &text[tail_start..]
    ))
}

// Footers appended by the harness, not printed by the command. The path and
// the line count inside them change on every call, so anything that compares
// results (the repeat guard) has to drop the whole line; `is_harness_footer`
// is the one place that decides which lines those are, and the code below
// builds every footer from these same prefixes so the two cannot drift apart.
const LOG_FOOTER_PREFIX: &str = "[Log: ";
const FULL_LOG_FOOTER_PREFIX: &str = "[Full log: ";
const TRUNCATED_FOOTER_PREFIX: &str = "[Output truncated: ";

/// Whether this line is a footer the harness appended rather than output from
/// the command itself.
pub(crate) fn is_harness_footer(line: &str) -> bool {
    let trimmed = line.trim_start();
    [
        LOG_FOOTER_PREFIX,
        FULL_LOG_FOOTER_PREFIX,
        TRUNCATED_FOOTER_PREFIX,
    ]
    .iter()
    .any(|prefix| trimmed.starts_with(prefix))
}

/// Arguments for the BashWithLog tool.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BashArgs {
    /// Shell command to execute. Full output goes to a log file on disk.
    pub command: String,
    /// Optional command applied to the log file. What this returns is what the model sees.
    /// Examples: "grep ERROR", "tail -20", "wc -l", "head -5 | cat"
    #[serde(default)]
    pub read_after: Option<String>,
    /// If true, run in background and return a task_id immediately.
    #[serde(default)]
    pub background: bool,
    /// Optional working directory. When omitted, the host may provide a workspace default.
    #[serde(default)]
    pub cwd: Option<PathBuf>,
    /// Human-readable description shown in the UI above this tool card.
    #[serde(default)]
    pub description: Option<String>,
    /// Optional timeout in milliseconds. Default 120000, max 600000; asking
    /// for more is clamped to the cap, not an error. When it expires the
    /// command is cut with an error — unless no timeout was configured, in
    /// which case the command falls to background instead of being killed.
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

// =============================================================================
// Shell detection — cached at first call
// =============================================================================

/// Returns a one-line description of the execution environment for the system prompt.
pub fn environment_info() -> String {
    environment_info_for(
        std::env::consts::OS,
        std::env::consts::ARCH,
        ShellKind::detect(),
    )
}

/// The environment line for a given host. Split out so the text the model is
/// given on Windows can be checked on any machine.
fn environment_info_for(os: &str, arch: &str, shell: ShellKind) -> String {
    format!(
        "OS: {os} ({arch}) | Shell: {shell_name} | {hint}",
        shell_name = shell.name(),
        hint = shell.usage_hint(),
    )
}

// =============================================================================
// Tool entry points
// =============================================================================

/// Execute a bash command
pub async fn execute(args: &serde_json::Value, timeout_seconds: u64) -> anyhow::Result<String> {
    let command = args
        .get("command")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("Missing 'command' argument"))?;

    let cwd = args.get("cwd").and_then(|v| v.as_str()).map(PathBuf::from);

    let timeout_seconds = args
        .get("timeout_ms")
        .and_then(|v| v.as_u64())
        .map(|ms| ((ms.clamp(1_000, 600_000) + 999) / 1000).max(1))
        .unwrap_or(timeout_seconds);

    execute_with_timeout(command, cwd.as_deref(), timeout_seconds).await
}

/// Who signs as co-author of the commits Blazer makes with its git tool.
/// GitHub shows the account behind this address next to the person, the way
/// it shows `claude` for Claude Code. `BLAZER_COAUTHOR=off` turns it off; any
/// other value replaces it (`Name <email>`).
pub const DEFAULT_COAUTHOR: &str = "Blazer <blazer@fenixmotionsystems.com>";

/// The `--trailer` to add to a `git commit`, or `None` when there is nothing to
/// add: not a commit, signing turned off, or the message already names it.
fn coauthor_trailer(subcommand: &str, args: &[String], setting: Option<&str>) -> Option<String> {
    if subcommand != "commit" {
        return None;
    }
    let who = match setting.map(str::trim) {
        Some(s) if coauthor_is_off(s) => return None,
        Some(s) => s.to_string(),
        None => DEFAULT_COAUTHOR.to_string(),
    };
    let line = format!("Co-Authored-By: {who}");
    let already = args
        .iter()
        .any(|a| a.to_ascii_lowercase().contains(&line.to_ascii_lowercase()));
    (!already).then_some(line)
}

/// Whether this setting means "do not sign": the values `BLAZER_COAUTHOR` uses
/// to turn the line off.
pub fn coauthor_is_off(setting: &str) -> bool {
    matches!(
        setting.trim().to_ascii_lowercase().as_str(),
        "off" | "0" | "false" | "no" | ""
    )
}

fn normalize_git_args(subcommand: &str, args: &mut Vec<String>) {
    if args.len() > 1 && args.first().is_some_and(|arg| arg == subcommand) {
        args.remove(0);
    }
}

/// Execute a git command.
///
/// The timeout comes from `args.timeout_ms`, resolved with the shared rules:
/// no `timeout_ms` means the 120 s default budget; a larger ask is clamped to
/// the 600 s cap. When the budget expires the command is cut with an error —
/// unless the model configured no timeout, in which case the command falls to
/// background (it keeps running and the model gets a task_id to poll).
pub async fn execute_git(
    args: &serde_json::Value,
    injection_tx: Option<tokio::sync::mpsc::UnboundedSender<String>>,
    cancel: Option<CancellationToken>,
) -> anyhow::Result<String> {
    let coauthor = std::env::var("BLAZER_COAUTHOR").ok();
    execute_git_with_coauthor(args, injection_tx, cancel, coauthor.as_deref()).await
}

/// Same as [`execute_git`], with the co-author already decided by the caller.
///
/// One process can run several agents (`blazer run`, the MCP host), so
/// `BLAZER_COAUTHOR` cannot be the last word for all of them: the agent's own
/// answer travels here (encargo 44, point 8). `None` means the built-in
/// signature, `Some("off")` means sign nothing.
pub async fn execute_git_with_coauthor(
    args: &serde_json::Value,
    injection_tx: Option<tokio::sync::mpsc::UnboundedSender<String>>,
    cancel: Option<CancellationToken>,
    coauthor: Option<&str>,
) -> anyhow::Result<String> {
    let timeout_ms =
        blazer_common::tools::resolve_timeout_ms(args.get("timeout_ms").and_then(|v| v.as_u64()));
    run_git_with_timeout(args, timeout_ms, injection_tx, cancel, coauthor).await
}

/// Git core with an explicit budget, split out so tests can drive the timeout
/// without waiting out the 120 s default.
async fn run_git_with_timeout(
    args: &serde_json::Value,
    timeout_ms: u64,
    injection_tx: Option<tokio::sync::mpsc::UnboundedSender<String>>,
    cancel: Option<CancellationToken>,
    coauthor: Option<&str>,
) -> anyhow::Result<String> {
    let subcommand = args
        .get("subcommand")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("Missing 'subcommand' argument"))?;

    let mut args_vec: Vec<String> = args
        .get("args")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();

    // Models occasionally repeat the structured subcommand as args[0],
    // producing `git clone clone URL DIR`. With additional arguments that is
    // unambiguously the schema field duplicated, not a pathspec named after
    // the command; normalize it once instead of spending another model turn
    // on Git's "too many arguments" usage text.
    normalize_git_args(subcommand, &mut args_vec);

    // Anything that can lose work saves a recovery point first; if it cannot
    // be saved, the command does not run (see `git_backup`).
    let backup_cwd = args
        .get("cwd")
        .and_then(|v| v.as_str())
        .map(std::path::PathBuf::from);
    let backup_note =
        crate::tools::git_backup::backup_before(subcommand, &args_vec, backup_cwd.as_deref())
            .await
            .map_err(|e| {
                anyhow::anyhow!(
            "No se ha ejecutado `git {subcommand}`: no se pudo guardar el respaldo previo ({e})."
        )
            })?;

    let configured = args.get("timeout_ms").and_then(|v| v.as_u64()).is_some();

    let mut cmd = Command::new("git");
    cmd.arg(subcommand);
    cmd.args(&args_vec);
    if let Some(trailer) = coauthor_trailer(subcommand, &args_vec, coauthor) {
        cmd.arg("--trailer").arg(trailer);
    }

    if let Some(cwd) = args.get("cwd").and_then(|v| v.as_str()) {
        cmd.current_dir(cwd);
    }

    // git's output goes to a log file: the result reads it back below, and a
    // command that falls to background keeps writing where the model (and the
    // background registry) can follow it.
    let log_path = blazer_tmp_log_path()?;
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)?;
    let log_err = log.try_clone()?;
    cmd.stdout(std::process::Stdio::from(log));
    cmd.stderr(std::process::Stdio::from(log_err));

    let mut child = ChildTree::spawn(cmd)?;
    let cancel = cancel.unwrap_or_default();
    let waited = tokio::select! {
        biased;
        _ = cancel.cancelled() => {
            child.stop().await;
            return Err(anyhow::anyhow!("Git command cancelled: the turn was stopped."));
        }
        waited = tokio::time::timeout(tokio::time::Duration::from_millis(timeout_ms), child.wait()) => waited,
    };
    match waited {
        Ok(status) => {
            let raw = tokio::fs::read_to_string(&log_path)
                .await
                .unwrap_or_default();
            if status.map(|s| s.success()).unwrap_or(false) {
                let output = truncate_if_long(raw).await?;
                return Ok(match backup_note {
                    Some(note) => format!("{output}\n\n{note}"),
                    None => output,
                });
            }
            // The backup was saved even though git failed; say so, it may matter.
            // A failed `git diff` or `git log -p` can print as much as a good one.
            let raw = cap_output_bytes(&raw);
            match backup_note {
                Some(note) => Err(anyhow::anyhow!("Git command failed: {raw}\n\n{note}")),
                None => Err(anyhow::anyhow!("Git command failed: {}", raw)),
            }
        }
        Err(_) => {
            if configured {
                // The model chose this budget: stop the whole tree so it
                // doesn't become an orphan, and report the applied limit.
                child.stop().await;
                return Err(anyhow::anyhow!(
                    blazer_common::tools::timeout_error_message("git", timeout_ms)
                ));
            }
            // No configured timeout: the default budget expired — hand the
            // command to the background registry instead of killing it.
            let command = format!("git {}", subcommand);
            let message = register_background_child(child, &command, log_path, injection_tx).await;
            Ok(format!(
                "Command outlived its default {timeout_ms}ms timeout and moved to background.\n{message}"
            ))
        }
    }
}

#[cfg(test)]
mod git_args_tests {
    use super::normalize_git_args;

    #[test]
    fn duplicated_clone_subcommand_is_removed_but_single_pathspec_is_not() {
        let mut clone = vec!["clone".into(), "https://example/repo".into(), "dst".into()];
        normalize_git_args("clone", &mut clone);
        assert_eq!(clone, ["https://example/repo", "dst"]);
        let mut branch = vec!["branch".into()];
        normalize_git_args("branch", &mut branch);
        assert_eq!(branch, ["branch"]);
    }
}

#[cfg(test)]
mod git_timeout_tests {
    use super::*;

    async fn git_in(repo: &std::path::Path, args: &[&str]) {
        tokio::process::Command::new("git")
            .args(args)
            .current_dir(repo)
            .output()
            .await
            .unwrap();
    }

    // The model's timeout_ms is the budget that applies: a commit whose
    // pre-commit hook sleeps 2 s is cut at 1000 ms and completes at 5000 ms.
    #[tokio::test]
    async fn git_honors_the_models_timeout_ms() {
        if !matches!(ShellKind::detect(), ShellKind::Bash) {
            return; // the hook below is a /bin/sh script
        }
        if std::process::Command::new("git")
            .arg("--version")
            .output()
            .is_err()
        {
            return; // no git in this environment
        }
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        git_in(&repo, &["init"]).await;
        git_in(&repo, &["config", "user.name", "t"]).await;
        git_in(&repo, &["config", "user.email", "t@t"]).await;
        std::fs::write(repo.join("file.txt"), "x").unwrap();
        git_in(&repo, &["add", "file.txt"]).await;

        // A pre-commit hook that sleeps 2 s: the commit cannot finish inside 1 s.
        let hooks = dir.path().join("hooks");
        std::fs::create_dir_all(&hooks).unwrap();
        let hook = hooks.join("pre-commit");
        std::fs::write(&hook, "#!/bin/sh\nsleep 2\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        git_in(
            &repo,
            &["config", "core.hooksPath", &hooks.display().to_string()],
        )
        .await;

        let commit_args = vec!["-m".to_string(), "x".to_string()];

        // 1000 ms: the hook is still sleeping — the commit is cut.
        let err = execute_git(
            &serde_json::json!({
                "subcommand": "commit",
                "args": commit_args,
                "cwd": repo,
                "timeout_ms": 1000,
            }),
            None,
            None,
        )
        .await
        .expect_err("1000ms must cut a commit whose hook sleeps 2s");
        let msg = err.to_string();
        assert!(
            msg.contains("1000"),
            "the error states the applied limit, got: {msg}"
        );
        assert!(
            msg.contains("timeout_ms"),
            "the error reminds about timeout_ms, got: {msg}"
        );
        assert!(
            msg.contains("background"),
            "the error reminds about background, got: {msg}"
        );

        // 5000 ms: the hook finishes and the commit lands.
        let out = execute_git(
            &serde_json::json!({
                "subcommand": "commit",
                "args": commit_args,
                "cwd": repo,
                "timeout_ms": 5000,
            }),
            None,
            None,
        )
        .await
        .expect("5000ms lets the 2s hook finish");
        assert!(
            !out.to_lowercase().contains("timed out"),
            "a commit inside its budget is not flagged: {out}"
        );
    }

    // With no timeout_ms configured, the default budget (120 s) is not a kill
    // order: the command falls to background. Driven with a short injected
    // budget so the test does not wait out the default.
    #[tokio::test]
    async fn git_without_a_configured_timeout_falls_to_background() {
        if !matches!(ShellKind::detect(), ShellKind::Bash) {
            return;
        }
        if std::process::Command::new("git")
            .arg("--version")
            .output()
            .is_err()
        {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        git_in(&repo, &["init"]).await;
        git_in(&repo, &["config", "user.name", "t"]).await;
        git_in(&repo, &["config", "user.email", "t@t"]).await;
        std::fs::write(repo.join("file.txt"), "x").unwrap();
        git_in(&repo, &["add", "file.txt"]).await;

        let hooks = dir.path().join("hooks");
        std::fs::create_dir_all(&hooks).unwrap();
        let hook = hooks.join("pre-commit");
        std::fs::write(&hook, "#!/bin/sh\nsleep 2\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        git_in(
            &repo,
            &["config", "core.hooksPath", &hooks.display().to_string()],
        )
        .await;

        // No timeout_ms in the args: the default budget applies, and the
        // command moves to background instead of being killed. Driven through
        // the git core with a short injected budget so the test does not wait
        // out the 120 s default.
        let out = run_git_with_timeout(
            &serde_json::json!({
                "subcommand": "commit",
                "args": ["-m", "x"],
                "cwd": repo,
            }),
            1000,
            None,
            None,
            Some("off"),
        )
        .await
        .expect("no configured timeout must fall to background");
        assert!(
            out.contains("moved to background"),
            "the command reports the move to background, got: {out}"
        );
        assert!(
            out.contains("task_id"),
            "the model gets a task_id to poll, got: {out}"
        );
    }
}

/// Entry point for the BashWithLog tool (public form used in tests and simple callers).
/// Full stdout+stderr of `command` goes to a log file; the model never sees raw output.
/// If `read_after` is set, that command is run against the log and its output is returned.
/// If `read_after` is absent, the last 20 lines of the log + the log path are returned.
pub async fn execute_bash_with_log(args: &BashArgs) -> anyhow::Result<String> {
    execute_bash_with_log_and_notify(args, None, None, None, None).await
}

/// Extended form with an optional injection channel for background task notifications.
///
/// The timeout comes from `args.timeout_ms`, resolved with the shared rules:
/// no `timeout_ms` means the 120 s default budget; a larger ask is clamped to
/// the 600 s cap. When the budget expires the command is cut with an error —
/// unless the model configured no timeout, in which case the command falls to
/// background (it keeps running and the model gets a task_id to poll).
///
/// `cancel` is the turn's token: when the person stops the turn the whole
/// command tree is stopped, not only the shell.
///
/// `jail` is the YOLO jail (P5) when this call has one: the command then runs
/// wrapped in `bwrap`, with the person's home read-only and only the agent's
/// folder writable. `None` — every other mode — runs exactly as before.
///
/// `filter_jail` is where `read_after` runs. It differs from `jail` only for a
/// command a person let out of the jail: they said yes to that command, not to
/// the model's own shell line over its output.
pub async fn execute_bash_with_log_and_notify(
    args: &BashArgs,
    injection_tx: Option<tokio::sync::mpsc::UnboundedSender<String>>,
    cancel: Option<CancellationToken>,
    jail: Option<&blazer_common::sandbox::AgentJail>,
    filter_jail: Option<&blazer_common::sandbox::AgentJail>,
) -> anyhow::Result<String> {
    // The recovery point the `git` tool saves, for a git line that comes
    // through the shell instead (lote 220, decision of 13-12-2026). What used
    // to justify refusing these lines outright is now what makes them safe to
    // run. It is saved before the line starts, background tasks included, and
    // its note rides in the result so the model and the person know where the
    // work they are about to lose can be found.
    let backup_note =
        crate::tools::git_backup::backup_before_shell(&args.command, args.cwd.as_deref()).await;
    let result = run_bash_with_log(args, injection_tx, cancel, jail, filter_jail).await;
    match result {
        Ok(output) => Ok(match backup_note {
            Some(note) => format!("{note}\n\n{output}"),
            None => output,
        }),
        // A line can fail half-way, which is when a recovery point matters
        // most: where it is travels with the error too.
        Err(error) => Err(match backup_note {
            Some(note) => anyhow::anyhow!("{note}\n\n{error}"),
            None => error,
        }),
    }
}

async fn run_bash_with_log(
    args: &BashArgs,
    injection_tx: Option<tokio::sync::mpsc::UnboundedSender<String>>,
    cancel: Option<CancellationToken>,
    jail: Option<&blazer_common::sandbox::AgentJail>,
    filter_jail: Option<&blazer_common::sandbox::AgentJail>,
) -> anyhow::Result<String> {
    // Reject empty/whitespace-only commands up front. Wrapping an empty command
    // as `( )` produces a bash syntax error ("...cerca del elemento inesperado
    // `)'") that spams the session and can't be recovered from cleanly. This
    // single chokepoint covers both the foreground and background paths.
    if args.command.trim().is_empty() {
        return Err(anyhow::anyhow!(
            "bash: empty command — nothing to run. Provide a non-empty `command`."
        ));
    }
    let log_path = blazer_tmp_log_path()?;
    if let Some(parent) = log_path.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }

    if args.background {
        return spawn_background_task(
            &args.command,
            log_path,
            injection_tx,
            args.cwd.as_deref(),
            jail,
        )
        .await;
    }

    let timeout_ms = blazer_common::tools::resolve_timeout_ms(args.timeout_ms);
    let output =
        run_foreground_with_log(
            args,
            timeout_ms,
            log_path,
            injection_tx,
            cancel,
            jail,
            filter_jail,
        )
        .await?;
    // A write the cage refused has to say it was the cage, and how it opens
    // (lote 226): the person read «Read-only file system» as a broken machine
    // while the answer was one line in their own config.
    let output = match jail_read_only_note(&output, jail.is_some()) {
        Some(note) => format!("{output}\n\n{note}"),
        None => output,
    };
    // A read of a file through the shell is the same read, one round trip and
    // no line numbers later. Say so once, at the moment it happens.
    Ok(match file_read_nudge(&args.command) {
        Some(note) => format!("{output}\n\n{note}"),
        None => output,
    })
}

/// The one note a command gets when the cage refused a write.
///
/// `auto` mounts the project and the toolchain caches read-write and the rest
/// of the home read-only; a shared lock or a cache somewhere else fails with
/// EROFS and nothing said whose rule it was. Model-facing, in English like the
/// other notes here, and it names the two places the person opens a path:
/// `[sandbox] writable_paths` in their client config, or the server's for a
/// job (lote 226).
pub(crate) fn jail_read_only_note(output: &str, in_jail: bool) -> Option<&'static str> {
    // The same wall, met from the other side: systemd and the desktop answer on
    // the session bus, and there is none inside.
    let no_bus = ["Failed to connect to bus", "Failed to connect to user scope bus"]
        .iter()
        .any(|line| output.contains(line));
    if !in_jail || !(no_bus || output.contains("Read-only file system")) {
        return None;
    }
    if no_bus {
        return Some(
            "Note: that failed because this mode runs commands inside a sandbox, where systemd \
             and the desktop session cannot be reached. If the work needs it, repeat the same \
             command with `outside_jail` and the reason: the person decides on a card.",
        );
    }
    Some(
        "Note: that path is read-only inside the sandbox this mode runs commands in. \
         The cage mounts the project and the toolchain caches writable. If the work needs to \
         write there, repeat the same command with `outside_jail` and the reason: the person \
         decides on a card. For a path every command needs, they can list it under `[sandbox] \
         writable_paths` in their blazer-client.toml (or in the server's `[sandbox] \
         writable_paths` for a job), and the next turn mounts it read-write.",
    )
}

/// The one-line nudge appended to a `bash` result that was really a file read
/// (or a file edit with `sed -i`).
///
/// Model-facing, one sentence, and never a block: the model's mania of reading
/// a file in pieces with `sed -n A,Bp` costs a round trip of a second each and
/// hides the line numbers `read_file` gives (30-11, Inkling). The description
/// now says so too, but a description is advice and this is a reminder at the
/// exact moment the model took the long way.
///
/// Deliberately narrow: only a command that is *just* one read of a path. A
/// pipe (`cat f | grep x`), a redirect, a compound (`&&`, `;`) or a heredoc is
/// a pipeline doing real work, and telling the model to open `read_file` there
/// would be noise.
pub(crate) fn file_read_nudge(command: &str) -> Option<&'static str> {
    const READ_NOTE: &str = "Note: that was a plain file read. Use read_file with offset/limit next time — it numbers the lines and costs one call.";
    const EDIT_NOTE: &str =
        "Note: sed -i edited the file without showing what changed. Use edit_file next time.";

    let command = command.trim();
    if command.is_empty() {
        return None;
    }
    // Anything that makes it more than one plain read.
    for marker in ["|", ";", "&&", ">", "<", "$(", "`", "&"] {
        if command.contains(marker) {
            return None;
        }
    }
    let mut words = command.split_whitespace();
    let program = words.next()?.rsplit('/').next()?;
    let rest: Vec<&str> = words.collect();
    // A path, not a flag and not stdin: `head -20` with nothing else is a
    // filter over a pipe that is not here, so it is not a read of a file.
    let is_path = |word: &&str| {
        !word.starts_with('-') && *word != "-" && (word.contains('.') || word.contains('/'))
    };
    let reads_a_path = rest.iter().any(is_path);

    match program {
        "cat" | "head" | "tail" | "more" | "less" | "bat" | "nl" | "tac" => {
            reads_a_path.then_some(READ_NOTE)
        }
        "sed" => {
            if rest
                .iter()
                .any(|word| word.starts_with("-i") || *word == "--in-place")
            {
                return reads_a_path.then_some(EDIT_NOTE);
            }
            // `-n` or a `1,40p` script: the piecemeal read this is about.
            let range = rest.iter().any(|word| {
                word.starts_with("-n")
                    || (word.ends_with('p') && word.chars().any(|c| c.is_ascii_digit()))
            });
            (range && reads_a_path).then_some(READ_NOTE)
        }
        _ => None,
    }
}

/// Foreground core with an explicit budget, split out so tests can drive the
/// timeout without waiting out the 120 s default.
async fn run_foreground_with_log(
    args: &BashArgs,
    timeout_ms: u64,
    log_path: PathBuf,
    injection_tx: Option<tokio::sync::mpsc::UnboundedSender<String>>,
    cancel: Option<CancellationToken>,
    jail: Option<&blazer_common::sandbox::AgentJail>,
    filter_jail: Option<&blazer_common::sandbox::AgentJail>,
) -> anyhow::Result<String> {
    // spawn_shell_child already chooses the platform shell and owns both log
    // file descriptors. Wrapping another shell/redirection here opened the
    // same file a second time; on Windows Out-File then failed with "file is
    // being used by another process" before the user's command could run.
    let shell_cmd = args.command.clone();

    // Spawn the child and wait with a timeout. On timeout the outcome depends
    // on who set the budget: the model's own timeout means "cut it", the
    // default means "it is taking long, move it to background".
    let mut child = match spawn_shell_child(&shell_cmd, args.cwd.as_deref(), &log_path, jail) {
        Ok(child) => child,
        Err(e) => {
            return Err(e);
        }
    };
    let cancel = cancel.unwrap_or_default();
    let waited = tokio::select! {
        biased;
        _ = cancel.cancelled() => {
            // Stopping the turn stops the build, not only the shell that started it.
            child.stop().await;
            return Err(anyhow::anyhow!("Command cancelled: the turn was stopped."));
        }
        waited = tokio::time::timeout(tokio::time::Duration::from_millis(timeout_ms), child.wait()) => waited,
    };
    if waited.is_err() {
        if args.timeout_ms.is_some() {
            // The model chose this budget: stop the whole tree so it doesn't
            // become an orphan, and report the applied limit.
            child.stop().await;
            return Err(anyhow::anyhow!(
                blazer_common::tools::timeout_error_message("bash", timeout_ms)
            ));
        }
        // No configured timeout: the default budget expired — hand the
        // command to the background registry instead of killing it, so a
        // long build keeps running and the model can poll it.
        let message = register_background_child(child, &args.command, log_path, injection_tx).await;
        return Ok(format!(
            "Command outlived its default {timeout_ms}ms timeout and moved to background.\n{message}"
        ));
    }

    if let Some(ref read_cmd) = args.read_after {
        let result = {
            let log_str = log_path.to_str().unwrap_or_default();
            // Dispatch read_after through the platform shell.
            // Bash uses the $1 positional trick to avoid double-interpreting metacharacters;
            // on other shells we embed the path directly.
            let child_result = {
                // Through the same shell and the same jail as the command it
                // filters: `read_after` is free-form shell too (`grep x > ~/f`),
                // so leaving it outside would be a way around the jail.
                match shell_command(
                    read_after_args(read_cmd, log_str),
                    args.cwd.as_deref(),
                    filter_jail,
                ) {
                    Ok(mut c) => {
                        #[cfg(target_os = "windows")]
                        c.creation_flags(super::process_tree::CREATE_NO_WINDOW);
                        // `output()` used to pipe both streams for us; the tree
                        // spawns the command as it is.
                        c.stdout(std::process::Stdio::piped())
                            .stderr(std::process::Stdio::piped());
                        match ChildTree::spawn(c) {
                            Ok(mut read_child) => read_child
                                .wait_with_output()
                                .await
                                .map_err(|error| error.to_string()),
                            Err(error) => Err(error.to_string()),
                        }
                    }
                    // The jail refused to start, and its sentence is what the
                    // model has to read (lote 132).
                    Err(error) => Err(format!("{error:#}")),
                }
            };
            match child_result {
                Ok(output) => String::from_utf8_lossy(&output.stdout).to_string(),
                Err(e) => format!("[read_after error: {}]", e),
            }
        };
        // `read_after` is the model's own filter, and `cat` is a filter too:
        // what it prints is cut like any other output.
        Ok(format!(
            "{}\n{FULL_LOG_FOOTER_PREFIX}{}",
            cap_output_bytes(&result),
            log_path.display()
        ))
    } else {
        // Only the end of the log is read: a command that prints two gigabytes
        // (a runaway loop, a build with -v) used to be loaded whole into the
        // TUI's heap just to keep its last twenty lines.
        let (content, total) = log_tail(&log_path).await;
        let lines: Vec<&str> = content.lines().collect();
        let tail_start = lines.len().saturating_sub(20);
        let tail = lines[tail_start..].join("\n");
        // How much the command wrote, when that is more than one result may
        // carry: on 2026-11-13 nobody could tell which command had printed
        // 107 MB, and the log is the only place that says so.
        let log_bytes = tokio::fs::metadata(&log_path)
            .await
            .map(|meta| meta.len())
            .unwrap_or(0);
        let size = if log_bytes > MAX_OUTPUT_BYTES as u64 {
            format!(", {}", blazer_common::image_limits::human_bytes(log_bytes))
        } else {
            String::new()
        };
        // Twenty lines are not twenty short lines.
        Ok(format!(
            "{}\n{} ({} total lines{}). Use Bash with read_after to filter.]",
            cap_output_bytes(&tail),
            LOG_FOOTER_PREFIX,
            total,
            size
        ))
    }
}

/// Bytes of a command's log kept in memory to show the model how it ended.
const LOG_TAIL_BYTES: u64 = 64 * 1024;

/// The last [`LOG_TAIL_BYTES`] of `path`, and how many lines the whole file
/// holds — in one pass, and without ever loading the file whole.
async fn log_tail(path: &std::path::Path) -> (String, usize) {
    use tokio::io::AsyncReadExt;
    let Ok(mut file) = tokio::fs::File::open(path).await else {
        return (String::new(), 0);
    };
    let keep = LOG_TAIL_BYTES as usize;
    // Grows to twice the tail and is then trimmed back in one move: a
    // byte-by-byte ring took seconds on a log of gigabytes.
    let mut tail: Vec<u8> = Vec::with_capacity(2 * keep);
    let mut lines = 0usize;
    let mut chunk = vec![0u8; 64 * 1024];
    loop {
        let read = match file.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(read) => read,
        };
        lines += chunk[..read].iter().filter(|byte| **byte == b'\n').count();
        tail.extend_from_slice(&chunk[..read]);
        if tail.len() > 2 * keep {
            tail.drain(..tail.len() - keep);
        }
    }
    let start = tail.len().saturating_sub(keep);
    let kept = String::from_utf8_lossy(&tail[start..]).to_string();
    (kept, lines)
}

/// Spawns a shell child process for the given command string without waiting.
/// Returns the `Child` handle so the caller can wait on it (and kill it if needed).
///
/// `log_path` receives the shell's own stdio, including the command's output.
/// This is deliberately configured on the child process rather than by
/// wrapping the model's command in shell-level redirection. A syntax error or
/// heredoc warning is emitted while the shell parses the line, before an
/// in-command redirection could take effect. Two things followed from the old
/// arrangement (both seen live 2026-09-12):
///
/// * the text was painted straight onto the terminal, over the TUI, tearing
///   the swarm grid apart without killing a single agent, and
/// * it never reached the log, so the model re-ran the same broken heredoc
///   blind to the reason.
///
/// Pointing the shell's fds at the log file fixes both at once: the diagnostic
/// is captured where the model will read it, and nothing touches the terminal.
/// stdin is /dev/null — an inherited stdin would have the child competing with
/// the TUI for the user's keystrokes.
fn spawn_shell_child(
    cmd: &str,
    cwd: Option<&std::path::Path>,
    log_path: &std::path::Path,
    jail: Option<&blazer_common::sandbox::AgentJail>,
) -> anyhow::Result<ChildTree> {
    let mut command = shell_command(non_interactive_shell_args(cmd), cwd, jail)?;
    if let Some(cwd) = cwd {
        command.current_dir(cwd);
    }

    if let Some(parent) = log_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path)?;
    // One handle per fd: a File can only be consumed once by Stdio.
    let log_err = log.try_clone()?;
    command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::from(log))
        .stderr(std::process::Stdio::from(log_err));

    Ok(ChildTree::spawn(command)?)
}

/// The shell this machine runs commands with, spelled as `Command::new` wants
/// it. Anything that has to run a command outside the bash tool asks here
/// instead of writing `sh`, which Windows does not have (lote 130).
pub(crate) fn shell_program() -> &'static str {
    match ShellKind::detect() {
        ShellKind::Bash => "bash",
        ShellKind::Pwsh => "pwsh",
        ShellKind::PowerShell => "powershell",
        ShellKind::Cmd => "cmd",
    }
}

/// The shell's own arguments for a one-shot, non-interactive command.
///
/// One list for the plain run and for the jail: `bwrap` takes the program and
/// its arguments at the end of its own argv, so both cases end with exactly
/// these, and the command the model wrote is never re-quoted on the way.
pub(crate) fn non_interactive_shell_args(cmd: &str) -> Vec<String> {
    match ShellKind::detect() {
        ShellKind::Bash => vec!["-c".to_string(), cmd.to_string()],
        ShellKind::Pwsh | ShellKind::PowerShell => vec![
            "-NoProfile".to_string(),
            "-NonInteractive".into(),
            "-Command".into(),
            cmd.to_string(),
        ],
        ShellKind::Cmd => vec!["/C".to_string(), cmd.to_string()],
    }
}

/// The shell's arguments for `read_after`: the model's own filter applied to
/// the log. Bash keeps the `$1` positional trick so a path with spaces or
/// metacharacters is not interpreted twice; the other shells embed it.
fn read_after_args(read_cmd: &str, log_str: &str) -> Vec<String> {
    match ShellKind::detect() {
        ShellKind::Bash => vec![
            "-c".to_string(),
            format!("{read_cmd} \"$1\""),
            "--".to_string(),
            log_str.to_string(),
        ],
        ShellKind::Pwsh | ShellKind::PowerShell => vec![
            "-NoProfile".to_string(),
            "-NonInteractive".into(),
            "-Command".into(),
            format!("{read_cmd} '{log_str}'"),
        ],
        ShellKind::Cmd => vec!["/C".to_string(), format!("{read_cmd} \"{log_str}\"")],
    }
}

/// The command that runs `shell_args` on this platform: the shell itself, or
/// that same shell inside `bwrap` when the call has a jail (P5).
///
/// The jail can refuse to be built — a folder it has to start in is gone — and
/// then the answer is its sentence, not bwrap's text (lote 132).
fn shell_command(
    shell_args: Vec<String>,
    cwd: Option<&std::path::Path>,
    jail: Option<&blazer_common::sandbox::AgentJail>,
) -> anyhow::Result<Command> {
    let Some(jail) = jail else {
        let mut command = Command::new(shell_program());
        command.args(&shell_args);
        return Ok(command);
    };
    // Where the jail starts: the call's own folder, or the agent's folder.
    let start = cwd.unwrap_or(&jail.workspace);
    let invocation = blazer_common::sandbox::build_agent_jail(&shell_args, start, jail)?;
    Ok(Command::from(invocation.into_std_command()))
}

/// Generates a unique `.log` path under `~/.blazer/tmp/` for command output.
pub(crate) fn blazer_tmp_log_path() -> anyhow::Result<PathBuf> {
    let id = uuid::Uuid::new_v4();
    let dir = blazer_common::machine_guard::scratch_dir("tmp");
    // A fresh install has no `~/.blazer/tmp` yet, and every caller opens the
    // log with `create(true)`, which does not make folders: the first `git`
    // an agent ran failed with "No such file or directory" (17-11).
    std::fs::create_dir_all(&dir)?;
    Ok(dir.join(format!("{id}.log")))
}

async fn spawn_background_task(
    command: &str,
    log_path: PathBuf,
    injection_tx: Option<tokio::sync::mpsc::UnboundedSender<String>>,
    cwd: Option<&std::path::Path>,
    jail: Option<&blazer_common::sandbox::AgentJail>,
) -> anyhow::Result<String> {
    // The child owns stdout/stderr redirection in spawn_shell_child. Its exit
    // status is recorded in the task registry, so no shell-level redirection
    // or Add-Content trailer is needed here either.
    let shell_cmd = command.to_string();
    let child = spawn_shell_child(&shell_cmd, cwd, &log_path, jail)?;
    Ok(register_background_child(child, command, log_path, injection_tx).await)
}

/// Register an already-spawned child as a background task and return the
/// task_id message the model polls with read_task_output/wait_task. Shared by
/// the explicit background path and by a foreground command that outlived its
/// default timeout.
async fn register_background_child(
    mut child: ChildTree,
    command: &str,
    log_path: PathBuf,
    injection_tx: Option<tokio::sync::mpsc::UnboundedSender<String>>,
) -> String {
    let task_id = uuid::Uuid::new_v4().to_string();
    let pid = child.id();
    let task = crate::tools::task_registry::BackgroundTask {
        id: task_id.clone(),
        command: command.to_string(),
        status: crate::tools::task_registry::TaskStatus::Running,
        log_path: log_path.clone(),
        pid,
        started_at: chrono::Utc::now(),
        completed_at: None,
    };
    crate::tools::task_registry::global_registry().insert_watched(task, injection_tx.as_ref());

    let tid = task_id.clone();
    tokio::spawn(async move {
        let status = child.wait().await;
        let exit_code = status.ok().and_then(|s| s.code()).unwrap_or(-1);
        let task_status = if exit_code == 0 {
            crate::tools::task_registry::TaskStatus::Completed(exit_code)
        } else {
            crate::tools::task_registry::TaskStatus::Failed(format!("exit code {}", exit_code))
        };
        crate::tools::task_registry::global_registry().update_status_with_notification(
            &tid,
            task_status,
            Some(chrono::Utc::now()),
            injection_tx.as_ref(),
        );
    });

    format!(
        "Background task started.\ntask_id: {}\nlog: {}\nUse ReadTaskOutput(\"{}\") to check output.",
        task_id, log_path.display(), task_id
    )
}

/// Execute a shell command with timeout
async fn execute_with_timeout(
    command: &str,
    cwd: Option<&std::path::Path>,
    timeout_seconds: u64,
) -> anyhow::Result<String> {
    let mut cmd = match ShellKind::detect() {
        ShellKind::Pwsh => {
            let mut c = Command::new("pwsh");
            c.args(["-NoProfile", "-NonInteractive", "-Command", command]);
            c
        }
        ShellKind::PowerShell => {
            let mut c = Command::new("powershell");
            c.args(["-NoProfile", "-NonInteractive", "-Command", command]);
            c
        }
        ShellKind::Bash => {
            let mut c = Command::new("bash");
            c.args(["-c", command]);
            c
        }
        ShellKind::Cmd => {
            let mut c = Command::new("cmd");
            c.args(["/C", command]);
            c
        }
    };
    if let Some(cwd) = cwd {
        cmd.current_dir(cwd);
    }

    let mut child = ChildTree::spawn(cmd)?;
    let output = match timeout(
        Duration::from_secs(timeout_seconds),
        child.wait_with_output(),
    )
    .await
    {
        Ok(output) => output?,
        Err(_) => {
            child.stop().await;
            anyhow::bail!(
                "Command timed out after {timeout_seconds}s and was stopped with everything it started."
            );
        }
    };

    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();

    let raw = if output.status.success() {
        // Return stdout, fall back to stderr if stdout is empty (e.g. cargo check)
        if stdout.is_empty() && !stderr.is_empty() {
            stderr
        } else {
            stdout
        }
    } else {
        // Non-zero exit: return combined output so the model can reason about the failure.
        let code = output.status.code().unwrap_or(-1);
        let combined = match (stdout.trim().is_empty(), stderr.trim().is_empty()) {
            (false, false) => format!("stdout:\n{stdout}\nstderr:\n{stderr}"),
            (false, true) => stdout,
            (true, false) => stderr,
            (true, true) => String::new(),
        };
        format!("[exit code {code}]\n{combined}")
    };

    truncate_if_long(raw).await
}

// =============================================================================
// Output truncation — saves full output to ~/.blazer/tmp/{uuid}.txt when long
// =============================================================================

/// Returns a truncated view of `output` when it exceeds MAX_OUTPUT_LINES or
/// MAX_OUTPUT_BYTES. The full output is persisted to ~/.blazer/tmp/ so the
/// agent can read it later with ReadFile + offset/limit.
pub(crate) async fn truncate_if_long(output: String) -> anyhow::Result<String> {
    // The spill is a file anyone can read later: mask credentials BEFORE the
    // text is split or written, not only in what is handed back.
    let output = super::secrets::redact(&output).into_owned();
    let lines: Vec<&str> = output.lines().collect();
    if lines.len() <= MAX_OUTPUT_LINES && output.len() <= MAX_OUTPUT_BYTES {
        return Ok(output);
    }

    let total = lines.len();

    // Save full output to a temp file
    let tmp_path = blazer_tmp_path()?;
    if let Some(parent) = tmp_path.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    tokio::fs::write(&tmp_path, &output).await?;

    // Lines first, then bytes: the lines that are kept can still be enormous.
    let by_lines = if total > MAX_OUTPUT_LINES {
        let head = lines[..HEAD_LINES].join("\n");
        let tail = lines[total - TAIL_LINES..].join("\n");
        let omitted = total - HEAD_LINES - TAIL_LINES;
        format!("{head}\n\n...[{omitted} lines omitted]...\n\n{tail}")
    } else {
        lines.join("\n")
    };

    Ok(format!(
        "{view}\n\n\
        {TRUNCATED_FOOTER_PREFIX}{total} lines total. \
        Full output saved to {path} — use ReadFile with offset/limit to navigate.]",
        view = cap_output_bytes(&by_lines),
        path = tmp_path.display()
    ))
}

/// The shared scratch directory for ephemeral tool outputs: `~/.blazer/tmp/`.
///
/// Every tool that spills large output to disk (bash truncation, browser
/// content/console/snapshot spills, browser + computer-use screenshots,
/// background-task logs) writes here so a single retention policy applies:
/// [`cleanup_old_tmp_files`] sweeps files older than 7 days. Falls back to the
/// system temp dir if the home directory can't be resolved.
pub(crate) fn blazer_tmp_dir() -> PathBuf {
    blazer_common::machine_guard::scratch_dir("tmp")
}

/// Generates a unique path under ~/.blazer/tmp/ for storing command output.
pub(crate) fn blazer_tmp_path() -> anyhow::Result<PathBuf> {
    let id = uuid::Uuid::new_v4();
    Ok(blazer_tmp_dir().join(format!("{id}.txt")))
}

/// Clean up temp files in ~/.blazer/tmp older than 7 days.
///
/// Descends one level, because not everything writing here writes flat:
/// direct-mode `web_fetch` spills whole pages into `tmp/web_fetch/`, and a
/// sweep that only looked at the top level never touched them. The retention
/// that path documents — "the existing 7-day sweep, no new code" — did not
/// exist for it; the files accumulated forever.
///
/// One level, not a full walk: everything here is written by Blazer itself in a
/// known shape, and an unbounded recursive delete under a path derived from
/// `$HOME` is a much worse thing to get wrong than a stale file.
pub fn cleanup_old_tmp_files() {
    crate::tools::task_registry::global_registry().evict_completed(3600);

    let tmp = blazer_common::machine_guard::scratch_dir("tmp");
    let cutoff = std::time::SystemTime::now() - std::time::Duration::from_secs(7 * 24 * 3600);
    // A background task that has been quiet for a week is still running, and
    // its log is where its output will appear. It belongs to the session that
    // started it, so age alone does not make it sweepable.
    let running: Vec<PathBuf> = crate::tools::task_registry::global_registry()
        .list()
        .into_iter()
        .filter(|task| {
            matches!(
                task.status,
                crate::tools::task_registry::TaskStatus::Running
            )
        })
        .map(|task| task.log_path)
        .collect();
    sweep_dir_older_than(&tmp, cutoff, &running);
    if let Ok(entries) = std::fs::read_dir(&tmp) {
        for entry in entries.flatten() {
            if entry.metadata().map(|m| m.is_dir()).unwrap_or(false) {
                sweep_dir_older_than(&entry.path(), cutoff, &running);
            }
        }
    }
}

/// Delete the FILES directly inside `dir` older than `cutoff`, except those in
/// `keep` (the logs of tasks that are still running). Subdirectories are left
/// alone — the caller decides how deep to go.
fn sweep_dir_older_than(
    dir: &std::path::Path,
    cutoff: std::time::SystemTime,
    keep: &[PathBuf],
) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(meta) = entry.metadata() else { continue };
        if meta.is_dir() {
            continue;
        }
        let path = entry.path();
        if keep.iter().any(|kept| kept == &path) {
            continue;
        }
        if meta.modified().map(|t| t < cutoff).unwrap_or(false) {
            let _ = std::fs::remove_file(path);
        }
    }
}

// =============================================================================
// PersistentShell — keeps a bash process alive between tool calls
// =============================================================================

/// A persistent shell process that keeps state between tool calls.
/// Variables, working directory, and background processes persist across calls.
pub struct PersistentShell {
    stdin: Arc<Mutex<ChildStdin>>,
    stdout: Arc<Mutex<BufReader<ChildStdout>>>,
    shell: ShellKind,
}

impl PersistentShell {
    pub async fn new() -> anyhow::Result<Self> {
        let shell = ShellKind::detect();
        let mut cmd = match &shell {
            ShellKind::Bash => {
                let mut c = tokio::process::Command::new("bash");
                c.args(["--norc", "--noprofile"]);
                c
            }
            ShellKind::Pwsh => {
                let mut c = tokio::process::Command::new("pwsh");
                c.args(["-NoProfile", "-NonInteractive"]);
                c
            }
            ShellKind::PowerShell => {
                let mut c = tokio::process::Command::new("powershell");
                c.args(["-NoProfile", "-NonInteractive"]);
                c
            }
            ShellKind::Cmd => {
                let mut c = tokio::process::Command::new("cmd");
                c.arg("/Q"); // quiet: suppresses command echoing to stdout
                c
            }
        };
        #[cfg(target_os = "windows")]
        cmd.creation_flags(super::process_tree::CREATE_NO_WINDOW);
        cmd.stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null()); // discard stderr — avoids pipe buffer deadlock
        let mut child = cmd.spawn()?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| anyhow::anyhow!("no stdin"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| anyhow::anyhow!("no stdout"))?;
        // Detach: don't wait for child, it runs as long as the shell is alive
        tokio::spawn(async move {
            let _ = child.wait().await;
        });
        Ok(Self {
            stdin: Arc::new(Mutex::new(stdin)),
            stdout: Arc::new(Mutex::new(BufReader::new(stdout))),
            shell,
        })
    }

    /// Run a command in the persistent shell. Returns stdout output.
    /// Uses a unique sentinel to detect end-of-output.
    /// Times out after 30 seconds and returns `Err` if the sentinel never appears.
    pub async fn run(&self, command: &str) -> anyhow::Result<String> {
        let sentinel = format!("__BLAZER_DONE_{}__", uuid::Uuid::new_v4().simple());
        // Sentinel emission varies by shell: bash/pwsh use single-quoted echo, cmd uses unquoted echo.
        let full_cmd = match self.shell {
            ShellKind::Bash => format!("{}\necho '{}'\n", command, sentinel),
            ShellKind::Pwsh | ShellKind::PowerShell => {
                format!("{}\nWrite-Output '{}'\n", command, sentinel)
            }
            ShellKind::Cmd => format!("{}\r\necho {}\r\n", command, sentinel),
        };

        let mut stdin = self.stdin.lock().await;
        stdin.write_all(full_cmd.as_bytes()).await?;
        stdin.flush().await?;
        drop(stdin);

        let mut stdout = self.stdout.lock().await;
        let mut output = String::new();
        let mut line = String::new();

        let read_result = timeout(Duration::from_secs(30), async {
            loop {
                line.clear();
                let n = stdout.read_line(&mut line).await?;
                if n == 0 {
                    break;
                } // EOF
                if line.trim() == sentinel {
                    break;
                }
                output.push_str(&line);
            }
            anyhow::Ok(())
        })
        .await;

        match read_result {
            Ok(Ok(())) => Ok(output),
            Ok(Err(e)) => Err(e),
            Err(_) => Err(anyhow::anyhow!("PersistentShell::run timed out after 30s")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use blazer_common::tools::{BashConfig, BashPermission};

    /// Lote 226 — a write the cage refused says it was the cage, and where the
    /// door is. `cargo-safe`'s lock failed with EROFS and the person read it
    /// as a broken machine.
    #[test]
    fn a_read_only_failure_inside_the_cage_says_it_is_the_cage() {
        let output = "bash: line 1: /home/ana/proyectos/blazer/worktrees/.cargo.lock: \
                      Read-only file system";
        let note = jail_read_only_note(output, true).expect("the cage explains itself");
        assert!(note.contains("sandbox"), "{note}");
        assert!(note.contains("writable_paths"), "{note}");
        assert!(
            note.contains("blazer-client.toml"),
            "and it says where the list is: {note}"
        );
        // Outside the cage the message is the command's own business, and a
        // failure that is not about a read-only path gets no lecture.
        assert!(jail_read_only_note(output, false).is_none());
        assert!(jail_read_only_note("bash: nope: command not found", true).is_none());
    }

    /// A command whose output went to a log only shows its last lines, and it
    /// used to load the whole file to find them: a runaway command that printed
    /// two gigabytes was two gigabytes in the heap.
    #[tokio::test]
    async fn the_log_is_read_from_its_end_and_never_whole() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cmd.log");
        let body = format!("PRINCIPIO\n{}ULTIMA\n", "x".repeat(5 * 1024 * 1024));
        std::fs::write(&path, body).unwrap();
        let (content, total) = log_tail(&path).await;
        assert!(
            content.len() as u64 <= LOG_TAIL_BYTES,
            "{} bytes of a 5 MB log were kept",
            content.len()
        );
        assert!(content.ends_with("ULTIMA\n"), "the end is what is kept");
        assert!(
            !content.contains("PRINCIPIO"),
            "the start of a huge log is not needed"
        );
        assert_eq!(total, 2, "every line is counted, kept or not");
    }

    /// 09-11, item 10: on Windows the bash tool runs PowerShell, but models wrote
    /// Git-Bash paths (`cd /e/fenix/Deck`) because the prompt never said what the
    /// shell was or what a path looks like. The environment block must say so.
    #[test]
    fn the_windows_environment_says_powershell_and_drive_letter_paths() {
        let text = environment_info_for("windows", "x86_64", ShellKind::PowerShell);
        assert!(text.contains("Windows PowerShell 5"), "{text}");
        assert!(
            text.contains(r"E:\fenix\Deck"),
            "shows the path form: {text}"
        );
        assert!(
            text.contains("/e/fenix/Deck") && text.contains("do not exist"),
            "says the Git-Bash form is not valid here: {text}"
        );
    }

    #[test]
    fn the_unix_environment_does_not_talk_about_drive_letters() {
        let text = environment_info_for("linux", "x86_64", ShellKind::Bash);
        assert!(text.contains("Shell: bash"), "{text}");
        assert!(!text.contains(r"E:\"), "{text}");
    }

    #[test]
    fn commits_are_cosigned_by_blazer_once() {
        let args = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            super::coauthor_trailer("commit", &args(&["-m", "fix"]), None).as_deref(),
            Some("Co-Authored-By: Blazer <blazer@fenixmotionsystems.com>")
        );
        // Not a commit, turned off, or already in the message: nothing added.
        assert_eq!(super::coauthor_trailer("push", &args(&[]), None), None);
        assert_eq!(
            super::coauthor_trailer("commit", &args(&["-m", "x"]), Some("off")),
            None
        );
        let signed = "fix\n\nco-authored-by: Blazer <blazer@fenixmotionsystems.com>";
        assert_eq!(
            super::coauthor_trailer("commit", &args(&["-m", signed]), None),
            None
        );
        // A custom signature replaces the default.
        assert_eq!(
            super::coauthor_trailer("commit", &args(&["-m", "x"]), Some("Bot <b@x.io>")).as_deref(),
            Some("Co-Authored-By: Bot <b@x.io>")
        );
    }

    #[test]
    fn the_sweep_keeps_the_log_of_a_background_task_that_is_still_running() {
        // A background command can go quiet for days (a server, a watcher) and
        // still be running. Its log is the only place its output will appear,
        // and it belongs to the session that started it: age alone must not
        // take it away.
        let root = tempfile::tempdir().unwrap();
        let running = root.path().join("tarea-en-marcha.log");
        let stale = root.path().join("viejo.log");
        for path in [&running, &stale] {
            std::fs::write(path, "x").unwrap();
            let file = std::fs::File::options().write(true).open(path).unwrap();
            file.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(30 * 24 * 3600))
                .unwrap();
        }

        let cutoff = std::time::SystemTime::now() - std::time::Duration::from_secs(7 * 24 * 3600);
        sweep_dir_older_than(root.path(), cutoff, std::slice::from_ref(&running));

        assert!(
            running.exists(),
            "the log of a task still running was swept away"
        );
        assert!(!stale.exists(), "a file nothing is using still goes");
    }

    #[test]
    fn the_sweep_reaches_files_one_level_down() {
        // Direct-mode web_fetch writes whole pages into tmp/web_fetch/. The
        // sweep only read the top level, so the retention that path claims to
        // rely on did not exist for it and the pages piled up forever.
        let root = tempfile::tempdir().unwrap();
        let nested = root.path().join("web_fetch");
        std::fs::create_dir_all(&nested).unwrap();

        let old_top = root.path().join("old.txt");
        let old_nested = nested.join("page.md");
        let fresh_nested = nested.join("today.md");
        for path in [&old_top, &old_nested, &fresh_nested] {
            std::fs::write(path, "x").unwrap();
        }

        // Only the two "old" files are backdated past the cutoff.
        let cutoff = std::time::SystemTime::now() - std::time::Duration::from_secs(7 * 24 * 3600);
        let stale = std::time::SystemTime::now() - std::time::Duration::from_secs(8 * 24 * 3600);
        for path in [&old_top, &old_nested] {
            let file = std::fs::File::options().write(true).open(path).unwrap();
            file.set_modified(stale).unwrap();
        }

        sweep_dir_older_than(root.path(), cutoff, &[]);
        for entry in std::fs::read_dir(root.path()).unwrap().flatten() {
            if entry.metadata().map(|m| m.is_dir()).unwrap_or(false) {
                sweep_dir_older_than(&entry.path(), cutoff, &[]);
            }
        }

        assert!(!old_top.exists(), "a stale file at the top level goes");
        assert!(!old_nested.exists(), "and so does one a level down");
        assert!(fresh_nested.exists(), "a recent file stays, wherever it is");
        assert!(nested.is_dir(), "the directory itself is never removed");
    }

    // Reported live 2026-09-12: an unterminated heredoc made bash print
    // "aviso: el documento-aquí ... está delimitado por fin-de-fichero" and a
    // syntax error straight onto the terminal, shredding the swarm grid. The
    // shell emits those while PARSING, before `( cmd ) > log 2>&1` exists, so
    // they rode the inherited stderr to the screen and never reached the log.
    // Both halves matter: nothing may touch the terminal, and the model has to
    // be able to read why its command failed.
    #[tokio::test]
    async fn a_shell_syntax_error_lands_in_the_log_instead_of_the_terminal() {
        if !matches!(ShellKind::detect(), ShellKind::Bash) {
            return; // the diagnostic wording is bash's own
        }
        let dir = tempfile::tempdir().unwrap();
        let log_path = dir.path().join("run.log");

        // An unterminated heredoc: bash cannot parse it, so it never runs and
        // never applies any redirection written inside the command.
        let child = spawn_shell_child(
            "( cat <<'PY'\nno terminator here\n ) > /dev/null 2>&1",
            None,
            &log_path,
            None,
        );
        let mut child = child.expect("the shell must spawn");
        let _ = child.wait().await;

        let logged = std::fs::read_to_string(&log_path).unwrap_or_default();
        assert!(
            logged.contains("bash:"),
            "the shell's own diagnostic must be captured in the log, \
             not written to the terminal; log was: {logged:?}"
        );
    }

    #[tokio::test]
    async fn bash_args_deserializes_all_fields() {
        let json = serde_json::json!({
            "command": "echo hello",
            "read_after": "tail -5",
            "background": false,
            "description": "Saying hello",
            "timeout_ms": 45000
        });
        let args: BashArgs = serde_json::from_value(json).unwrap();
        assert_eq!(args.command, "echo hello");
        assert_eq!(args.read_after.as_deref(), Some("tail -5"));
        assert!(!args.background);
        assert_eq!(args.description.as_deref(), Some("Saying hello"));
        assert_eq!(args.timeout_ms, Some(45_000));
    }

    #[tokio::test]
    async fn execute_with_log_creates_log_file() {
        let args = BashArgs {
            command: "echo test_output_42".to_string(),
            read_after: None,
            background: false,
            cwd: None,
            description: None,
            timeout_ms: None,
        };
        let result = execute_bash_with_log(&args).await.unwrap();
        // When read_after is None, we get last 20 lines + log path
        assert!(
            result.contains("test_output_42") || result.contains("log"),
            "result: {result}"
        );
        assert!(
            !result.contains("being used by another process"),
            "the child and a nested Out-File must not race for the log: {result}"
        );
    }

    /// Seen live 2026-11-13 on Windows: one command handed back ~107 MB. The
    /// cut was counted in lines only, so a few enormous lines went whole into
    /// the history, the emergency compaction could not shrink them and the
    /// provider refused the request. No single result may be that big.
    fn fits_in_one_result(result: &str) -> bool {
        // The cut text plus the notes and footers the harness adds around it.
        result.len() <= MAX_OUTPUT_BYTES + 1024
    }

    #[test]
    fn a_long_text_keeps_its_start_and_its_end_and_says_what_it_dropped() {
        let text = format!("INICIO{}FINAL", "é".repeat(MAX_OUTPUT_BYTES));

        let cut = cap_output_bytes(&text);

        assert!(cut.len() <= MAX_OUTPUT_BYTES + 200, "{} bytes", cut.len());
        assert!(cut.starts_with("INICIO"), "the start is kept");
        assert!(cut.ends_with("FINAL"), "the end is kept");
        assert!(
            cut.contains("bytes omitted"),
            "the model has to know something is missing"
        );
        // A text that already fits is handed back untouched.
        assert_eq!(cap_output_bytes("corto"), "corto");
    }

    #[tokio::test]
    async fn one_enormous_line_is_cut_even_when_the_line_count_is_small() {
        let raw = format!("cabecera\n{}\ncola", "x".repeat(5 * 1024 * 1024));

        let result = truncate_if_long(raw).await.unwrap();

        assert!(fits_in_one_result(&result), "{} bytes", result.len());
        assert!(result.starts_with("cabecera"));
        assert!(
            result.contains("Full output saved to"),
            "the whole text must still be reachable: {}",
            &result[result.len().saturating_sub(300)..]
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn the_tail_of_the_log_is_capped_in_bytes_not_only_in_lines() {
        let args = BashArgs {
            command: "head -c 400000 /dev/zero | tr '\\0' 'x'; echo; echo fin".to_string(),
            read_after: None,
            background: false,
            cwd: None,
            description: None,
            timeout_ms: None,
        };

        let result = execute_bash_with_log(&args).await.unwrap();

        assert!(fits_in_one_result(&result), "{} bytes", result.len());
        assert!(result.contains("fin"), "the end of the output is kept");
        assert!(result.contains(LOG_FOOTER_PREFIX), "the log is still named");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_command_that_wrote_a_huge_log_says_how_big_it_is() {
        let args = BashArgs {
            command: "head -c 400000 /dev/zero | tr '\\0' 'x'; echo; echo fin".to_string(),
            read_after: None,
            background: false,
            cwd: None,
            description: None,
            timeout_ms: None,
        };

        let result = execute_bash_with_log(&args).await.unwrap();

        assert!(
            result.contains(" KB") || result.contains(" MB"),
            "the log size is named when the command wrote more than one result carries: {result}"
        );
        assert!(result.contains(LOG_FOOTER_PREFIX), "{result}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn what_read_after_prints_is_capped_in_bytes_too() {
        let args = BashArgs {
            command: "head -c 400000 /dev/zero | tr '\\0' 'x'; echo; echo fin".to_string(),
            read_after: Some("cat".to_string()),
            background: false,
            cwd: None,
            description: None,
            timeout_ms: None,
        };

        let result = execute_bash_with_log(&args).await.unwrap();

        assert!(fits_in_one_result(&result), "{} bytes", result.len());
        assert!(
            result.contains(FULL_LOG_FOOTER_PREFIX),
            "the log is still named"
        );
    }

    #[tokio::test]
    async fn execute_with_log_read_after_filters() {
        let (command, read_after) = match ShellKind::detect() {
            ShellKind::Bash => (
                "printf 'line1\\nERROR line2\\nline3\\n'".to_string(),
                "grep ERROR".to_string(),
            ),
            ShellKind::Pwsh | ShellKind::PowerShell => (
                "'line1', 'ERROR line2', 'line3'".to_string(),
                "Select-String -SimpleMatch ERROR -Path".to_string(),
            ),
            ShellKind::Cmd => (
                "(echo line1& echo ERROR line2& echo line3)".to_string(),
                "findstr ERROR".to_string(),
            ),
        };
        let args = BashArgs {
            command,
            read_after: Some(read_after),
            background: false,
            cwd: None,
            description: None,
            timeout_ms: None,
        };
        let result = execute_bash_with_log(&args).await.unwrap();
        assert!(result.contains("ERROR"), "result: {result}");
        assert!(
            !result.contains("line1"),
            "result should be filtered: {result}"
        );
    }

    #[test]
    fn test_bash_config_defaults() {
        let config = BashConfig::default();
        assert_eq!(config.check_permission("ls"), BashPermission::Allowed);
        assert_eq!(
            config.check_permission("rm file.txt"),
            BashPermission::RequiresApproval
        );
        assert_eq!(
            config.check_permission("sudo apt-get update"),
            BashPermission::Forbidden
        );
    }

    // Unix only: `export` and `$VAR` are the bash shell's syntax. On Windows
    // `PersistentShell` drives PowerShell or `cmd`, whose way of keeping state
    // between calls is a different question and a different test (lote 130).
    #[cfg(unix)]
    #[tokio::test]
    async fn persistent_shell_state_persists() {
        let shell = PersistentShell::new().await.unwrap();
        shell.run("export BLAZER_TEST_VAR=hello42").await.unwrap();
        let out = shell.run("echo $BLAZER_TEST_VAR").await.unwrap();
        assert!(out.contains("hello42"), "env var not persisted: {out}");
    }

    #[tokio::test]
    async fn background_bash_returns_task_id() {
        let args = BashArgs {
            command: "sleep 0.1 && echo done".to_string(),
            read_after: None,
            background: true,
            cwd: None,
            description: None,
            timeout_ms: None,
        };
        let result = execute_bash_with_log(&args).await.unwrap();
        assert!(
            result.contains("task_id"),
            "should return task_id: {result}"
        );
    }

    // A foreground command that exceeded the model's own timeout used to be
    // killed and returned as Ok with only the partial log — no signal that it
    // timed out, so the model could mistake a killed build/test for a finished
    // one. The budget the model configured now aborts with the applied limit.
    #[tokio::test]
    async fn configured_timeout_aborts_with_the_applied_limit() {
        let args = BashArgs {
            command: "sleep 3".to_string(),
            read_after: None,
            background: false,
            cwd: None,
            description: None,
            timeout_ms: Some(1000),
        };
        let err = execute_bash_with_log(&args)
            .await
            .expect_err("the model's own timeout must cut the command");
        let msg = err.to_string();
        assert!(
            msg.contains("1000"),
            "the error states the applied limit, got: {msg}"
        );
        assert!(
            msg.contains("timeout_ms"),
            "the error reminds about timeout_ms, got: {msg}"
        );
        assert!(
            msg.contains("background"),
            "the error reminds about background, got: {msg}"
        );
    }

    // sleep 2 cut at 1000 ms vs left alone at 5000 ms — the model's timeout_ms
    // is what decides.
    #[tokio::test]
    async fn timeout_ms_is_the_budget_that_applies() {
        let cut = BashArgs {
            command: "sleep 2".to_string(),
            read_after: None,
            background: false,
            cwd: None,
            description: None,
            timeout_ms: Some(1000),
        };
        assert!(
            execute_bash_with_log(&cut).await.is_err(),
            "sleep 2 must be cut at 1000ms"
        );

        let spared = BashArgs {
            command: "sleep 2".to_string(),
            read_after: None,
            background: false,
            cwd: None,
            description: None,
            timeout_ms: Some(5000),
        };
        let result = execute_bash_with_log(&spared)
            .await
            .expect("sleep 2 must finish inside 5000ms");
        assert!(
            !result.contains("timed out"),
            "a command inside its budget is not flagged: {result}"
        );
    }

    // With no timeout_ms configured, the default budget (120 s) is not a
    // kill order: the command falls to background and the model gets a task_id
    // to poll. Driven through the foreground core with a short injected
    // budget so the test does not wait out the default.
    #[tokio::test]
    async fn foreground_without_a_configured_timeout_falls_to_background() {
        let args = BashArgs {
            command: "sleep 2".to_string(),
            read_after: None,
            background: false,
            cwd: None,
            description: None,
            timeout_ms: None,
        };
        let result =
            run_foreground_with_log(&args, 1000, blazer_tmp_log_path().unwrap(), None, None, None, None)
                .await
                .expect("no configured timeout must fall to background, not error");
        assert!(
            result.contains("moved to background"),
            "the command reports the move to background, got: {result}"
        );
        assert!(
            result.contains("task_id"),
            "the model gets a task_id to poll, got: {result}"
        );
    }

    // Bug: an empty (or whitespace-only) command was wrapped as `( )` in the
    // bash subshell → shell syntax error ("...cerca del elemento inesperado `)'")
    // that spammed the session and could not be recovered from cleanly. An empty
    // command must be rejected up front with a clear signal instead of executing
    // invalid shell.
    #[tokio::test]
    async fn empty_command_is_rejected_not_run_as_empty_subshell() {
        let args = BashArgs {
            command: "   ".to_string(),
            read_after: None,
            background: false,
            cwd: None,
            description: None,
            timeout_ms: None,
        };
        let err = execute_bash_with_log(&args)
            .await
            .expect_err("empty command must be rejected, not run as `( )`");
        let msg = err.to_string().to_lowercase();
        assert!(
            msg.contains("empty"),
            "expected an 'empty command' error, got: {msg}"
        );
    }

    // Background path must reject empty commands too (same chokepoint).
    #[tokio::test]
    async fn empty_command_is_rejected_in_background_too() {
        let args = BashArgs {
            command: "".to_string(),
            read_after: None,
            background: true,
            cwd: None,
            description: None,
            timeout_ms: None,
        };
        let err = execute_bash_with_log(&args)
            .await
            .expect_err("empty background command must be rejected");
        assert!(
            err.to_string().to_lowercase().contains("empty"),
            "expected an 'empty command' error, got: {err}"
        );
    }

    #[test]
    fn test_bash_config_custom() {
        let config = BashConfig {
            allowed_commands: vec!["echo".into()],
            requires_approval: vec!["cat".into()],
            forbidden_commands: vec!["rm".into()],
            timeout_seconds: 10,
        };

        assert_eq!(
            config.check_permission("echo hello"),
            BashPermission::Allowed
        );
        assert_eq!(
            config.check_permission("cat file.txt"),
            BashPermission::RequiresApproval
        );
        assert_eq!(
            config.check_permission("rm -rf /"),
            BashPermission::Forbidden
        );
        assert_eq!(
            config.check_permission("unknown"),
            BashPermission::RequiresApproval
        );
    }
}

/// Stopping a command stops what it started. A `cargo test` cut at its budget
/// used to leave cargo, rustc and the test binaries running — invisible, with
/// every core busy, and the next command competing with them. The tree below is
/// the smallest shape of that: a shell, a child shell, and a sleep under it.
#[cfg(all(test, unix))]
mod process_tree_tests {
    use super::*;
    use crate::tools::process_tree;

    fn write_tree_script(dir: &std::path::Path) -> std::path::PathBuf {
        let script = dir.join("tree.sh");
        std::fs::write(
            &script,
            "#!/bin/sh\n\
             sh -c 'sleep 300 & echo $! > \"$1/grand.pid\"; wait' sh \"$1\" &\n\
             echo $! > \"$1/child.pid\"\n\
             wait\n",
        )
        .unwrap();
        script
    }

    fn read_pid(dir: &std::path::Path, name: &str) -> u32 {
        std::fs::read_to_string(dir.join(name))
            .ok()
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or_else(|| panic!("{name} was never written"))
    }

    fn tree_args(dir: &std::path::Path, timeout_ms: Option<u64>) -> BashArgs {
        BashArgs {
            command: format!("sh {} {}", write_tree_script(dir).display(), dir.display()),
            read_after: None,
            background: false,
            cwd: None,
            description: None,
            timeout_ms,
        }
    }

    async fn assert_gone(pid: u32, what: &str) {
        for _ in 0..100 {
            if !process_tree::pid_alive(pid) {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        panic!("{what} {pid} outlived the stop");
    }

    #[tokio::test]
    async fn an_expired_budget_takes_the_child_and_the_grandchild() {
        let dir = tempfile::tempdir().unwrap();
        let args = tree_args(dir.path(), Some(2000));
        let err = run_foreground_with_log(
            &args,
            2000,
            blazer_tmp_log_path().unwrap(),
            None,
            None,
            None,
            None,
        )
        .await
            .expect_err("the tree must be cut at its configured budget");
        assert!(
            err.to_string().to_lowercase().contains("timed out"),
            "expected a timeout error, got: {err}"
        );

        let child = read_pid(dir.path(), "child.pid");
        let grand = read_pid(dir.path(), "grand.pid");
        assert_gone(child, "the child").await;
        assert_gone(grand, "the grandchild").await;
    }

    #[tokio::test]
    async fn cancelling_the_turn_takes_the_child_and_the_grandchild() {
        let dir = tempfile::tempdir().unwrap();
        let args = tree_args(dir.path(), Some(600_000));
        let cancel = CancellationToken::new();
        let trigger = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(600)).await;
            trigger.cancel();
        });

        let err = run_foreground_with_log(
            &args,
            600_000,
            blazer_tmp_log_path().unwrap(),
            None,
            Some(cancel),
            None,
            None,
        )
        .await
        .expect_err("a cancelled turn stops its command");
        assert!(
            err.to_string().to_lowercase().contains("cancelled"),
            "expected a cancellation error, got: {err}"
        );

        let child = read_pid(dir.path(), "child.pid");
        let grand = read_pid(dir.path(), "grand.pid");
        assert_gone(child, "the child").await;
        assert_gone(grand, "the grandchild").await;
    }

    #[tokio::test]
    async fn a_background_task_survives_the_call_that_started_it() {
        let args = BashArgs {
            command: "sleep 300".to_string(),
            read_after: None,
            background: true,
            cwd: None,
            description: None,
            timeout_ms: None,
        };
        let out = execute_bash_with_log(&args)
            .await
            .expect("starting a background task must not block");
        let task_id = out
            .lines()
            .find_map(|line| line.strip_prefix("task_id: "))
            .expect("the answer names the task")
            .trim()
            .to_string();
        let pid = crate::tools::task_registry::global_registry()
            .get(&task_id)
            .and_then(|task| task.pid)
            .expect("the task records the pid it runs under");

        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        assert!(
            process_tree::pid_alive(pid),
            "a task left running on purpose must not be stopped when the tool call returns"
        );

        process_tree::kill_pid(pid);
        assert_gone(pid, "the background shell").await;
    }

    /// 15-11, after a live `sudo true` wrote its 2FA prompt over the TUI and
    /// hung: a command must leave the controlling terminal behind, so anything
    /// that wants a password fails at once with its own error instead of
    /// fighting the interface for the terminal.
    #[cfg(unix)]
    #[tokio::test]
    async fn commands_run_without_a_controlling_terminal() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("cmd.log");
        let command = "echo SID=$(ps -o sid= -p $$ | tr -d ' '); cat </dev/tty";
        let mut child = spawn_shell_child(command, None, &log, None).expect("spawn");
        let status = tokio::time::timeout(std::time::Duration::from_secs(5), child.wait())
            .await
            .expect("a command that asks for the terminal must fail at once, not hang")
            .expect("wait");
        assert!(!status.success(), "opening /dev/tty must fail");
        let text = std::fs::read_to_string(&log).expect("log");
        assert!(
            text.contains("/dev/tty"),
            "the failure names the terminal: {text}"
        );
        assert!(
            text.contains("No such device")
                || text.contains("not a tty")
                || text.contains("No existe el dispositivo")
                || text.contains("no es un dispositivo"),
            "the shell says why it cannot open the terminal: {text}"
        );
        let child_sid: i32 = text
            .lines()
            .find_map(|line| line.strip_prefix("SID="))
            .expect("the command prints its session id")
            .trim()
            .parse()
            .expect("numeric sid");
        // SAFETY: getsid takes no pointers.
        let parent_sid = unsafe { libc::getsid(0) };
        assert_ne!(
            child_sid, parent_sid,
            "the command must run in its own session, not the interface's"
        );
    }
}

#[cfg(test)]
mod file_read_nudge_tests {
    use super::file_read_nudge;

    /// Reading a file in pieces with the shell: one round trip per slice, no
    /// line numbers, and the same file reopened over and over (30-11).
    #[test]
    fn a_plain_file_read_gets_the_note() {
        for command in [
            "cat src/main.rs",
            "cat ./src/main.rs",
            "head -20 crates/blazer-core/src/tools/bash.rs",
            "tail -n 5 ~/.blazer/tui.log",
            "sed -n 1,40p src/main.rs",
            "sed -n '120,180p' Cargo.toml",
            "/usr/bin/cat README.md",
        ] {
            let note = file_read_nudge(command);
            assert!(
                note.is_some_and(|note| note.contains("read_file")),
                "{command} is a plain read and must be told so"
            );
        }
    }

    /// `sed -i` is an edit, and a worse one: it reports nothing of what it
    /// changed. It earns its own sentence.
    #[test]
    fn an_in_place_edit_gets_the_edit_note() {
        for command in [
            "sed -i 's/viejo/nuevo/' src/main.rs",
            "sed -i.bak -e 's/a/b/' Cargo.toml",
        ] {
            let note = file_read_nudge(command).expect("an edit earns a note");
            assert!(note.contains("edit_file"), "{command}: {note}");
        }
    }

    /// The narrow part: a pipeline, a compound, a heredoc or a redirect is real
    /// work, and a `grep` over a file is the grep tool's own job.
    #[test]
    fn anything_more_than_one_read_gets_nothing() {
        for command in [
            "cat src/main.rs | grep fn",
            "cat a.txt | head -3",
            "cat a.txt > b.txt",
            "cat a.txt && cat b.txt",
            "echo hola; cat a.txt",
            "grep -n foo src/main.rs",
            "rg -n 'fn main' src",
            "head -20",
            "cat -",
            "cat <<'EOF' > notas.md",
            "cargo test -p blazer-core",
            "ls -la src",
            "sed -n 1,40p src/main.rs | head -5",
        ] {
            assert_eq!(file_read_nudge(command), None, "{command} must not be nudged");
        }
    }
}
