use anyhow::Result;
use blazer_common::sandbox::{build_bwrap_command, WorkspaceManifest};
use std::io::Read;
use std::path::Path;

pub struct ExecOutput {
    pub stdout: String,
    pub stderr: String,
    pub exit_code: Option<i32>,
    /// True when the wall-clock `timeout` wrapper killed the command (it exits
    /// 124), so the client can tell a cut command apart from one that finished.
    pub timed_out: bool,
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
    std::env::var("BLAZER_RUNNER_EXEC_TIMEOUT_SECS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(DEFAULT_EXEC_TIMEOUT_SECS)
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
    let mut child = cmd.spawn()?;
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
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use blazer_common::sandbox::bubblewrap_supported;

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
}
