use crate::exec;
use anyhow::{bail, Result};
use blazer_common::sandbox::WorkspaceManifest;

/// Clone `repo_url` into the workspace repo/ dir, shallow, inside the jail.
pub fn clone(manifest: &WorkspaceManifest, repo_url: &str) -> Result<String> {
    if !(repo_url.starts_with("https://")
        || repo_url.starts_with("http://")
        || repo_url.starts_with("git://"))
    {
        bail!("only http(s)/git URLs are allowed");
    }
    let repo = manifest
        .repo_dir
        .clone()
        .unwrap_or_else(|| manifest.workspace_root.join("repo"));
    // Clone into repo/<name>; cwd is repo/ (inside the jail).
    let name = repo_url
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or("repo")
        .trim_end_matches(".git");
    let cmd = format!(
        "git clone --depth 1 {} {}",
        shell_quote(repo_url),
        shell_quote(name)
    );
    let out = exec::run(manifest, "git_lab", &cmd, &repo)?;
    if out.exit_code != Some(0) {
        bail!("git clone failed: {}", out.stderr.trim());
    }
    Ok(name.to_string())
}

fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}
