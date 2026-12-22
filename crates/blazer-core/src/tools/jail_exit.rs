//! The door of the `auto` jail: one command that asks to run outside it.
//!
//! Some work cannot be done inside: a build wrapper that asks systemd for a
//! memory cap, a service to restart, a setting in `~/.config`. The agent used
//! to hit the wall and leave a script for the person to run. Now `bash` takes
//! `outside_jail` with the reason, the person gets a card with the exact
//! command, and a yes runs that one command outside.
//!
//! Three rules keep the door a door:
//!
//! - only a person opens it: the `auto` reviewer never does, and a turn with
//!   nobody in front (a child, a headless run) is refused, not let through;
//! - leaving takes a **pass** the agent loop hands the executor after that yes
//!   ([`ToolExecutor::grant_jail_exit`]), good for one command. An argument on
//!   its own opens nothing: without the pass the command runs in the jail;
//! - «always» remembers one command of one project, in a file of its own under
//!   `~/.blazer`. The jail mounts it read-only and the file tools refuse it, so
//!   an agent cannot write itself a yes. It is not in the client config because
//!   that one may live inside the project, where the agent writes.

use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::ToolExecutor;

/// The argument of `bash` that asks to leave, carrying the reason.
pub const EXIT_ARG: &str = "outside_jail";

/// What «always» would remember, put beside the arguments of the card by the
/// gate so every screen can show it. Never read from the model.
pub const EXIT_RULE_ARG: &str = "outside_jail_rule";

/// The payload of a yes that is also «and always».
pub const REMEMBER_KEY: &str = "remember_outside_jail";

const RULES_FILE: &str = "outside-jail.json";

/// One command the person lets out of the jail without asking again.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExitRule {
    /// The repository it belongs to; its worktrees count as the same one.
    pub project: PathBuf,
    /// The whole command, or program and subcommand when `prefix`.
    pub command: String,
    /// Any arguments may follow.
    #[serde(default)]
    pub prefix: bool,
    /// Where an exact command runs: the same text elsewhere is another command.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<PathBuf>,
}

impl ExitRule {
    /// What «always» remembers for this command.
    ///
    /// Program and subcommand (`/…/cargo-safe.sh test …`) when the line is one
    /// plain command of a program that does what its name says. A shell, an
    /// interpreter or a wrapper runs whatever comes after it, so for those, and
    /// for anything composed, it is the exact line.
    pub fn for_command(command: &str, cwd: &Path, project: &Path) -> Self {
        match program_and_subcommand(command, cwd) {
            Some(command) => Self {
                project: project.to_path_buf(),
                command,
                prefix: true,
                cwd: None,
            },
            None => Self {
                project: project.to_path_buf(),
                command: command.trim().to_string(),
                prefix: false,
                cwd: Some(cwd.to_path_buf()),
            },
        }
    }

    /// How a card names it: `cargo-safe.sh test …`.
    pub fn label(&self) -> String {
        if self.prefix {
            format!("{} …", self.command)
        } else {
            self.command.clone()
        }
    }
}

/// Where one call stands at the door.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExitState {
    /// It does not ask to leave, or there is no jail to leave.
    Nothing,
    /// The person already said «always» to this command here.
    Remembered,
    /// Somebody has to say yes. `rule` is what «always» would remember.
    Ask { reason: String, rule: ExitRule },
}

/// The reason a call gives for leaving, or `None` when it does not ask.
pub fn requested(args: &serde_json::Value) -> Option<String> {
    match args.get(EXIT_ARG)? {
        serde_json::Value::String(reason) => {
            let reason = reason.split_whitespace().collect::<Vec<_>>().join(" ");
            // A model that fills every field writes these for «no».
            let no = matches!(reason.to_ascii_lowercase().as_str(), "" | "false" | "no" | "none");
            (!no).then_some(reason)
        }
        serde_json::Value::Bool(true) => Some(String::new()),
        _ => None,
    }
}

/// The sentence of the card, for every screen that shows one.
pub fn card_note(reason: &str) -> String {
    let because = if reason.is_empty() {
        "no dice por qué / no reason given"
    } else {
        reason
    };
    format!(
        "Quiere salir de la jaula y ejecutarse con tus permisos / It wants to leave the jail and \
         run with your permissions: «{because}»"
    )
}

