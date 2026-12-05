//! What a model-authored command can see from inside the agent's jail.
//!
//! The jail used to inherit the runner's whole environment through bwrap — the
//! process bwrap spawns in the jail gets a copy of bwrap's own environment
//! unless the jail is told to clear it. In production that environment holds
//! `BLAZER_RUNNER_TOKEN`, the token that opens the runner's own API, so a
//! command the model wrote could read it and drive the daemon meant to contain
//! it. The jail is not allowed to depend on the model behaving (lote 92).

use blazer_common::sandbox::{build_bwrap_command, bubblewrap_supported, WorkspaceManifest};
use std::path::Path;

fn manifest(root: &Path) -> WorkspaceManifest {
    WorkspaceManifest {
        surface: Some("web".into()),
        workspace_root: root.to_path_buf(),
        repo_dir: Some(root.join("repo")),
        attachments_dir: root.join("attachments"),
        artifacts_dir: root.join("artifacts"),
        scratch_dir: root.join("scratch"),
        logs_dir: root.join("logs"),
    }
}

/// The canaries go in the environment of the `bwrap` process itself, which is
/// exactly how the runner's secrets get there in production. Nothing that
/// reaches the command may carry one.
#[cfg(target_os = "linux")]
#[test]
fn a_secret_in_the_runners_environment_never_reaches_the_command() {
    if !bubblewrap_supported() {
        eprintln!("skip: no bwrap");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for sub in [
        "repo",
        "scratch",
        "scratch/tmp",
        "artifacts",
        "logs",
        "attachments",
    ] {
        std::fs::create_dir_all(root.join(sub)).unwrap();
    }
    let m = manifest(root);
    let mut cmd = build_bwrap_command(
        "echo \"token=[${BLAZER_RUNNER_TOKEN:-none}]\"; echo \"key=[${OPENAI_API_KEY:-none}]\"",
        &root.join("scratch"),
        &m,
        &root.join("scratch"),
        &root.join("scratch/tmp"),
        "general",
    );
    cmd.env("BLAZER_RUNNER_TOKEN", "runner-canary-value");
    cmd.env("OPENAI_API_KEY", "provider-canary-value");
    let out = cmd.output().expect("bwrap runs");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "the jail must still run commands after clearing the environment: {stderr}"
    );
    assert!(
        !stdout.contains("runner-canary-value"),
        "the runner's token reached the command: {stdout}"
    );
    assert!(
        !stdout.contains("provider-canary-value"),
        "a provider key reached the command: {stdout}"
    );
    assert!(
        stdout.contains("token=[none]"),
        "the canary should read as unset inside the jail: {stdout}"
    );
}
