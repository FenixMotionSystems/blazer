//! Signing of the commits Blazer makes for a person on a remote machine.
//!
//! Local (the TUI, `blazer run`, MCP) the person is the author — their own git —
//! and Blazer signs as co-author. Remotely (a coder job on the server, web chat with a
//! cloned repo) the commits are Blazer's: Blazer signs as author, and the person
//! who launched the job is the co-author, which is the only one of the two
//! GitHub lists under Contributors.
//!
//! The co-author cannot be added from the command text: those commits arrive
//! through `workspace_exec`, through `bash` and through the `git` tool alike, and
//! guessing from the text of a command is exactly what must not be done. So the
//! repository itself is prepared — git config plus a `prepare-commit-msg` hook —
//! once, by [`setup_script`], and every commit made there afterwards is signed
//! without anyone having to remember it.

use serde::{Deserialize, Serialize};

/// The author every commit Blazer makes remotely carries.
pub const AUTHOR_NAME: &str = "Blazer";

/// The address linked to the `blazer-agent` GitHub account. GitHub lists only
/// the AUTHOR of a commit under Contributors, which is the whole reason this
/// remote pair is the other way round from the local one.
pub const AUTHOR_EMAIL: &str = "blazer@fenixmotionsystems.com";

/// The person credited as co-author of a remote commit: the GitHub account the
/// repo was cloned with.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Coauthor {
    pub login: String,
    /// GitHub's numeric id for the account, which its noreply address needs.
    pub id: u64,
    /// Blazer's mark is off (the person's signature switch, 2026-11-29): the
    /// person is the author and no Blazer line is written. It travels with the
    /// person to the runner, so every clone path honours the switch.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub sole_author: bool,
}

impl Coauthor {
    pub fn new(login: impl Into<String>, id: u64) -> Self {
        Self {
            login: login.into(),
            id,
            sole_author: false,
        }
    }

    /// The same person, signing alone: Blazer's mark is off.
    pub fn as_sole_author(mut self) -> Self {
        self.sole_author = true;
        self
    }

    /// GitHub's noreply address for the account: nothing of the person's real
    /// address has to be known or published.
    pub fn email(&self) -> String {
        format!("{}+{}@users.noreply.github.com", self.id, self.login)
    }

    /// The trailer's value, `login <email>`.
    pub fn trailer_value(&self) -> String {
        format!("{} <{}>", self.login, self.email())
    }

    /// The trailer line itself.
    pub fn trailer_line(&self) -> String {
        format!("Co-Authored-By: {}", self.trailer_value())
    }
}

/// The shell snippet that prepares the repo at `repo` to sign as Blazer with
/// `coauthor` as co-author. `repo` is a path, absolute or relative to the
/// caller's cwd — the runner runs this with its cwd already in `repo/`.
///
/// Nothing here is a secret and nothing reaches the network: the hook is a file
/// inside the clone, and the trailer names the person's public noreply address.
pub fn setup_script(repo: &str, coauthor: Option<&Coauthor>) -> String {
    if let Some(person) = coauthor.filter(|c| c.sole_author) {
        return setup_script_as_person(repo, person);
    }
    let mut script = format!(
        "git -C {repo} config user.name {name} && git -C {repo} config user.email {email}",
        repo = quote(repo),
        name = quote(AUTHOR_NAME),
        email = quote(AUTHOR_EMAIL),
    );
    if let Some(coauthor) = coauthor {
        // A `--template=` repo can arrive without a hooks dir; a clone gets one.
        let hooks = format!("{repo}/.git/hooks");
        let hook = format!("{hooks}/prepare-commit-msg");
        let lines: Vec<String> = hook_lines(coauthor)
            .iter()
            .map(|line| quote(line))
            .collect();
        script.push_str(&format!(
            " && mkdir -p {hooks} && printf '%s\\n' {lines} > {hook} && chmod 755 {hook}",
            hooks = quote(&hooks),
            lines = lines.join(" "),
            hook = quote(&hook),
        ));
    }
    script
}

/// The shell snippet for a repo whose commits are the person's own: Blazer's
/// mark is switched off. The person authors with their noreply address, and a
/// hook drops any `Co-Authored-By: Blazer` line an agent's message carries.
pub fn setup_script_as_person(repo: &str, person: &Coauthor) -> String {
    let hooks = format!("{repo}/.git/hooks");
    let hook = format!("{hooks}/prepare-commit-msg");
    let lines: Vec<String> = [
        "#!/bin/sh",
        "# Blazer, remote signing: the person signs these commits and asked for",
        "# no Blazer mark, so a Blazer co-author line is dropped.",
        "msg=\"$1\"",
        "sed -i '/Co-Authored-By: Blazer <blazer@fenixmotionsystems\\.com>/d' \"$msg\"",
    ]
    .iter()
    .map(|line| quote(line))
    .collect();
    format!(
        "git -C {repo_q} config user.name {name} && git -C {repo_q} config user.email {email} \
         && mkdir -p {hooks} && printf '%s\\n' {lines} > {hook} && chmod 755 {hook}",
        repo_q = quote(repo),
        name = quote(&person.login),
        email = quote(&person.email()),
        hooks = quote(&hooks),
        lines = lines.join(" "),
        hook = quote(&hook),
    )
}

