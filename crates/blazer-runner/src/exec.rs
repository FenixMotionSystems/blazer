use anyhow::Result;
use blazer_common::sandbox::{build_bwrap_command, WorkspaceManifest};
use std::path::Path;

pub struct ExecOutput {
    pub stdout: String,
    pub stderr: String,
    pub exit_code: Option<i32>,
}

const DEFAULT_EXEC_TIMEOUT_SECS: u64 = 300;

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
    let out = cmd.output()?;
    Ok(ExecOutput {
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        exit_code: out.status.code(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use blazer_common::sandbox::bubblewrap_supported;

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