/// What the model reads when nobody can open the door.
pub const NOBODY_TO_ASK: &str = "Not run: leaving the jail needs a person's yes and there is \
     nobody to ask in this run. Do it another way inside the jail, or say in your report which \
     command has to run outside and why.";

/// What the model reads when a request reached the executor with no yes.
pub(crate) const RAN_INSIDE_NOTE: &str = "Note: nobody approved leaving the jail for this call, \
     so it ran inside.";

pub fn rules_path() -> PathBuf {
    crate::blazer_dir().join(RULES_FILE)
}

/// The remembered commands. A file that cannot be read remembers nothing: the
/// person is asked again, which is the safe way to be wrong.
pub fn load_rules(path: &Path) -> Vec<ExitRule> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

/// Add one command to the file.
pub fn remember(path: &Path, rule: &ExitRule) -> anyhow::Result<()> {
    let mut rules: Vec<ExitRule> = match std::fs::read_to_string(path) {
        // A file somebody broke by hand is theirs to fix, not ours to replace.
        Ok(text) => serde_json::from_str(&text)
            .map_err(|error| anyhow::anyhow!("{} no se entiende: {error}", path.display()))?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(error) => return Err(error.into()),
    };
    if rules.contains(rule) {
        return Ok(());
    }
    rules.push(rule.clone());
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let temp = path.with_extension("json.tmp");
    std::fs::write(&temp, serde_json::to_string_pretty(&rules)?)?;
    std::fs::rename(&temp, path)?;
    Ok(())
}

/// Whether one of `rules` covers this command.
pub fn covered(rules: &[ExitRule], command: &str, cwd: &Path, project: &Path) -> bool {
    let named = program_and_subcommand(command, cwd);
    rules
        .iter()
        .filter(|rule| rule.project == project)
        .any(|rule| {
            if rule.prefix {
                named.as_deref() == Some(rule.command.as_str())
            } else {
                rule.command == command.trim() && rule.cwd.as_deref() == Some(cwd)
            }
        })
}

/// The repository a folder belongs to, the main one when it is a worktree, so a
/// yes given in one worktree counts in the next. The folder itself without git.
///
/// A worktree says who it belongs to in a file the agent can write, so it only
/// counts when that repository names the worktree back.
pub fn project_of(workspace: &Path) -> PathBuf {
    let workspace = canonical(workspace);
    for dir in workspace.ancestors() {
        let dot_git = dir.join(".git");
        if dot_git.is_dir() {
            return dir.to_path_buf();
        }
        if dot_git.is_file() {
            return main_repository(dir, &dot_git).unwrap_or_else(|| dir.to_path_buf());
        }
    }
    workspace
}

fn main_repository(worktree: &Path, dot_git: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(dot_git).ok()?;
    let entry = canonical(&worktree.join(text.trim().strip_prefix("gitdir:")?.trim()));
    let back = std::fs::read_to_string(entry.join("gitdir")).ok()?;
    if canonical(Path::new(back.trim())) != canonical(dot_git) {
        return None;
    }
    // `<main>/.git/worktrees/<name>`
    let git_dir = entry.parent()?.parent()?;
    (git_dir.file_name()? == ".git").then(|| git_dir.parent().map(Path::to_path_buf))?
}