/// The hook's body, one entry per line.
fn hook_lines(coauthor: &Coauthor) -> Vec<String> {
    vec![
        "#!/bin/sh".to_string(),
        // Why a hook and not the command text: commits in a remote session come
        // through `workspace_exec`, `bash` and the `git` tool alike, and reading
        // the command to decide is how the co-author line went missing before.
        "# Blazer, remote signing: the person who launched this job is the".to_string(),
        "# co-author of every commit made in this repo, whichever tool wrote it.".to_string(),
        "# Blazer is the author here, so a Blazer co-author line would name it".to_string(),
        "# twice — drop it. addIfDifferent keeps an --amend from adding a second".to_string(),
        "# copy of the person's line.".to_string(),
        "msg=\"$1\"".to_string(),
        "sed -i '/Co-Authored-By: Blazer <blazer@fenixmotionsystems\\.com>/d' \"$msg\"".to_string(),
        format!(
            "git interpret-trailers --if-exists addIfDifferent --in-place --trailer {} \"$msg\"",
            quote(&coauthor.trailer_line())
        ),
    ]
}

/// Single-quote `value` for sh: a login or a path cannot break out of the
/// command it is pasted into.
fn quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::path::{Path, PathBuf};

    fn person() -> Coauthor {
        Coauthor::new("octocat", 1234567)
    }

    // The four tests below run the script for real: a `#!/bin/sh` hook calling
    // `sed -i`, `chmod 755` and `git interpret-trailers`, launched from a
    // `bash -c` with a throwaway HOME. That is what the script is for — the
    // Linux runner (`blazer-runner`, inside its bwrap jail) and the server's
    // `/exec` in that same jail. Blazer has no Windows runner: on Windows the
    // string is built and sent to a machine that can run it, never run there,
    // and Windows ships no `sh` for the hook. A test that demanded one would be
    // testing a shell Blazer does not have (lote 130). The string assertions
    // further down keep running on every platform.
    /// Run a shell command with the real git, in a throwaway HOME so the
    /// machine's own gitconfig (gpg signing, hooksPath) cannot decide what the
    /// test observes.
    #[cfg(unix)]
    fn run(command: &str, cwd: &Path, home: &Path) -> String {
        let out = std::process::Command::new("bash")
            .arg("-c")
            .arg(command)
            .current_dir(cwd)
            .env("HOME", home)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .expect("bash");
        assert!(
            out.status.success(),
            "`{command}` failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).to_string()
    }

    #[cfg(unix)]
    fn commit(repo: &Path, home: &Path, message: &str) -> String {
        run(
            &format!(
                "git -C {} -c commit.gpgsign=false commit --allow-empty -m {}",
                repo.display(),
                shell_words(message)
            ),
            repo.parent().unwrap_or(repo),
            home,
        );
        run(
            &format!("git -C {} log -1 --format=%B", repo.display()),
            repo.parent().unwrap_or(repo),
            home,
        )
    }

    /// A message argument quoted for `bash -c`, newlines and all.
    #[cfg(unix)]
    fn shell_words(text: &str) -> String {
        format!("'{}'", text.replace('\'', "'\\''"))
    }

    #[cfg(unix)]
    fn prepared_repo(coauthor: Option<&Coauthor>) -> (tempfile::TempDir, PathBuf, PathBuf) {
        let tmp = tempfile::tempdir().expect("temp dir");
        let home = tmp.path().join("home");
        std::fs::create_dir(&home).expect("home");
        let repo = tmp.path().join("repo");
        run("git init -q repo", tmp.path(), &home);
        run(&setup_script("repo", coauthor), tmp.path(), &home);
        (tmp, repo, home)
    }

    #[cfg(unix)]
    fn trailer_lines(message: &str) -> Vec<String> {
        message
            .lines()
            .filter(|line| line.to_ascii_lowercase().starts_with("co-authored-by:"))
            .map(|line| line.trim().to_string())
            .collect()
    }

    // The case the person asked for: a commit written by a plain `git commit` — no
    // Blazer tool in the way — comes out as Blazer's, with this person as the
    // only co-author.
    #[cfg(unix)]
    #[test]
    fn a_plain_commit_signs_as_blazer_with_the_person_as_coauthor() {
        let (_tmp, repo, home) = prepared_repo(Some(&person()));
        let message = commit(&repo, &home, "a change");
        let author = run(
            &format!("git -C {} log -1 --format='%an <%ae>'", repo.display()),
            &repo,
            &home,
        );
        assert_eq!(
            author.trim(),
            format!("{AUTHOR_NAME} <{AUTHOR_EMAIL}>"),
            "Blazer is the author remotely"
        );
        assert_eq!(
            trailer_lines(&message),
            vec![
                "Co-Authored-By: octocat <1234567+octocat@users.noreply.github.com>"
                    .to_string()
            ],
            "and exactly one co-author line, the person's"
        );
    }

    // `git commit --amend` re-runs the hook on a message that already carries the
    // trailer; it must not come out with two.
    #[cfg(unix)]
    #[test]
    fn an_amend_does_not_add_a_second_coauthor_line() {
        let (_tmp, repo, home) = prepared_repo(Some(&person()));
        commit(&repo, &home, "a change");
        run(
            &format!(
                "git -C {} -c commit.gpgsign=false commit --amend --allow-empty --no-edit",
                repo.display()
            ),
            &repo,
            &home,
        );
        let message = run(
            &format!("git -C {} log -1 --format=%B", repo.display()),
            &repo,
            &home,
        );
        assert_eq!(trailer_lines(&message).len(), 1, "{message}");
    }

    // Without a connected account there is no person to credit, and an invented
    // co-author is worse than none: Blazer signs alone.
    #[cfg(unix)]
    #[test]
    fn without_a_known_person_blazer_signs_alone() {
        let (_tmp, repo, home) = prepared_repo(None);
        let message = commit(&repo, &home, "a change");
        let author = run(
            &format!("git -C {} log -1 --format='%an <%ae>'", repo.display()),
            &repo,
            &home,
        );
        assert_eq!(author.trim(), format!("{AUTHOR_NAME} <{AUTHOR_EMAIL}>"));
        assert!(trailer_lines(&message).is_empty(), "{message}");
    }

    // Remotely Blazer is the author, so a `Co-Authored-By: Blazer …` line — the
    // one the git tool writes on the local surfaces, or a model copying it —
    // would name Blazer twice. The hook drops it.
    #[cfg(unix)]
    #[test]
    fn a_blazer_coauthor_line_does_not_survive_the_hook() {
        let (_tmp, repo, home) = prepared_repo(Some(&person()));
        let message = commit(
            &repo,
            &home,
            "a change\n\nCo-Authored-By: Blazer <blazer@fenixmotionsystems.com>",
        );
        assert_eq!(
            trailer_lines(&message),
            vec![
                "Co-Authored-By: octocat <1234567+octocat@users.noreply.github.com>"
                    .to_string()
            ],
            "{message}"
        );
    }

    // The hook is a file inside the clone: no token, no network. A `prepare-`
    // hook runs on every commit, and one that reaches GitHub would make it from
    // a machine that only cloned.
    #[test]
    fn the_hook_holds_no_secret_and_asks_nobody() {
        let script = setup_script("repo", Some(&person()));
        for forbidden in ["http", "token", "curl", "wget"] {
            assert!(
                !script.to_ascii_lowercase().contains(forbidden),
                "`{forbidden}` in the setup script: {script}"
            );
        }
    }

    // The runner prepares the repo of a workspace by relative path (its cwd is
    // the workspace's repo/), so the script must not depend on an absolute one.
    #[test]
    fn the_script_works_on_a_relative_repo_path() {
        assert!(setup_script("some/repo", Some(&person())).contains("git -C 'some/repo'"));
    }

    /// Blazer's mark switched off: the person authors, and a Blazer co-author
    /// line that an agent's commit message carries is dropped by the hook.
    #[test]
    fn as_the_person_the_commits_are_theirs_with_no_blazer_mark() {
        let person = person();
        let script = setup_script_as_person("/w/repo", &person);
        assert!(
            script.contains(&format!("user.name {}", quote(&person.login))),
            "{script}"
        );
        assert!(
            script.contains(&format!("user.email {}", quote(&person.email()))),
            "{script}"
        );
        assert!(!script.contains(AUTHOR_EMAIL), "{script}");
        assert!(script.contains("prepare-commit-msg"), "{script}");
        assert!(script.contains("/Co-Authored-By: Blazer"), "{script}");
        assert!(!script.contains("--trailer"), "{script}");
    }
}
