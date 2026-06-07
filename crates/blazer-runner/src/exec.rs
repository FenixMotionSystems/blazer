use anyhow::Result;
use blazer_common::sandbox::{build_bwrap_command, WorkspaceManifest};
use std::path::Path;

pub struct ExecOutput {
    pub stdout: String,
    pub stderr: String,
    pub exit_code: Option<i32>,
}

/// Run `command` inside the workspace jail. `cwd` MUST be inside the workspace.
pub fn run(manifest: &WorkspaceManifest, profile: &str, command: &str, cwd: &Path) -> Result<ExecOutput> {
    let scratch_home = manifest.scratch_dir.clone();
    let scratch_tmp = manifest.scratch_dir.join("tmp");
    std::fs::create_dir_all(&scratch_tmp).ok();
    let mut cmd = build_bwrap_command(command, cwd, manifest, &scratch_home, &scratch_tmp, profile);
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
        if !bubblewrap_supported() { eprintln!("skip: no bwrap"); return; }
        let dir = tempfile::tempdir().unwrap();
        for sub in ["repo","scratch","scratch/tmp","artifacts","logs","attachments"] {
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
        let out = run(&m, "general", "echo blazer-jail-ok", &dir.path().join("scratch")).unwrap();
        assert_eq!(out.exit_code, Some(0));
        assert!(out.stdout.contains("blazer-jail-ok"));
    }
}
