use anyhow::Result;
use blazer_common::sandbox::{build_bwrap_command, WorkspaceManifest};
use std::io::Read;
use std::path::Path;

use crate::cgroup::{Caps, RunCgroup};
use crate::rlimits;

pub struct ExecOutput {
    pub stdout: String,
    pub stderr: String,
    pub exit_code: Option<i32>,
    /// True when the wall-clock `timeout` wrapper killed the command (it exits
    /// 124), so the client can tell a cut command apart from one that finished.
    pub timed_out: bool,
    /// True when the workspace holds a `scratch/scratch/` folder after this run
    /// (see [`nested_scratch_present`]). Reported from here because the client
    /// cannot see this disk.
    pub nested_scratch: bool,
    /// Which of the run's caps stopped it, when one did. The jail is alive:
    /// only this command's cgroup died with it.
    pub limit_hit: Option<LimitHit>,
    /// The memory cap this run actually had (None = the cap could not be
    /// applied on this machine, or the operator lifted it).
    pub memory_cap_bytes: Option<u64>,
    /// The process cap this run actually had.
    pub process_cap: Option<u64>,
    /// True when the OOM watchdog killed this run because the machine was short
    /// of memory: the answer has to say so, or the kill reads as a crash.
    pub killed_by_watchdog: bool,
    /// Where the caps above came from: `"cgroup"` when the kernel counts a tree
    /// and kills it, `"rlimits"` when this machine delegates no cgroup and the
    /// ceiling is per process. None when nothing could be applied.
    pub enforced_by: Option<&'static str>,
}

/// Which cap a command ran into.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LimitHit {
    /// `memory.events` counted an OOM kill: the tree asked for more than it had.
    Memory,
    /// `pids.events` counted a refused fork: too many processes at once.
    Processes,
}

impl LimitHit {
    /// The word the caller (and the model) reads.
    pub fn as_str(self) -> &'static str {
        match self {
            LimitHit::Memory => "memory",
            LimitHit::Processes => "processes",
        }
    }
}

/// Memory a single jail command may use unless the operator says otherwise:
/// 6 GiB. Measured, not guessed: a cold `cargo test -p blazer-client --bin
/// blazer` in a fresh worktree (all dependencies, `-j4`) pinned the 4 GiB
/// `MemoryMax` its own `cargo-safe.sh` applies — `memory.peak` sat at exactly
/// 4294967296 — so an ordinary `cargo build` needs at least that and more
/// headroom. 6 GiB lets it finish without letting one command take a laptop,
/// and the runner container's own `mem_limit` still bounds it in production.
pub const DEFAULT_EXEC_MEMORY_BYTES: u64 = 6 * 1024 * 1024 * 1024;

/// Processes a single jail command may have at once unless the operator says
/// otherwise: 512, the bound the container already puts on the whole runner
/// (`pids_limit: 512`), so it costs nothing above it. A `cargo build -j4`
/// peaked at 31 processes; a `cargo test` with parallel tests stays in the
/// low hundreds — a fork bomb is what this stops.
pub const DEFAULT_EXEC_MAX_PROCS: u64 = 512;

/// The caps one command of the jail runs under.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExecLimits {
    /// `None` = no memory cap from us (the container's own limit stays).
    pub memory_bytes: Option<u64>,
    /// `None` = no process cap from us.
    pub pids: Option<u64>,
}

impl ExecLimits {
    /// The operator's numbers, from the environment. `0` lifts a cap on
    /// purpose; unset or unreadable keeps the default.
    pub fn from_env() -> Self {
        Self::from_raw(
            std::env::var("BLAZER_RUNNER_EXEC_MEMORY_MB").ok().as_deref(),
            std::env::var("BLAZER_RUNNER_EXEC_MAX_PROCS").ok().as_deref(),
        )
    }

    /// The same, from the raw strings, so the rules are testable without
    /// touching the process environment.
    pub fn from_raw(memory_mb: Option<&str>, max_procs: Option<&str>) -> Self {
        Self {
            memory_bytes: cap_bytes_from(memory_mb, DEFAULT_EXEC_MEMORY_BYTES),
            pids: cap_count_from(max_procs, DEFAULT_EXEC_MAX_PROCS),
        }
    }
}

/// A MiB count from the operator: unset/invalid keeps `default`, `0` lifts the
/// cap (`None`), a positive number is that many MiB.
fn cap_bytes_from(raw: Option<&str>, default_bytes: u64) -> Option<u64> {
    match raw.map(str::trim) {
        None | Some("") => Some(default_bytes),
        Some("0") => None,
        Some(value) => match value.parse::<u64>() {
            Ok(mib) if mib > 0 => Some(mib * 1024 * 1024),
            _ => Some(default_bytes),
        },
    }
}

