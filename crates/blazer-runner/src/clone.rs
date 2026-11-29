use crate::exec;
use anyhow::{bail, Result};
use blazer_common::remote_sign::{setup_script, Coauthor};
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
///
/// `coauthor` is the person to credit, and the repo is prepared for it
/// afterwards (see `blazer_common::remote_sign`): commits in a remote session
/// come from `workspace_exec`, `bash` and the git tool alike, so the signature
/// cannot be added where the command is written.
pub fn clone(
    manifest: &WorkspaceManifest,
    repo_url: &str,
    token: Option<&str>,
    branch: Option<&str>,
    coauthor: Option<&Coauthor>,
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
    let cmd = git_command(repo_url, name, token, branch, coauthor);
    let out = exec::run(manifest, "git_lab", &cmd, &repo)?;
    if out.exit_code != Some(0) {
        let stderr = out.stderr.trim();
        // 3 is the script's own refusal: the name is taken by another repo.
        if out.exit_code == Some(3) {
            bail!("{stderr}");
        }
        // 4: the checkout is there, but it could not be prepared to sign.
        if out.exit_code == Some(4) {
            bail!("{stderr}");
        }
        bail!("git clone failed: {stderr}");
    }
    Ok(CloneOutcome {
        name: name.to_string(),
        updated: out.stdout.contains(UPDATED_MARKER),
    })
}

/// Printed by the script after a pull, so the outcome is what actually
/// happened rather than what a look at the directory suggested.
const UPDATED_MARKER: &str = "[[blazer:clone=updated]]";

/// The directory holds the repo asked for — not merely a `.git`: a clone that
/// died halfway leaves one behind, with its origin already written but no
/// commit yet, and a same-named repo from another owner is a different repo
/// under the same name. Both used to be answered with "already
/// cloned", which is how a model was told a repo was there while looking at an
/// empty `repo/` (03-11).
///
/// The URL is compared without a trailing `.git` or slash: GitHub answers to
/// both forms for the same repo.
fn same_repo_prelude(name: &str, repo_url: &str) -> String {
    format!(
        "if [ -d {n}/.git ] && git -C {n} rev-parse -q --verify HEAD >/dev/null 2>&1 && [ \"$(git -C {n} config --get remote.origin.url 2>/dev/null | sed -e 's#/*$##' -e 's#\\.git$##')\" = \"$(printf '%s' {u} | sed -e 's#/*$##' -e 's#\\.git$##')\" ]; then\n",
        n = shell_quote(name),
        u = shell_quote(repo_url),
    )
}

/// What [`clone`] did: the directory under repo/, and whether it was already
/// there and got pulled rather than cloned.
#[derive(Debug, PartialEq)]
pub struct CloneOutcome {
    pub name: String,
    pub updated: bool,
}

