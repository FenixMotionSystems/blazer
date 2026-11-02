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
    let basic = base64::engine::general_purpose::STANDARD.encode(format!("x-access-token:{token}"));
    format!("Authorization: Basic {basic}")
}

/// Clone `repo_url` into the workspace repo/ dir, shallow, inside the jail —
/// or, when repo/<name> is already a checkout, pull it instead, so asking for
/// the same repo again brings it up to date rather than failing on an
/// existing directory.
///
/// When `token` is `Some` (and not empty), the GitHub credential is injected as
/// an `http.https://github.com/.extraHeader` via a transient `git -c …` flag
/// (not env — `exec::run` takes no env — and not persisted to any gitconfig).
/// The command runs while the agent waits on it, so the token in argv is
/// short-lived and nothing concurrent observes it.
pub fn clone(
    manifest: &WorkspaceManifest,
    repo_url: &str,
    token: Option<&str>,
    branch: Option<&str>,
) -> Result<CloneOutcome> {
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
    let name = safe_clone_name(repo_url);
    let updated = repo.join(name).join(".git").exists();
    let cmd = git_command(repo_url, name, token, branch, updated);
    let out = exec::run(manifest, "git_lab", &cmd, &repo)?;
    if out.exit_code != Some(0) {
        let verb = if updated { "pull" } else { "clone" };
        bail!("git {verb} failed: {}", out.stderr.trim());
    }
    Ok(CloneOutcome {
        name: name.to_string(),
        updated,
    })
}

/// What [`clone`] did: the directory under repo/, and whether it was already
/// there and got pulled rather than cloned.
#[derive(Debug, PartialEq)]
pub struct CloneOutcome {
    pub name: String,
    pub updated: bool,
}

/// `git [-c http.…extraHeader=Basic …] clone --depth 1 [-b <branch>] <url> <name>`
/// for a new checkout, or `git [-c …] -C <name> pull --ff-only` for one that
/// exists. With a `branch` and a checkout already there, that branch is
/// fetched and checked out instead of pulling the current one.
fn git_command(
    repo_url: &str,
    name: &str,
    token: Option<&str>,
    branch: Option<&str>,
    existing: bool,
) -> String {
    let mut cmd = String::from("git");
    if let Some(t) = token.map(str::trim).filter(|t| !t.is_empty()) {
        cmd.push_str(&format!(
            " -c {}",
            shell_quote(&format!(
                "http.https://github.com/.extraHeader={}",
                basic_auth_header(t)
            ))
        ));
    }
    let branch = branch.map(str::trim).filter(|b| !b.is_empty());
    if existing {
        match branch {
            // Another branch on a checkout that is already there: fetch it
            // with the credential (the jail's own git has none, and the clone
            // is shallow and single-branch, so it only knows its first
            // branch), then switch to it.
            Some(b) => cmd.push_str(&format!(
                " -C {n} fetch --depth 1 origin {spec} && git -C {n} checkout -B {b} {remote}",
                n = shell_quote(name),
                spec = shell_quote(&format!("refs/heads/{b}:refs/remotes/origin/{b}")),
                b = shell_quote(b),
                remote = shell_quote(&format!("origin/{b}")),
            )),
            None => cmd.push_str(&format!(" -C {} pull --ff-only", shell_quote(name))),
        }
        return cmd;
    }
    cmd.push_str(" clone --depth 1");
    if let Some(b) = branch {
        cmd.push_str(&format!(" -b {}", shell_quote(b)));
    }
    cmd.push_str(&format!(" {} {}", shell_quote(repo_url), shell_quote(name)));
    cmd
}

fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// Derive the `git clone <url> <name>` destination directory NAME (relative
/// to `repo/`, inside the jail) from a repo URL's last path segment.
///
/// Rejects traversal-shaped results — a crafted URL ending in e.g. "/.."
/// would otherwise yield `name == ".."`, aiming the clone at repo/'s PARENT
/// instead of a subdirectory of it. Defense in depth: don't rely on the
/// jail's mount layout happening to already block a write there (unverified
/// either way, see docs/audit-2026-07-11.md) — same convention
/// `workspace::Store::ensure_valid_id` uses for workspace ids.
fn safe_clone_name(repo_url: &str) -> &str {
    let name = repo_url
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or("repo")
        .trim_end_matches(".git");
    if name.is_empty() || name == "." || name == ".." || name.contains('/') {
        "repo"
    } else {
        name
    }
}

#[cfg(test)]
mod tests {
    use super::{git_command, safe_clone_name};

    #[test]
    fn a_new_repo_is_cloned_with_the_credential_and_the_branch() {
        let cmd = git_command(
            "https://github.com/a/b",
            "b",
            Some("tok"),
            Some("dev"),
            false,
        );
        assert!(
            cmd.starts_with("git -c 'http.https://github.com/.extraHeader=Authorization: Basic ")
        );
        assert!(cmd.ends_with(" clone --depth 1 -b 'dev' 'https://github.com/a/b' 'b'"));
        assert!(
            !cmd.contains("tok"),
            "the token only travels base64-encoded"
        );
    }

    // Asking for a repo that is already there used to fail on the existing
    // directory; it now brings the checkout up to date.
    #[test]
    fn a_repo_already_cloned_is_pulled_instead() {
        let cmd = git_command("https://github.com/a/b", "b", Some("tok"), None, true);
        assert!(cmd.contains("extraHeader"));
        assert!(cmd.ends_with(" -C 'b' pull --ff-only"));
        assert!(!cmd.contains("clone"));
    }

    // 02-11/03, web: the repo was already cloned on main and the agent asked
    // for feat/f1v2-v1.6.0-app; the pull stayed on main, and a `git fetch` by
    // hand failed in the jail (no credential there, shallow clone).
    #[test]
    fn a_repo_already_cloned_switches_to_the_branch_asked_for() {
        let cmd = git_command(
            "https://github.com/a/b",
            "b",
            Some("tok"),
            Some("feat/x"),
            true,
        );
        let (fetch, checkout) = cmd.split_once(" && ").expect("fetch, then checkout");
        assert!(
            fetch.contains("extraHeader"),
            "the fetch carries the credential"
        );
        assert!(fetch.ends_with(
            " -C 'b' fetch --depth 1 origin 'refs/heads/feat/x:refs/remotes/origin/feat/x'"
        ));
        assert_eq!(checkout, "git -C 'b' checkout -B 'feat/x' 'origin/feat/x'");
        assert!(!cmd.contains("tok"));
    }

    // An empty token must not become an `Authorization` header with nothing in
    // it: a public repo is cloned with no credential at all.
    #[test]
    fn no_token_means_no_credential_header() {
        for token in [None, Some(""), Some("  ")] {
            let cmd = git_command("https://github.com/a/b", "b", token, None, false);
            assert_eq!(cmd, "git clone --depth 1 'https://github.com/a/b' 'b'");
        }
    }

    #[test]
    fn safe_clone_name_extracts_the_last_path_segment() {
        assert_eq!(safe_clone_name("https://github.com/foo/bar.git"), "bar");
        assert_eq!(safe_clone_name("https://github.com/foo/bar"), "bar");
        assert_eq!(safe_clone_name("https://github.com/foo/bar/"), "bar");
    }

    // A repo_url crafted to end in "/.." (or "/.") would otherwise make
    // `name == ".."`, aiming `git clone <url> <name>` at repo/'s PARENT
    // instead of a subdirectory of it. Must fall back to a safe literal name
    // instead — regardless of whether the jail's mount layout happens to
    // already block a write there.
    #[test]
    fn safe_clone_name_rejects_traversal_and_empty_segments() {
        assert_eq!(safe_clone_name("https://x/foo/.."), "repo");
        assert_eq!(safe_clone_name("https://x/foo/."), "repo");
        assert_eq!(safe_clone_name("https://x/.."), "repo");
        assert_eq!(safe_clone_name(""), "repo");
    }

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
