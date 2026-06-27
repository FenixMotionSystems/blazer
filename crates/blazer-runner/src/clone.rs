use crate::exec;
use anyhow::{bail, Result};
use blazer_common::sandbox::WorkspaceManifest;

/// Build the `Authorization: Basic …` header value that authenticates a GitHub
/// git-over-HTTPS clone/fetch.
///
/// Uses HTTP **Basic** auth (`x-access-token:<token>`), NOT Bearer. GitHub's git
/// smart-HTTP endpoint rejects `Authorization: Bearer` (that's for the REST API),
/// so a Bearer header silently fails auth → git falls back to prompting for a
/// username and clones of PRIVATE repos die with "could not read Username".
/// Mirrors `blazer-server`'s `coder::git_auth_config`.
fn basic_auth_header(token: &str) -> String {
    use base64::Engine as _;
    let basic =
        base64::engine::general_purpose::STANDARD.encode(format!("x-access-token:{token}"));
    format!("Authorization: Basic {basic}")
}

/// Clone `repo_url` into the workspace repo/ dir, shallow, inside the jail.
///
/// When `token` is `Some`, the GitHub credential is injected as an
/// `http.https://github.com/.extraHeader` via a transient `git -c …` flag (not
/// env — `exec::run` takes no env — and not persisted to any gitconfig). The
/// clone runs before the agent starts, so the token in argv is short-lived and
/// nothing concurrent observes it.
pub fn clone(
    manifest: &WorkspaceManifest,
    repo_url: &str,
    token: Option<&str>,
    branch: Option<&str>,
) -> Result<String> {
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
    // Build: git [-c http.…extraHeader=Basic …] clone --depth 1 [-b <branch>] <url> <name>
    let mut cmd = String::from("git");
    if let Some(t) = token {
        cmd.push_str(&format!(
            " -c {}",
            shell_quote(&format!(
                "http.https://github.com/.extraHeader={}",
                basic_auth_header(t)
            ))
        ));
    }
    cmd.push_str(" clone --depth 1");
    if let Some(b) = branch.map(str::trim).filter(|b| !b.is_empty()) {
        cmd.push_str(&format!(" -b {}", shell_quote(b)));
    }
    cmd.push_str(&format!(" {} {}", shell_quote(repo_url), shell_quote(name)));
    let out = exec::run(manifest, "git_lab", &cmd, &repo)?;
    if out.exit_code != Some(0) {
        bail!("git clone failed: {}", out.stderr.trim());
    }
    Ok(name.to_string())
}

fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

#[cfg(test)]
mod tests {
    #[test]
    fn basic_auth_header_uses_x_access_token_not_bearer() {
        use base64::Engine as _;
        let h = super::basic_auth_header("ghp_secret");
        let want = base64::engine::general_purpose::STANDARD.encode("x-access-token:ghp_secret");
        assert_eq!(h, format!("Authorization: Basic {want}"));
        assert!(!h.contains("Bearer"));
        assert!(!h.contains("ghp_secret"));
    }
}