/// A process count from the operator, with the same rules as
/// [`cap_bytes_from`].
fn cap_count_from(raw: Option<&str>, default: u64) -> Option<u64> {
    match raw.map(str::trim) {
        None | Some("") => Some(default),
        Some("0") => None,
        Some(value) => match value.parse::<u64>() {
            Ok(count) if count > 0 => Some(count),
            _ => Some(default),
        },
    }
}

/// Whether the workspace holds a `scratch/scratch/` folder: the slip of a
/// command repeating the `scratch/` prefix it already ran inside, which is how
/// `cat > scratch/frutas.csv` landed a level too deep on 29-11.
///
/// Only the folder counts — `scratch/scratch` as a file is a file named after
/// the folder, not the folder itself.
pub fn nested_scratch_present(manifest: &WorkspaceManifest) -> bool {
    manifest.scratch_dir.join("scratch").is_dir()
}

const DEFAULT_EXEC_TIMEOUT_SECS: u64 = 300;

/// Hard cap on how much of a single stream (stdout or stderr) we buffer in
/// the runner's own memory. Matches the order of magnitude of the existing
/// MCP-stdout cap (`MAX_MCP_LINE_BYTES`, 16MB) — same OOM class, same fix
/// shape, different subsystem.
const MAX_EXEC_OUTPUT_BYTES: usize = 16 * 1024 * 1024;

/// Read up to `cap` bytes from `reader` into memory, then keep draining
/// (discarding) whatever follows so a writer on the other end of a pipe never
/// blocks on a full OS buffer — a jailed command that ignores the cap and
/// keeps writing must still be able to exit on its own (or be killed by the
/// wall-clock `timeout` wrapper) instead of hanging on a full pipe forever.
/// Returns `(captured, was_truncated)`.
fn read_capped(mut reader: impl Read, cap: usize) -> (Vec<u8>, bool) {
    let mut chunk = [0u8; 64 * 1024];
    let mut out = Vec::new();
    let mut truncated = false;
    loop {
        let n = match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => n,
            Err(_) => break,
        };
        if out.len() < cap {
            let take = (cap - out.len()).min(n);
            out.extend_from_slice(&chunk[..take]);
            if take < n {
                truncated = true;
            }
        } else {
            truncated = true;
        }
    }
    (out, truncated)
}

/// Wall-clock budget for a single exec, overridable via env. 0/invalid → default.
fn exec_timeout_secs() -> u64 {
    exec_timeout_ceiling().unwrap_or(DEFAULT_EXEC_TIMEOUT_SECS)
}

/// The operator's ceiling, when they set one. `None` means they did not, and
/// the request is then free to ask for as much as the client allows.
pub fn exec_timeout_ceiling() -> Option<u64> {
    std::env::var("BLAZER_RUNNER_EXEC_TIMEOUT_SECS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|&n| n > 0)
}

/// The wall-clock budget for one exec, in seconds: what the client asked for,
/// rounded UP, and never more than the operator's ceiling.
///
/// `None` means the request asked for no budget at all, which is not the same
/// as zero — the caller then runs the command with the runner's own default
/// (the ceiling, or [`DEFAULT_EXEC_TIMEOUT_SECS`]).
pub fn resolve_exec_timeout_secs(requested_ms: Option<u64>, ceiling: Option<u64>) -> Option<u64> {
    // `timeout` takes whole seconds, so a request that is not a multiple of
    // 1000 rounds up: `(ms / 1000)` cut 1.500 ms down to 1 s, and a command
    // died a second before the time it had been granted.
    let requested = requested_ms?.div_ceil(1000).max(1);
    Some(match ceiling {
        // The operator's number is a bound on this runner, not a suggestion the
        // model can raise by asking for more.
        Some(ceiling) => requested.min(ceiling),
        None => requested,
    })
}

/// Run `command` inside the workspace jail. `cwd` MUST be inside the workspace.
pub fn run(
    manifest: &WorkspaceManifest,
    profile: &str,
    command: &str,
    cwd: &Path,
) -> Result<ExecOutput> {
    run_with_timeout(manifest, profile, command, cwd, exec_timeout_secs())
}

/// Same as `run` but with an explicit wall-clock budget (seconds).
pub fn run_with_timeout(
    manifest: &WorkspaceManifest,
    profile: &str,
    command: &str,
    cwd: &Path,
    timeout_secs: u64,
) -> Result<ExecOutput> {
    run_with_limits(
        manifest,
        profile,
        command,
        cwd,
        timeout_secs,
        ExecLimits::from_env(),
    )
}

/// Where a run's caps come from. `Auto` is the product path: a cgroup when this
/// machine delegates one, rlimits when it does not. Tests name the mechanism
/// they mean, because a machine cannot be asked to stop delegating cgroups.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Enforcement {
    Auto,
    Rlimits,
}