fn canonical(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Programs whose subcommand says nothing about what will run, or whose name
/// alone is not a promise anybody should make for good.
const EXACT_ONLY: &[&str] = &[
    "ash", "awk", "bash", "bun", "bunx", "chmod", "chown", "cp", "csh", "dash", "dd", "deno",
    "docker", "doas", "env", "eval", "exec", "find", "fish", "gh", "git", "kill", "killall", "ksh",
    "ln", "lua", "mv", "nice", "node", "nohup", "npm", "npx", "perl", "php", "pkexec", "pkill",
    "pnpm", "podman", "python", "rm", "rsync", "ruby", "scp", "sed", "service", "setsid", "sh",
    "source", "ssh", "su", "sudo", "systemctl", "systemd-run", "tee", "time", "timeout", "uvx",
    "xargs", "yarn", "zsh",
];

/// `program subcommand` of a line that is one plain command, with a program
/// given by path spelled whole: `../cargo-safe.sh` from another folder is
/// another program.
fn program_and_subcommand(command: &str, cwd: &Path) -> Option<String> {
    let stages = plain_stages(command)?;
    let (first, filters) = stages.split_first()?;
    if !filters.iter().all(|stage| is_a_filter(stage)) {
        return None;
    }
    let program = first.first()?;
    let subcommand = first.get(1)?;
    let name = program.rsplit('/').next()?;
    // `python3.12` is `python`.
    let family = name.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.');
    if program.contains('=') || EXACT_ONLY.contains(&name) || EXACT_ONLY.contains(&family) {
        return None;
    }
    let is_a_word = subcommand.starts_with(|c: char| c.is_ascii_alphanumeric())
        && subcommand
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'));
    if !is_a_word {
        return None;
    }
    let program = if program.contains('/') {
        normalized(&cwd.join(program)).display().to_string()
    } else {
        program.clone()
    };
    Some(format!("{program} {subcommand}"))
}

/// The path without `.` or `..`, following the links that exist.
fn normalized(path: &Path) -> PathBuf {
    if let Ok(real) = std::fs::canonicalize(path) {
        return real;
    }
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

/// `… | tail -20`: trimming the output is how a build is always run, and it
/// must not turn a remembered command into a new one. Only programs that read
/// their input and print, and nothing that names a file somewhere else.
fn is_a_filter(stage: &[String]) -> bool {
    let Some((program, args)) = stage.split_first() else {
        return false;
    };
    matches!(program.as_str(), "tail" | "head" | "grep" | "wc")
        && args.iter().all(|arg| !arg.contains('/') && !arg.contains(".."))
}

/// The pipeline of a line made of plain words, or `None` when it has anything
/// a shell would act on: a second command, a redirection, an expansion.
fn plain_stages(command: &str) -> Option<Vec<Vec<String>>> {
    let mut stages: Vec<Vec<String>> = vec![Vec::new()];
    let mut word: Option<String> = None;
    let mut rest = command.trim();
    while let Some(c) = rest.chars().next() {
        if word.is_none() {
            if let Some(after) = rest.strip_prefix("2>&1") {
                if after.is_empty() || after.starts_with([' ', '|']) {
                    rest = after;
                    continue;
                }
            }
        }
        rest = &rest[c.len_utf8()..];
        match c {
            ' ' | '\t' => {
                if let Some(done) = word.take() {
                    stages.last_mut()?.push(done);
                }
            }
            '|' => {
                if let Some(done) = word.take() {
                    stages.last_mut()?.push(done);
                }
                // `||` and `|&` leave an empty stage or a refused character.
                if stages.last()?.is_empty() {
                    return None;
                }
                stages.push(Vec::new());
            }
            '\'' | '"' => {
                let end = rest.find(c)?;
                let quoted = &rest[..end];
                if c == '"' && quoted.contains(['$', '`', '\\']) {
                    return None;
                }
                word.get_or_insert_with(String::new).push_str(quoted);
                rest = &rest[end + 1..];
            }
            ';' | '&' | '<' | '>' | '$' | '`' | '(' | ')' | '{' | '}' | '[' | ']' | '*' | '?'
            | '~' | '#' | '!' | '\\' | '\n' | '\r' => return None,
            other => word.get_or_insert_with(String::new).push(other),
        }
    }
    if let Some(done) = word.take() {
        stages.last_mut()?.push(done);
    }
    (!stages.last()?.is_empty()).then_some(stages)
}

impl ToolExecutor {
    /// Where a call stands at the door, read before any card is shown.
    pub(crate) fn jail_exit_state(
        &self,
        tool: &blazer_common::tools::ToolType,
        args: &serde_json::Value,
    ) -> ExitState {
        if *tool != blazer_common::tools::ToolType::Bash || self.runs_in_the_server_jail() {
            return ExitState::Nothing;
        }
        let Some(reason) = requested(args) else {
            return ExitState::Nothing;
        };
        let command = args.get("command").and_then(|v| v.as_str()).unwrap_or("");
        let workspace = self
            .workspace_dir
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let Some(workspace) = workspace else {
            return ExitState::Nothing;
        };
        let cwd = args
            .get("cwd")
            .and_then(|v| v.as_str())
            .map(|dir| workspace.join(dir))
            .unwrap_or_else(|| workspace.clone());
        let Some(jail) = self
            .call_plan(Some(&cwd), Some(&workspace), Some(command))
            .jail
        else {
            return ExitState::Nothing;
        };
        let project = project_of(&workspace);
        let path = rules_path();
        // A list the jail can write is no list at all: working on `~/.blazer`
        // itself, or with it opened by hand, every exit asks.
        let writable = std::iter::once(&jail.workspace)
            .chain(jail.extra_rw.iter())
            .any(|dir| normalized(&path).starts_with(normalized(dir)));
        if !writable && covered(&load_rules(&path), command, &cwd, &project) {
            return ExitState::Remembered;
        }
        ExitState::Ask {
            reason,
            rule: ExitRule::for_command(command, &cwd, &project),
        }
    }

    /// Hand over the pass: the next `bash` with exactly this command leaves the
    /// jail. Called by the agent loop once a person said yes, never by a tool.
    pub(crate) fn grant_jail_exit(&self, command: &str) {
        *self.jail_exit.lock().unwrap_or_else(|e| e.into_inner()) = Some(command.to_string());
    }

    /// Spend the pass. Whatever command comes next, it is gone.
    pub(crate) fn take_jail_exit(&self, command: &str) -> bool {
        self.jail_exit
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
            .is_some_and(|granted| granted == command)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(command: &str) -> ExitRule {
        ExitRule::for_command(command, Path::new("/p/app"), Path::new("/p/app"))
    }

    #[test]
    fn a_plain_command_is_remembered_by_program_and_subcommand() {
        assert_eq!(rule("../safe.sh test -p x filtro").label(), "/p/safe.sh test …");
        assert_eq!(rule("cargo build --release 2>&1 | tail -20").label(), "cargo build …");
        assert_eq!(rule("just check | grep -E 'a|b' | wc -l").label(), "just check …");
    }

    #[test]
    fn what_can_run_anything_is_remembered_word_for_word() {
        for command in [
            "bash build.sh",
            "python3.12 tool",
            "sudo reboot now",
            "git push origin",
            "systemctl restart x",
            "rm fichero",
            "FOO=1 cargo test",
            "cargo test && rm x",
            "cargo test; ls",
            "cargo test > fuera",
            "cargo test $(ls)",
            "cargo test \"$X\"",
            "cargo test || ls",
            "cargo test | sh",
            "cargo test | cat /home/x/.ssh/id",
            "cargo test | grep x ../../secreto",
            "cargo test\nls",
            "make",
            "ls -la",
        ] {
            let rule = rule(command);
            assert!(!rule.prefix, "{command}: {rule:?}");
            assert_eq!(rule.command, command);
        }
    }

    #[test]
    fn a_remembered_command_covers_other_arguments_and_nothing_else() {
        let app = Path::new("/p/app");
        let rules = vec![rule("../safe.sh test -p x")];
        let ok = |command: &str, cwd: &str| covered(&rules, command, Path::new(cwd), app);
        assert!(ok("../safe.sh test -p otro 2>&1 | tail -5", "/p/app"));
        assert!(!ok("../safe.sh build", "/p/app"), "another subcommand");
        assert!(!ok("../safe.sh test && rm -rf x", "/p/app"), "a second command");
        // The same text from a folder the agent made is another program.
        assert!(!ok("../safe.sh test", "/p/app/trampa/dentro"));
        assert!(
            !covered(&rules, "../safe.sh test", app, Path::new("/p/otro")),
            "another project"
        );

        let exact = vec![rule("bash build.sh")];
        assert!(covered(&exact, "bash build.sh", app, app));
        assert!(!covered(&exact, "bash build.sh x", app, app));
        assert!(!covered(&exact, "bash build.sh", Path::new("/p/app/sub"), app));
    }

    #[test]
    fn a_reason_asks_and_an_empty_field_does_not() {
        let ask = |value: serde_json::Value| requested(&serde_json::json!({ "outside_jail": value }));
        assert_eq!(ask("needs\nsystemd".into()).as_deref(), Some("needs systemd"));
        assert_eq!(ask(true.into()).as_deref(), Some(""));
        for nothing in [
            serde_json::json!(""),
            serde_json::json!("false"),
            serde_json::json!(false),
            serde_json::Value::Null,
        ] {
            assert_eq!(ask(nothing.clone()), None, "{nothing}");
        }
        assert_eq!(requested(&serde_json::json!({ "command": "ls" })), None);
    }

    #[test]
    fn remembering_keeps_what_was_there_and_never_replaces_a_broken_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub/outside-jail.json");
        let (one, two) = (rule("cargo test"), rule("cargo build"));
        remember(&path, &one).unwrap();
        remember(&path, &two).unwrap();
        remember(&path, &one).unwrap();
        assert_eq!(load_rules(&path), vec![one.clone(), two]);

        std::fs::write(&path, "[ roto").unwrap();
        assert!(load_rules(&path).is_empty());
        assert!(remember(&path, &one).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "[ roto");
    }

    /// An agent that could write the list would be giving itself the yes.
    #[test]
    fn the_file_tools_refuse_the_persons_list() {
        use crate::tools::guardrails::{hard_block_reason, GuardContext};
        use blazer_common::tools::ToolType;
        let home = crate::test_support::blazer_home_guard();
        let list = home.path().join(RULES_FILE);
        let ctx = GuardContext::for_workspace(Some(home.path()));
        let blocked = |tool: ToolType, args: serde_json::Value| {
            hard_block_reason(&tool, &args, &ctx).is_some()
        };
        let path = list.display().to_string();
        assert!(blocked(ToolType::WriteFile, serde_json::json!({ "path": path, "content": "[]" })));
        assert!(blocked(
            ToolType::EditFile,
            serde_json::json!({ "path": path, "old_string": "a", "new_string": "b" })
        ));
        assert!(blocked(ToolType::CopyFile, serde_json::json!({ "from": "x", "to": path })));
        assert!(blocked(ToolType::Bash, serde_json::json!({ "command": format!("echo x > {path}") })));
        let other = home.path().join("notas.json").display().to_string();
        assert!(!blocked(ToolType::WriteFile, serde_json::json!({ "path": other, "content": "" })));
    }

    /// The argument alone opens nothing: only the pass the loop hands over
    /// does, for that command, once.
    #[test]
    fn the_pass_is_for_one_command_once() {
        let executor = ToolExecutor::new();
        assert!(!executor.take_jail_exit("cargo test"));
        executor.grant_jail_exit("cargo test");
        assert!(!executor.take_jail_exit("cargo build"), "another command");
        assert!(!executor.take_jail_exit("cargo test"), "and the pass is spent");
        executor.grant_jail_exit("cargo test");
        assert!(executor.take_jail_exit("cargo test"));
        assert!(!executor.take_jail_exit("cargo test"));
    }

    #[test]
    fn a_worktree_is_its_repository_only_when_the_repository_agrees() {
        let dir = tempfile::tempdir().unwrap();
        let root = canonical(dir.path());
        let (main, tree, liar) = (root.join("main"), root.join("tree"), root.join("liar"));
        let entry = main.join(".git/worktrees/tree");
        std::fs::create_dir_all(&entry).unwrap();
        std::fs::create_dir_all(tree.join("sub")).unwrap();
        std::fs::create_dir_all(&liar).unwrap();
        let points = format!("gitdir: {}\n", entry.display());
        std::fs::write(tree.join(".git"), &points).unwrap();
        std::fs::write(liar.join(".git"), &points).unwrap();
        std::fs::write(entry.join("gitdir"), tree.join(".git").display().to_string()).unwrap();

        assert_eq!(project_of(&main), main);
        assert_eq!(project_of(&tree), main);
        assert_eq!(project_of(&tree.join("sub")), main);
        assert_eq!(project_of(&liar), liar, "it only says so itself");
    }
}