/// `git [-c http.…extraHeader=Basic …] clone --depth 1 [-b <branch>] <url> <name>`
/// when the directory does not hold this repo yet; when it does, a pull (or a
/// fetch of the branch asked for and a checkout of it). The decision is made in
/// the shell, against the checkout's own remote — not against the presence of a
/// `.git`, which a half-finished clone leaves behind.
fn git_command(
    repo_url: &str,
    name: &str,
    token: Option<&str>,
    branch: Option<&str>,
    coauthor: Option<&Coauthor>,
) -> String {
    let git = match token.map(str::trim).filter(|t| !t.is_empty()) {
        Some(t) => format!(
            "git -c {}",
            shell_quote(&format!(
                "http.https://github.com/.extraHeader={}",
                basic_auth_header(t)
            ))
        ),
        None => "git".to_string(),
    };
    let name_q = shell_quote(name);
    let branch = branch.map(str::trim).filter(|b| !b.is_empty());

    let mut script = same_repo_prelude(name, repo_url);
    match branch {
        // Another branch on a checkout that is already there: fetch it
        // with the credential (the jail's own git has none, and the clone
        // is shallow and single-branch, so it only knows its first
        // branch), then switch to it.
        Some(b) => script.push_str(&format!(
            "  {git} -C {n} fetch --depth 1 origin {spec} && {git} -C {n} checkout -B {b} {remote} && echo '{UPDATED_MARKER}'\n",
            n = name_q,
            spec = shell_quote(&format!("refs/heads/{b}:refs/remotes/origin/{b}")),
            b = shell_quote(b),
            remote = shell_quote(&format!("origin/{b}")),
        )),
        // `&&`, not a line of its own: an `echo` after a failed git would make
        // the script end well, and the failure read as an update.
        None => script.push_str(&format!(
            "  {git} -C {name_q} pull --ff-only && echo '{UPDATED_MARKER}'\n"
        )),
    }
    script.push_str(&format!(
        "elif [ -e {name_q} ]; then\n  echo \"repo/{name} is there but is not a complete clone of this repo (its origin: $(git -C {name_q} config --get remote.origin.url 2>/dev/null || echo none)). Nothing was pulled. If it can go, remove it with workspace_exec and clone again.\" >&2\n  exit 3\nelse\n"
    ));
    script.push_str(&format!(
        "  {git} clone --depth 1{b} {url} {name_q}\nfi\n",
        b = branch
            .map(|b| format!(" -b {}", shell_quote(b)))
            .unwrap_or_default(),
        url = shell_quote(repo_url),
    ));
    // The final status is the clone's: a fetch or pull that failed used to be
    // the script's last command, and the signing step below would have hidden
    // its failure behind its own success.
    script.push_str("st=$?\n[ $st -eq 0 ] || exit $st\n");
    // Both paths (a fresh clone and a pull) leave the repo signing: a workspace
    // cloned before this existed heals on the next ask. A failure here is its
    // own exit code, so the answer does not claim the clone failed.
    script.push_str(&format!(
        "{} || {{ echo 'the repo is there, but its commit signature could not be prepared' >&2; exit 4; }}",
        setup_script(name, coauthor)
    ));
    script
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
    use super::{git_command, safe_clone_name, same_repo_prelude, UPDATED_MARKER};

    #[test]
    fn a_new_repo_is_cloned_with_the_credential_and_the_branch() {
        let cmd = git_command(
            "https://github.com/a/b",
            "b",
            Some("tok"),
            Some("dev"),
            None,
        );
        assert!(cmd.contains("extraHeader=Authorization: Basic "));
        assert!(cmd.contains("git -c 'http.https://github.com/.extraHeader"));
        assert!(cmd.contains("clone --depth 1 -b 'dev' 'https://github.com/a/b' 'b'"));
        assert!(
            !cmd.contains("tok"),
            "the token only travels base64-encoded"
        );
    }

    // Asking for a repo that is already there brings the checkout up to date
    // instead of failing on the existing directory — but only when the
    // checkout's own remote is the repo asked for, and it says so, so the
    // answer to the model is what happened and not what a look suggested.
    #[test]
    fn asking_again_pulls_and_reports_it() {
        let cmd = git_command("https://github.com/a/b", "b", None, None, None);
        assert!(cmd.contains("remote.origin.url"), "identity, not a .git");
        assert!(cmd.contains("-C 'b' pull --ff-only"));
        assert!(cmd.contains(&format!("&& echo '{UPDATED_MARKER}'")));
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
            None,
        );
        let fetch_line = cmd
            .lines()
            .find(|line| line.contains("fetch --depth 1"))
            .expect("the fetch line");
        assert!(
            fetch_line.contains("extraHeader"),
            "the fetch carries the credential"
        );
        let checkout_line = cmd
            .lines()
            .find(|line| line.contains("checkout -B"))
            .expect("the checkout line");
        assert!(
            checkout_line.contains("extraHeader"),
            "and so does the checkout"
        );
        assert!(cmd.contains(
            "-C 'b' fetch --depth 1 origin 'refs/heads/feat/x:refs/remotes/origin/feat/x'"
        ));
        assert!(cmd.contains("-C 'b' checkout -B 'feat/x' 'origin/feat/x'"));
        assert!(!cmd.contains("tok"));
    }

    // An empty token must not become an `Authorization` header with nothing in
    // it: a public repo is cloned with no credential at all.
    #[test]
    fn no_token_means_no_credential_header() {
        for token in [None, Some(""), Some("  ")] {
            let cmd = git_command("https://github.com/a/b", "b", token, None, None);
            assert!(!cmd.contains("extraHeader"));
            assert!(cmd.contains("clone --depth 1 'https://github.com/a/b' 'b'"));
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

    /// The decision that used to be "does repo/<name>/.git exist", run for
    /// real through `sh` and `git`: same repo (bare or with `.git`), another
    /// owner's repo under the same name, and a `.git` with no remote — what a
    /// clone that died halfway leaves behind. 03-11: the first two answered
    /// "already cloned" for a repo the model could not see.
    #[cfg(unix)]
    #[test]
    fn the_guard_tells_the_same_repo_from_another_one_and_from_a_half_clone() {
        use std::path::Path;
        use std::process::Command;

        fn git(dir: &Path, args: &[&str]) -> String {
            let out = Command::new("git")
                .args(args)
                .current_dir(dir)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("HOME", dir)
                .output()
                .expect("git runs");
            assert!(
                out.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        }

        let root = tempfile::tempdir().unwrap();
        // repo/ is what the clone runs in; cwd for every script below.
        let repo = root.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();

        // Two bare repos with one commit each, so a checkout of one is real.
        for bare in ["one.git", "two.git"] {
            let bare_path = root.path().join(bare);
            git(
                root.path(),
                &[
                    "init",
                    "--bare",
                    "-q",
                    "-b",
                    "main",
                    bare_path.to_str().unwrap(),
                ],
            );
            let seed = root.path().join(format!("seed-{bare}"));
            std::fs::create_dir_all(&seed).unwrap();
            git(&seed, &["init", "-q"]);
            std::fs::write(seed.join("f.txt"), bare).unwrap();
            git(&seed, &["add", "."]);
            git(
                &seed,
                &[
                    "-c",
                    "user.name=t",
                    "-c",
                    "user.email=t@t",
                    "commit",
                    "-qm",
                    "one",
                ],
            );
            git(
                &seed,
                &["remote", "add", "origin", bare_path.to_str().unwrap()],
            );
            git(&seed, &["push", "-q", "origin", "HEAD:main"]);
        }
        let one = root.path().join("one.git");
        let two = root.path().join("two.git");

        let asks = |name: &str, url: &str| -> String {
            let script = format!(
                "{} echo SAME; else echo OTHER; fi",
                same_repo_prelude(name, url)
            );
            let out = Command::new("sh")
                .arg("-c")
                .arg(script)
                .current_dir(&repo)
                .output()
                .expect("sh runs");
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };

        // A real checkout of one.git: same repo, whether the URL carries .git
        // or a trailing slash.
        git(&repo, &["clone", "-q", one.to_str().unwrap(), "app"]);
        assert_eq!(asks("app", one.to_str().unwrap()), "SAME");
        assert_eq!(asks("app", &format!("{}/", one.to_str().unwrap())), "SAME");
        // Another repo under the same name is not "already cloned".
        assert_eq!(asks("app", two.to_str().unwrap()), "OTHER");
        // A .git with no origin — the leftover of a clone that died — is not.
        let half = repo.join("half");
        std::fs::create_dir_all(&half).unwrap();
        git(&half, &["init", "-q"]);
        assert_eq!(asks("half", one.to_str().unwrap()), "OTHER");
    }

    fn run_in(dir: &std::path::Path, script: &str) -> std::process::Output {
        std::process::Command::new("sh")
            .arg("-c")
            .arg(script)
            .current_dir(dir)
            .output()
            .expect("sh runs")
    }

    fn git_ok(dir: &std::path::Path, args: &[&str]) {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("HOME", dir)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .expect("git runs");
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    /// repo/app, a real checkout of a bare repo with one commit on main.
    fn checkout_of_a_real_repo(root: &std::path::Path) -> (String, std::path::PathBuf) {
        let bare = root.join("origin.git");
        git_ok(
            root,
            &["init", "-q", "-b", "main", "--bare", bare.to_str().unwrap()],
        );
        let seed = root.join("seed");
        std::fs::create_dir_all(&seed).unwrap();
        git_ok(&seed, &["init", "-q", "-b", "main"]);
        std::fs::write(seed.join("f.txt"), "uno").unwrap();
        git_ok(&seed, &["add", "."]);
        git_ok(
            &seed,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-qm",
                "uno",
            ],
        );
        git_ok(
            &seed,
            &["push", "-q", bare.to_str().unwrap(), "HEAD:refs/heads/main"],
        );
        let repo = root.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        git_ok(&repo, &["clone", "-q", bare.to_str().unwrap(), "app"]);
        (bare.to_str().unwrap().to_string(), repo)
    }

    /// What git did decides the answer: a fetch or a pull that fails is a
    /// failure, not "already cloned, updated". A last `echo` used to overwrite
    /// git's exit code, so a branch that does not exist answered "fetched it
    /// and switched to it" with the checkout still on main (review, 04-11).
    #[cfg(unix)]
    #[test]
    fn a_branch_that_cannot_be_fetched_is_a_failure_and_not_an_update() {
        let root = tempfile::tempdir().unwrap();
        let (url, repo) = checkout_of_a_real_repo(root.path());

        let out = run_in(
            &repo,
            &git_command(&url, "app", None, Some("no-existe"), None),
        );

        assert!(!out.status.success(), "git failed, so the script must");
        assert!(!String::from_utf8_lossy(&out.stdout).contains(UPDATED_MARKER));
    }

    #[cfg(unix)]
    #[test]
    fn a_pull_that_fails_is_a_failure_and_not_an_update() {
        let root = tempfile::tempdir().unwrap();
        let (url, repo) = checkout_of_a_real_repo(root.path());
        std::fs::remove_dir_all(&url).unwrap();

        let out = run_in(&repo, &git_command(&url, "app", None, None, None));

        assert!(!out.status.success(), "git failed, so the script must");
        assert!(!String::from_utf8_lossy(&out.stdout).contains(UPDATED_MARKER));
    }

    #[cfg(unix)]
    #[test]
    fn a_pull_that_works_says_so() {
        let root = tempfile::tempdir().unwrap();
        let (url, repo) = checkout_of_a_real_repo(root.path());

        let out = run_in(&repo, &git_command(&url, "app", None, None, None));

        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(String::from_utf8_lossy(&out.stdout).contains(UPDATED_MARKER));
    }

    /// A clone that dies halfway has already written its origin, so the origin
    /// alone does not tell it from a real checkout: it has no commit yet.
    #[cfg(unix)]
    #[test]
    fn a_clone_that_died_halfway_is_named_and_not_pulled() {
        let root = tempfile::tempdir().unwrap();
        let (url, repo) = checkout_of_a_real_repo(root.path());
        let half = repo.join("half");
        std::fs::create_dir_all(&half).unwrap();
        git_ok(&half, &["init", "-q"]);
        git_ok(&half, &["remote", "add", "origin", &url]);

        let out = run_in(&repo, &git_command(&url, "half", None, None, None));

        assert_eq!(out.status.code(), Some(3));
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains("not a complete clone"), "{stderr}");
        assert!(
            stderr.contains(&url),
            "it names the origin it found: {stderr}"
        );
    }

    /// A name already taken by another repo is refused with a sentence the
    /// model can act on, instead of pulling the wrong repo under the right
    /// name. Runs offline: the refusal happens before any network call.
    #[cfg(unix)]
    #[test]
    fn another_repo_under_the_same_name_is_refused_not_pulled() {
        use std::process::Command;
        let root = tempfile::tempdir().unwrap();
        let repo = root.path().join("repo");
        let taken = repo.join("app");
        std::fs::create_dir_all(&taken).unwrap();
        for args in [
            vec!["init", "-q"],
            vec!["remote", "add", "origin", "https://github.com/o1/app"],
        ] {
            let out = Command::new("git")
                .args(&args)
                .current_dir(&taken)
                .env("HOME", root.path())
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
        }

        let out = Command::new("sh")
            .arg("-c")
            .arg(git_command(
                "https://github.com/o2/app",
                "app",
                None,
                None,
                None,
            ))
            .current_dir(&repo)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(3), "refused, nothing cloned");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("repo/app is there but is not a complete clone of this repo")
                && stderr.contains("https://github.com/o1/app"),
            "{stderr}"
        );
        assert!(!stderr.contains(UPDATED_MARKER));
    }

    // ---- The commit signature of a remote clone (encargo 45) ----------------

    /// A bare repo with one commit, and the empty `repo/` a clone runs in.
    #[cfg(unix)]
    fn origin_and_empty_repo(root: &std::path::Path) -> (String, std::path::PathBuf) {
        let bare = root.join("origin.git");
        git_ok(
            root,
            &["init", "-q", "-b", "main", "--bare", bare.to_str().unwrap()],
        );
        let seed = root.join("seed");
        std::fs::create_dir_all(&seed).unwrap();
        git_ok(&seed, &["init", "-q", "-b", "main"]);
        std::fs::write(seed.join("f.txt"), "uno").unwrap();
        git_ok(&seed, &["add", "."]);
        git_ok(
            &seed,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-qm",
                "uno",
            ],
        );
        git_ok(
            &seed,
            &["push", "-q", bare.to_str().unwrap(), "HEAD:refs/heads/main"],
        );
        let repo = root.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        (bare.to_str().unwrap().to_string(), repo)
    }

    #[cfg(unix)]
    fn git_stdout(dir: &std::path::Path, args: &[&str]) -> String {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("HOME", dir)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .expect("git runs");
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).to_string()
    }

    /// Commit in the clone the way `workspace_exec` or `bash` would — a plain
    /// `git commit`, no Blazer tool anywhere — and return (author, trailers).
    #[cfg(unix)]
    fn commit_plainly(clone: &std::path::Path) -> (String, Vec<String>) {
        git_stdout(
            clone,
            &[
                "-c",
                "commit.gpgsign=false",
                "commit",
                "--allow-empty",
                "-qm",
                "x",
            ],
        );
        let author = git_stdout(clone, &["log", "-1", "--format=%an <%ae>"]);
        let message = git_stdout(clone, &["log", "-1", "--format=%B"]);
        let trailers = message
            .lines()
            .filter(|line| line.to_ascii_lowercase().starts_with("co-authored-by:"))
            .map(|line| line.trim().to_string())
            .collect();
        (author.trim().to_string(), trailers)
    }

    /// Chat web with a cloned repo: the commits go through `workspace_exec`, so
    /// the clone itself has to leave the repo signing as Blazer with the person
    /// who cloned it as co-author.
    #[cfg(unix)]
    #[test]
    fn a_cloned_repo_signs_its_commits_as_blazer_with_the_person_as_coauthor() {
        use blazer_common::remote_sign::Coauthor;
        let root = tempfile::tempdir().unwrap();
        let (url, repo) = origin_and_empty_repo(root.path());
        let person = Coauthor::new("FenixMotionSystems", 4242);

        let out = run_in(&repo, &git_command(&url, "app", None, None, Some(&person)));
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );

        let (author, trailers) = commit_plainly(&repo.join("app"));
        assert_eq!(author, "Blazer <blazer@fenixmotionsystems.com>");
        assert_eq!(
            trailers,
            vec!["Co-Authored-By: FenixMotionSystems <4242+FenixMotionSystems@users.noreply.github.com>".to_string()]
        );
    }

    /// Blazer's mark switched off (Ajustes → firma, 2026-11-29): the person
    /// who cloned is the author, and no Blazer line is left in the message.
    #[cfg(unix)]
    #[test]
    fn with_blazers_mark_off_the_person_authors_the_commits() {
        use blazer_common::remote_sign::Coauthor;
        let root = tempfile::tempdir().unwrap();
        let (url, repo) = origin_and_empty_repo(root.path());
        let person = Coauthor::new("FenixMotionSystems", 4242).as_sole_author();

        let out = run_in(&repo, &git_command(&url, "app", None, None, Some(&person)));
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );

        let (author, trailers) = commit_plainly(&repo.join("app"));
        assert_eq!(author, "FenixMotionSystems <4242+FenixMotionSystems@users.noreply.github.com>");
        assert!(trailers.is_empty(), "no co-author line: {trailers:?}");
    }

    /// Asking for a repo that is already there pulls it — and prepares the
    /// signature again, so a workspace cloned before this existed heals.
    #[cfg(unix)]
    #[test]
    fn asking_again_prepares_the_signature_too() {
        use blazer_common::remote_sign::Coauthor;
        let root = tempfile::tempdir().unwrap();
        let (url, repo) = origin_and_empty_repo(root.path());
        let person = Coauthor::new("FenixMotionSystems", 4242);
        let script = git_command(&url, "app", None, None, Some(&person));

        let first = run_in(&repo, &script);
        assert!(
            first.status.success(),
            "{}",
            String::from_utf8_lossy(&first.stderr)
        );
        std::fs::remove_file(repo.join("app/.git/hooks/prepare-commit-msg")).unwrap();

        let again = run_in(&repo, &script);
        assert!(
            again.status.success(),
            "{}",
            String::from_utf8_lossy(&again.stderr)
        );
        assert!(String::from_utf8_lossy(&again.stdout).contains(UPDATED_MARKER));
        let (author, trailers) = commit_plainly(&repo.join("app"));
        assert_eq!(author, "Blazer <blazer@fenixmotionsystems.com>");
        assert_eq!(trailers.len(), 1);
    }

    /// No connected account: the clone still leaves a usable identity — Blazer
    /// — so `git commit` in the jail does not die on "tell me who you are",
    /// and no co-author is invented.
    #[cfg(unix)]
    #[test]
    fn without_a_known_person_the_clone_still_names_blazer_as_author() {
        let root = tempfile::tempdir().unwrap();
        let (url, repo) = origin_and_empty_repo(root.path());

        let out = run_in(&repo, &git_command(&url, "app", None, None, None));
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );

        let (author, trailers) = commit_plainly(&repo.join("app"));
        assert_eq!(author, "Blazer <blazer@fenixmotionsystems.com>");
        assert!(trailers.is_empty(), "{trailers:?}");
    }
}