/// Same as `run_with_timeout`, with the caps spelled out. One command, one
/// capped cgroup: the card the snippet profile always had, now on every
/// command of the agent's jail (F1, 30-11). On a machine that delegates no
/// cgroup the same ceilings are set as rlimits instead (lote 92).
pub fn run_with_limits(
    manifest: &WorkspaceManifest,
    profile: &str,
    command: &str,
    cwd: &Path,
    timeout_secs: u64,
    limits: ExecLimits,
) -> Result<ExecOutput> {
    run_with_enforcement(
        manifest,
        profile,
        command,
        cwd,
        timeout_secs,
        limits,
        Enforcement::Auto,
    )
}

fn run_with_enforcement(
    manifest: &WorkspaceManifest,
    profile: &str,
    command: &str,
    cwd: &Path,
    timeout_secs: u64,
    limits: ExecLimits,
    enforcement: Enforcement,
) -> Result<ExecOutput> {
    let scratch_home = manifest.scratch_dir.clone();
    let scratch_tmp = manifest.scratch_dir.join("tmp");
    std::fs::create_dir_all(&scratch_tmp).ok();
    let inner = build_bwrap_command(command, cwd, manifest, &scratch_home, &scratch_tmp, profile);
    // Wrap the jail in the host `timeout` coreutil so a runaway or fork-bomb
    // command can't hang the runner forever. SIGTERM at the budget, SIGKILL 5s
    // later; bwrap's --die-with-parent tears down the whole jail process tree.
    let mut cmd = std::process::Command::new("timeout");
    cmd.arg("--kill-after=5s")
        .arg(format!("{timeout_secs}s"))
        .arg(inner.get_program());
    for a in inner.get_args() {
        cmd.arg(a);
    }
    cmd.stdout(std::process::Stdio::piped());
    cmd.stderr(std::process::Stdio::piped());
    // The run's cgroup, created before anything is forked so the command is
    // inside its cap from the first instruction. Where the machine does not
    // let us create one, the same ceilings go on as rlimits — weaker (memory is
    // per process, not per tree) but no longer "uncapped and a line in the log".
    let run_id = format!(
        "exec-{}-{}",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    );
    let cgroup = match enforcement {
        Enforcement::Rlimits => None,
        Enforcement::Auto => RunCgroup::create(
            "exec",
            &run_id,
            Caps {
                memory_bytes: limits.memory_bytes,
                pids: limits.pids,
                cpu_max: None,
            },
        ),
    };
    let fallback = match (enforcement, cgroup.is_some()) {
        (Enforcement::Rlimits, _) | (Enforcement::Auto, false) => {
            Some(rlimits::plan(limits.memory_bytes, limits.pids))
        }
        _ => None,
    };
    if fallback.is_some() {
        rlimits::warn_fallback_once();
    }
    let enforced_by = match (cgroup.is_some(), fallback) {
        (true, _) => Some("cgroup"),
        (false, Some(_)) => Some("rlimits"),
        (false, None) => None,
    };
    // `0` written into cgroup.procs means "this very process", which is the
    // only race-free way to get the leader in: whatever it forks afterwards
    // inherits the cgroup, and nothing it forked before the write can escape.
    #[cfg(unix)]
    let procs_file = cgroup.as_ref().and_then(|cg| cg.procs_file());
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        use std::os::unix::process::CommandExt;
        let fd = procs_file.as_ref().map(AsRawFd::as_raw_fd);
        if fd.is_some() || fallback.is_some() {
            // SAFETY: pre_exec runs between fork and exec; `write` and
            // `setrlimit` are async-signal-safe and the fd was opened in the
            // parent. A failure is not worth failing the command for: the
            // parent's own `apply` below is the backstop. The File stays alive
            // until this function returns, so the fd is open for the spawn.
            unsafe {
                cmd.pre_exec(move || {
                    if let Some(plan) = fallback {
                        rlimits::apply(plan);
                    }
                    if let Some(fd) = fd {
                        let byte = b"0";
                        libc::write(fd, byte.as_ptr().cast(), 1);
                    }
                    Ok(())
                });
            }
        }
    }
    let mut child = cmd.spawn()?;
    // Backstop for the case above: move the leader in by pid. Children it
    // already forked would stay out, which is why the pre_exec path is first.
    if let Some(cg) = cgroup.as_ref() {
        cg.apply(child.id());
    }
    // From here until the command is gone, the OOM watchdog may see it. The
    // slot registers itself and removes the run on drop, so the watchdog can
    // never kill a command that already finished (a reused pid included).
    let watchdog_slot = crate::watchdog::register(
        run_id.clone(),
        child.id(),
        cgroup.as_ref().map(|cg| cg.dir().to_path_buf()),
    );
    // Drain both streams concurrently (not sequentially — reading stdout to
    // completion before starting stderr would deadlock a command that fills
    // the stderr pipe buffer while blazer-runner is still stuck reading
    // stdout) into capped buffers on their own threads, so this thread can
    // just wait() while they work.
    let stdout_pipe = child.stdout.take().expect("piped stdout");
    let stderr_pipe = child.stderr.take().expect("piped stderr");
    let stdout_thread = std::thread::spawn(move || read_capped(stdout_pipe, MAX_EXEC_OUTPUT_BYTES));
    let stderr_thread = std::thread::spawn(move || read_capped(stderr_pipe, MAX_EXEC_OUTPUT_BYTES));
    let status = child.wait()?;
    let (stdout_bytes, stdout_truncated) = stdout_thread.join().expect("stdout reader thread");
    let (stderr_bytes, stderr_truncated) = stderr_thread.join().expect("stderr reader thread");
    // Read the counters before the cgroup is dropped: dropping it is what
    // makes them unreadable.
    let events = cgroup.as_ref().map(RunCgroup::events).unwrap_or_default();
    let limit_hit = if events.oom_kills > 0 {
        Some(LimitHit::Memory)
    } else if events.pids_limit_hits > 0 {
        Some(LimitHit::Processes)
    } else {
        None
    };
    // What the run really had, told apart from what it asked for: the cgroup
    // counts a tree, an rlimit counts one process, and a process ceiling that
    // could not be worked out is not reported as if it were in force.
    let (memory_cap_bytes, process_cap) = match (cgroup.is_some(), fallback) {
        (true, _) => (limits.memory_bytes, limits.pids),
        (false, Some(plan)) => (plan.memory_bytes, plan.pids_cap),
        (false, None) => (None, None),
    };

    let mut stdout = String::from_utf8_lossy(&stdout_bytes).into_owned();
    if stdout_truncated {
        stdout.push_str(&format!(
            "\n[output truncated at {MAX_EXEC_OUTPUT_BYTES} bytes]"
        ));
    }
    let mut stderr = String::from_utf8_lossy(&stderr_bytes).into_owned();
    if stderr_truncated {
        stderr.push_str(&format!(
            "\n[output truncated at {MAX_EXEC_OUTPUT_BYTES} bytes]"
        ));
    }
    Ok(ExecOutput {
        stdout,
        stderr,
        exit_code: status.code(),
        // `timeout` exits 124 only when it had to kill the command itself.
        timed_out: status.code() == Some(124),
        // Checked after the run: a command can create the nested folder.
        nested_scratch: nested_scratch_present(manifest),
        limit_hit,
        memory_cap_bytes,
        process_cap,
        killed_by_watchdog: watchdog_slot.was_killed(),
        enforced_by,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use blazer_common::sandbox::bubblewrap_supported;

    // The operator's env var exists to bound a runner they do not trust the
    // model on. Since the client learned to send the model's own `timeout_ms`
    // (up to 600 s), that bound stopped being a bound: asking for more simply
    // raised the ceiling. So the variable is a CEILING, not a default.
    #[test]
    fn the_operator_variable_caps_what_the_model_asked_for() {
        assert_eq!(resolve_exec_timeout_secs(Some(600_000), Some(30)), Some(30));
        // …and never raises it either: a smaller request is honoured as is.
        assert_eq!(resolve_exec_timeout_secs(Some(5_000), Some(300)), Some(5));
    }

    #[test]
    fn without_the_operator_variable_the_request_decides() {
        // The client already clips this to 600 s; the runner does not second-guess.
        assert_eq!(resolve_exec_timeout_secs(Some(600_000), None), Some(600));
        assert_eq!(resolve_exec_timeout_secs(Some(120_000), None), Some(120));
    }

    #[test]
    fn a_request_with_no_timeout_keeps_the_runner_default() {
        // `None` here is not a zero-second budget: it is the signal to fall back
        // to `run`, which uses the operator's variable or the built-in default.
        assert_eq!(resolve_exec_timeout_secs(None, Some(30)), None);
        assert_eq!(resolve_exec_timeout_secs(None, None), None);
    }

    #[test]
    fn milliseconds_round_up_instead_of_being_truncated() {
        // 1.500 ms became 1 s, so a command was cut a second early of what it
        // had been granted. Rounding up can only give a little more than asked.
        assert_eq!(resolve_exec_timeout_secs(Some(1_500), None), Some(2));
        assert_eq!(resolve_exec_timeout_secs(Some(1), None), Some(1));
        assert_eq!(resolve_exec_timeout_secs(Some(999), None), Some(1));
        // An exact second is not inflated.
        assert_eq!(resolve_exec_timeout_secs(Some(2_000), None), Some(2));
    }

    // Bug: `Command::output()` buffers stdout/stderr fully in memory with no
    // cap. A jailed command that writes gigabytes before the wall-clock
    // `timeout` kills it (e.g. `cat /dev/urandom | base64`, no network
    // needed) can OOM the shared runner process — affecting every workspace
    // on that runner, not just the offending one. Same bug class already
    // fixed for MCP stdout (`read_capped_lines`, 16MB cap) but the exec path
    // never got the equivalent treatment.
    #[test]
    fn read_capped_truncates_and_fully_drains_the_source() {
        // 3x the cap, so both truncation AND full-drain (no deadlock on a
        // producer that keeps writing past the cap) are exercised.
        let cap = 1024;
        let total = cap * 3;
        let data = vec![b'x'; total];
        let (captured, truncated) = read_capped(&data[..], cap);
        assert_eq!(captured.len(), cap);
        assert!(truncated);
        assert!(captured.iter().all(|&b| b == b'x'));
    }

    #[test]
    fn read_capped_reports_no_truncation_when_under_the_cap() {
        let data = b"hello world";
        let (captured, truncated) = read_capped(&data[..], 1024);
        assert_eq!(captured, data);
        assert!(!truncated);
    }

    /// `cat > scratch/frutas.csv` from inside `scratch/` is Inkling's 29-11
    /// slip: it creates `scratch/scratch/`. The server cannot look at this
    /// disk, so the runner is where the folder is noticed — and it is noticed
    /// after every run, because a command can create it as a side effect.
    #[test]
    fn the_nested_scratch_folder_is_noticed_where_the_disk_is() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("scratch")).unwrap();
        let m = WorkspaceManifest {
            surface: Some("web".into()),
            workspace_root: dir.path().to_path_buf(),
            repo_dir: Some(dir.path().join("repo")),
            attachments_dir: dir.path().join("attachments"),
            artifacts_dir: dir.path().join("artifacts"),
            scratch_dir: dir.path().join("scratch"),
            logs_dir: dir.path().join("logs"),
        };
        assert!(
            !nested_scratch_present(&m),
            "nothing nested before the command runs"
        );

        std::fs::create_dir_all(dir.path().join("scratch/scratch")).unwrap();
        assert!(
            nested_scratch_present(&m),
            "a scratch/scratch/ folder is the slip"
        );

        // A *file* named scratch/scratch is not the folder the model repeated.
        std::fs::remove_dir_all(dir.path().join("scratch/scratch")).unwrap();
        std::fs::write(dir.path().join("scratch/scratch"), b"x").unwrap();
        assert!(
            !nested_scratch_present(&m),
            "only the folder counts as the slip"
        );
    }

    #[test]
    fn jailed_command_that_floods_output_is_capped_not_oom() {
        if !bubblewrap_supported() {
            eprintln!("skip: no bwrap");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        for sub in [
            "repo",
            "scratch",
            "scratch/tmp",
            "artifacts",
            "logs",
            "attachments",
        ] {
            std::fs::create_dir_all(dir.path().join(sub)).unwrap();
        }
        let m = WorkspaceManifest {
            surface: Some("web".into()),
            workspace_root: dir.path().to_path_buf(),
            repo_dir: Some(dir.path().join("repo")),
            attachments_dir: dir.path().join("attachments"),
            artifacts_dir: dir.path().join("artifacts"),
            scratch_dir: dir.path().join("scratch"),
            logs_dir: dir.path().join("logs"),
        };
        // Writes ~5x the exec output cap, then exits on its own well inside
        // the 30s timeout budget — proves the pipeline drains fully and
        // returns promptly instead of hanging or ballooning memory.
        let cmd = format!(
            "head -c {} /dev/zero | tr '\\0' 'x'",
            MAX_EXEC_OUTPUT_BYTES * 5
        );
        let out = run_with_timeout(&m, "general", &cmd, &dir.path().join("scratch"), 30).unwrap();
        assert_eq!(out.exit_code, Some(0));
        assert!(
            out.stdout.len() <= MAX_EXEC_OUTPUT_BYTES + 200,
            "stdout must be capped near the limit, got {} bytes",
            out.stdout.len()
        );
        assert!(
            out.stdout.contains("[output truncated"),
            "truncation must be signalled to the caller, got tail: {:?}",
            &out.stdout[out.stdout.len().saturating_sub(200)..]
        );
    }

    #[test]
    fn echo_runs_in_jail_when_bwrap_available() {
        if !bubblewrap_supported() {
            eprintln!("skip: no bwrap");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        for sub in [
            "repo",
            "scratch",
            "scratch/tmp",
            "artifacts",
            "logs",
            "attachments",
        ] {
            std::fs::create_dir_all(dir.path().join(sub)).unwrap();
        }
        let m = WorkspaceManifest {
            surface: Some("web".into()),
            workspace_root: dir.path().to_path_buf(),
            repo_dir: Some(dir.path().join("repo")),
            attachments_dir: dir.path().join("attachments"),
            artifacts_dir: dir.path().join("artifacts"),
            scratch_dir: dir.path().join("scratch"),
            logs_dir: dir.path().join("logs"),
        };
        let out = run(
            &m,
            "general",
            "echo blazer-jail-ok",
            &dir.path().join("scratch"),
        )
        .unwrap();
        assert_eq!(out.exit_code, Some(0));
        assert!(out.stdout.contains("blazer-jail-ok"));
    }

    #[test]
    fn kills_a_runaway_command_at_the_timeout() {
        if !bubblewrap_supported() {
            eprintln!("skip: no bwrap");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        for sub in [
            "repo",
            "scratch",
            "scratch/tmp",
            "artifacts",
            "logs",
            "attachments",
        ] {
            std::fs::create_dir_all(dir.path().join(sub)).unwrap();
        }
        let m = WorkspaceManifest {
            surface: Some("web".into()),
            workspace_root: dir.path().to_path_buf(),
            repo_dir: Some(dir.path().join("repo")),
            attachments_dir: dir.path().join("attachments"),
            artifacts_dir: dir.path().join("artifacts"),
            scratch_dir: dir.path().join("scratch"),
            logs_dir: dir.path().join("logs"),
        };
        // A 30s sleep under a 1s budget must be killed; `timeout` exits 124.
        let out =
            run_with_timeout(&m, "general", "sleep 30", &dir.path().join("scratch"), 1).unwrap();
        assert_eq!(out.exit_code, Some(124));
    }

    fn jail_fixture() -> (tempfile::TempDir, WorkspaceManifest) {
        let dir = tempfile::tempdir().unwrap();
        for sub in [
            "repo",
            "scratch",
            "scratch/tmp",
            "artifacts",
            "logs",
            "attachments",
        ] {
            std::fs::create_dir_all(dir.path().join(sub)).unwrap();
        }
        let root = dir.path().to_path_buf();
        let m = WorkspaceManifest {
            surface: Some("web".into()),
            workspace_root: root.clone(),
            repo_dir: Some(root.join("repo")),
            attachments_dir: root.join("attachments"),
            artifacts_dir: root.join("artifacts"),
            scratch_dir: root.join("scratch"),
            logs_dir: root.join("logs"),
        };
        (dir, m)
    }

    /// Until now the jail had a wall-clock budget and nothing else, so one
    /// command could ask for the whole box's memory and take the runner (and
    /// every other workspace on it) down with it (F1, 30-11). 64 MiB of cap
    /// against 256 MiB asked: small on purpose, so a loaded machine cannot be
    /// blamed for the result.
    #[test]
    fn a_command_over_its_memory_cap_dies_and_the_jail_keeps_working() {
        if !bubblewrap_supported() {
            eprintln!("skip: no bwrap");
            return;
        }
        if !crate::cgroup::available() {
            eprintln!(
                "skip: this machine does not let the runner create a capped cgroup — \
                 the memory cap is NOT checked here (no green for nothing)"
            );
            return;
        }
        let (dir, m) = jail_fixture();
        let scratch = dir.path().join("scratch");
        let limits = ExecLimits {
            memory_bytes: Some(64 * 1024 * 1024),
            pids: Some(64),
        };
        let alloc = "python3 -c \"x = bytearray(256 * 1024 * 1024); x[0] = 1\"";
        let out = run_with_limits(&m, "general", alloc, &scratch, 30, limits).unwrap();
        assert_eq!(
            out.memory_cap_bytes,
            Some(64 * 1024 * 1024),
            "the cap must be in force or the test proves nothing"
        );
        assert_eq!(
            out.limit_hit,
            Some(LimitHit::Memory),
            "exit {:?}, stderr: {}",
            out.exit_code,
            out.stderr
        );
        // The jail survives the death: the next command runs and answers.
        let again = run_with_limits(&m, "general", "echo la jaula vive", &scratch, 30, limits)
            .unwrap();
        assert_eq!(again.exit_code, Some(0), "stderr: {}", again.stderr);
        assert!(again.stdout.contains("la jaula vive"));
        assert_eq!(again.limit_hit, None);
    }

    /// A fork bomb inside the jail is cut at the process cap instead of
    /// starving the runner — and, like the memory cap, it leaves the jail
    /// usable.
    #[test]
    fn a_process_bomb_is_cut_and_the_jail_keeps_working() {
        if !bubblewrap_supported() {
            eprintln!("skip: no bwrap");
            return;
        }
        if !crate::cgroup::available() {
            eprintln!(
                "skip: this machine does not let the runner create a capped cgroup — \
                 the process cap is NOT checked here (no green for nothing)"
            );
            return;
        }
        let (dir, m) = jail_fixture();
        let scratch = dir.path().join("scratch");
        let limits = ExecLimits {
            memory_bytes: Some(64 * 1024 * 1024),
            pids: Some(24),
        };
        // 300 sleeps at once, 24 allowed: the forks past the cap are refused.
        let bomb = "for i in $(seq 1 300); do sleep 5 & done; wait";
        let out = run_with_limits(&m, "general", bomb, &scratch, 60, limits).unwrap();
        assert_eq!(out.process_cap, Some(24));
        assert_eq!(
            out.limit_hit,
            Some(LimitHit::Processes),
            "exit {:?}, stderr: {}",
            out.exit_code,
            out.stderr
        );
        let again = run_with_limits(&m, "general", "echo la jaula vive", &scratch, 30, limits)
            .unwrap();
        assert_eq!(again.exit_code, Some(0), "stderr: {}", again.stderr);
        assert!(again.stdout.contains("la jaula vive"));
    }

    /// The assignment's test, from the outside: a command that asks for memory
    /// without end dies on its own — with a delegated cgroup AND on a machine
    /// without one, where the ceiling has to come from rlimits. Either way the
    /// jail survives, which is the point: one command must not take the agent
    /// or the host with it.
    ///
    /// 256 MiB allowed, 512 MiB asked. Large enough that bwrap and the shell
    /// fit under an address-space limit, small enough that a loaded machine
    /// cannot be blamed.
    #[test]
    fn a_memory_bomb_dies_on_any_machine_and_the_jail_keeps_working() {
        if !bubblewrap_supported() {
            eprintln!("skip: no bwrap");
            return;
        }
        let (dir, m) = jail_fixture();
        let scratch = dir.path().join("scratch");
        let cap = 256 * 1024 * 1024;
        let limits = ExecLimits {
            memory_bytes: Some(cap),
            pids: Some(64),
        };
        let bomb = "python3 -c \"x = bytearray(512 * 1024 * 1024); x[0] = 1\"";
        let out = run_with_limits(&m, "general", bomb, &scratch, 60, limits).unwrap();
        assert_eq!(
            out.memory_cap_bytes,
            Some(cap),
            "a memory ceiling must be in force on every machine, cgroup or not; \
             exit {:?}, stderr: {}",
            out.exit_code,
            out.stderr
        );
        assert_ne!(out.exit_code, Some(0), "the bomb must not finish: {}", out.stdout);
        // With a cgroup the kernel counted the kill; with rlimits the
        // allocation itself fails, and the interpreter says so.
        assert!(
            out.limit_hit == Some(LimitHit::Memory) || out.stderr.contains("MemoryError"),
            "the caller has to be able to tell memory from any other failure; \
             exit {:?}, stderr: {}",
            out.exit_code,
            out.stderr
        );
        assert!(out.memory_cap_bytes.is_some());
        assert!(
            out.enforced_by.is_some(),
            "the answer says how the cap was enforced, never a silent maybe"
        );
        // The jail outlives the bomb.
        let again =
            run_with_limits(&m, "general", "echo la jaula vive", &scratch, 30, limits).unwrap();
        assert_eq!(again.exit_code, Some(0), "stderr: {}", again.stderr);
        assert!(again.stdout.contains("la jaula vive"));
    }

    /// The same promise for processes: a fork bomb is cut, with a cgroup's
    /// `pids.max` or with `RLIMIT_NPROC`, and the jail keeps working.
    #[test]
    fn a_process_bomb_is_cut_on_any_machine_and_the_jail_keeps_working() {
        if !bubblewrap_supported() {
            eprintln!("skip: no bwrap");
            return;
        }
        let (dir, m) = jail_fixture();
        let scratch = dir.path().join("scratch");
        let limits = ExecLimits {
            memory_bytes: Some(256 * 1024 * 1024),
            // 96, not 24: the fallback gives the kernel `account threads + cap`,
            // and a tighter number leaves bwrap itself no room to fork on a
            // desktop whose count moves. 300 sleeps still do not fit.
            pids: Some(96),
        };
        // 300 sleeps at once, 96 allowed.
        let bomb = "for i in $(seq 1 300); do sleep 5 & done; wait";
        let out = run_with_limits(&m, "general", bomb, &scratch, 60, limits).unwrap();
        assert_eq!(
            out.process_cap,
            Some(96),
            "a process ceiling must be in force on every machine, cgroup or not; \
             stderr: {}",
            out.stderr
        );
        // A cgroup counts the refused forks; an rlimit makes the shell itself
        // report them ("fork: retry: Resource temporarily unavailable").
        assert!(
            out.limit_hit == Some(LimitHit::Processes) || out.stderr.contains("fork:"),
            "the cut has to be visible, not silent; stderr: {}",
            out.stderr
        );
        let again =
            run_with_limits(&m, "general", "echo la jaula vive", &scratch, 30, limits).unwrap();
        assert_eq!(again.exit_code, Some(0), "stderr: {}", again.stderr);
        assert!(again.stdout.contains("la jaula vive"));
    }

    /// The fallback is exercised by name, not by luck: a machine that delegates
    /// a cgroup never takes this path, so without this test the ceiling that
    /// laptops get would be the only untested one.
    #[test]
    fn rlimits_are_the_ceiling_where_a_cgroup_cannot_be_made() {
        if !bubblewrap_supported() {
            eprintln!("skip: no bwrap");
            return;
        }
        let (dir, m) = jail_fixture();
        let scratch = dir.path().join("scratch");
        let cap = 256 * 1024 * 1024;
        let limits = ExecLimits {
            memory_bytes: Some(cap),
            pids: Some(96),
        };
        let out = run_with_enforcement(
            &m,
            "general",
            "python3 -c \"x = bytearray(512 * 1024 * 1024); x[0] = 1\"",
            &scratch,
            60,
            limits,
            Enforcement::Rlimits,
        )
        .unwrap();
        assert_eq!(out.enforced_by, Some("rlimits"), "stderr: {}", out.stderr);
        assert_eq!(out.memory_cap_bytes, Some(cap));
        assert_eq!(out.process_cap, Some(96));
        assert_ne!(out.exit_code, Some(0), "the bomb must not finish");
        // The ceiling reached the child, not just the answer: ask it.
        let asked = run_with_enforcement(
            &m,
            "general",
            "ulimit -v",
            &scratch,
            30,
            limits,
            Enforcement::Rlimits,
        )
        .unwrap();
        let kib: u64 = asked.stdout.trim().parse().expect("ulimit -v answers in KiB");
        assert_eq!(
            kib * 1024,
            cap,
            "the child has to be the one that is capped, got {:?}",
            asked.stdout
        );
    }

    /// The operator's knobs: unset keeps a prudent default, `0` lifts a cap on
    /// purpose, and garbage is not a way to lift it.
    #[test]
    fn the_operator_sets_both_caps_and_zero_lifts_them() {
        let defaults = ExecLimits {
            memory_bytes: Some(DEFAULT_EXEC_MEMORY_BYTES),
            pids: Some(DEFAULT_EXEC_MAX_PROCS),
        };
        assert_eq!(ExecLimits::from_raw(None, None), defaults);
        assert_eq!(ExecLimits::from_raw(Some(" "), Some("")), defaults);
        assert_eq!(
            ExecLimits::from_raw(Some("64"), Some("32")),
            ExecLimits {
                memory_bytes: Some(64 * 1024 * 1024),
                pids: Some(32),
            }
        );
        assert_eq!(
            ExecLimits::from_raw(Some("0"), Some("0")),
            ExecLimits {
                memory_bytes: None,
                pids: None,
            }
        );
        // Unreadable asks for the default, not for everything.
        assert_eq!(ExecLimits::from_raw(Some("lots"), Some("-1")), defaults);
    }
}
