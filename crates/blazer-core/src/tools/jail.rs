//! P5 (lotes 105 and 105c): the jail `auto` runs its commands in.
//!
//! In every other mode the permission table decides what runs, and it is the
//! table that protects the person. `auto` is the mode where the reviewer
//! answers High actions and the person hardly ever sees a question, so on Linux
//! `bash` and `supershell_spawn` are wrapped in the same bubblewrap jail the
//! runner already uses (`blazer_common::sandbox`): the person's home read-only,
//! the agent's folder read-write, a `/tmp` of its own, the keys not there at all,
//! and the network open because auto installs dependencies.
//!
//! `yolo` has no jail: it is "everything approved, nothing asked", the meaning
//! it has in Codex, Claude Code, Vibe, Qwen and Gemini, and the only row that
//! still refuses anything is the forbidden one (decision of 06-12).
//!
//! The one exception inside the home is the toolchain caches
//! (`blazer_common::sandbox::agent_jail_caches`, lote 105b): `cargo`,
//! `bun`, `npm`, `pip`, `go` and `uv` write there on their own, and without
//! them `auto` cannot add a dependency. They are data a tool rebuilds, not the
//! person's work, so they are mounted read-write and nothing else is.
//!
//! A command that talks with a remote (`git push`, `git fetch`, `gh …`) runs
//! outside the jail and in the person's own session, keyring and all, because
//! the token lives in their desktop keyring and a jailed `gh` cannot reach it
//! (lote 105c, task `git-remoto`). It goes through the reviewer like any other
//! High action, so `auto` still sees it.
//!
//! macOS and Windows have no bwrap. `auto` keeps working there, unjailed, and
//! the TUI says so once per session and in `/status`: the difference between
//! "the reviewer is deciding" and "nothing is containing" has to be visible.

use std::path::Path;

use blazer_common::sandbox::AgentJail;

use crate::PermissionMode;

/// What the model reads when a remote order had to stay inside the jail.
///
/// Model-facing, one sentence and one example, like `bash::file_read_nudge`: a
/// note in the result is the one place the agent will look. It says what
/// happened, why the line could not go out, and what to do — the agent is the
/// one who can split the line, the jail cannot.
pub const MIXED_REMOTE_NOTE: &str = "Note: that line mixes an order that talks with a remote (`git push`, `git pull`, `git fetch`, `git clone <url>`, `gh …`) with something else, so the whole line ran inside the jail, where there are no credentials: the remote order failed. A line that mixes them cannot go out — a wrapper would hide the rest. Run the remote order alone, in a call of its own (`git push origin main`), and it runs outside the jail with the person's credentials; run the rest apart.";

/// Whether a command can be contained on this machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JailStatus {
    /// `bwrap` answers and a jail comes up.
    Ready,
    /// No `bwrap` on PATH (also the answer on macOS and Windows).
    Missing,
    /// `bwrap` is installed and a jail does not come up: a container without
    /// user namespaces, a seccomp profile that forbids it, a broken install.
    CannotStart(String),
    /// The person turned it off with `BLAZER_AUTO_JAIL=off`. Their choice, so
    /// it is not a warning.
    Disabled,
}

/// What the person has to be told, when the jail does not run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JailProblem {
    Missing,
    CannotStart,
}

/// The machine a process runs on, as far as a jail goes.
///
/// An enum rather than a `cfg!` read at the call site: a test asks for a
/// platform, it does not have to run on one, and the screens of both surfaces
/// (the TUI's `/status` and the web's) have to be able to say "this platform
/// has no jail" without compiling for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    /// The only platform with a jail, and the only one where a missing `bwrap`
    /// is news the person can act on.
    Linux,
    MacOs,
    /// Windows: no jail, and no plan near (decision 12: after v1).
    Windows,
}

impl Platform {
    /// The platform this process is running on.
    pub fn here() -> Self {
        if cfg!(windows) {
            Platform::Windows
        } else if cfg!(target_os = "macos") {
            Platform::MacOs
        } else {
            Platform::Linux
        }
    }

    /// How a sentence names it.
    pub fn name(self) -> &'static str {
        match self {
            Platform::Linux => "Linux",
            Platform::MacOs => "macOS",
            Platform::Windows => "Windows",
        }
    }

    /// The name `std::env::consts::OS` gives it, for the wire payloads that
    /// already publish `serverPlatform`.
    pub fn os(self) -> &'static str {
        match self {
            Platform::Linux => "linux",
            Platform::MacOs => "macos",
            Platform::Windows => "windows",
        }
    }

    /// Whether a jail can exist here at all. Where it cannot, the reason a
    /// command runs with the person's own rights is the platform, not a package
    /// that is missing.
    pub fn has_a_jail(self) -> bool {
        matches!(self, Platform::Linux)
    }
}

/// How a command is contained on this machine, as a screen says it.
///
/// The four answers are the four things a person can do about it: nothing (it
/// is in place), turn it on (they turned it off), install or fix `bwrap` (Linux
/// cannot contain a command), or nothing at all because this platform was never
/// going to have one. The last is its own state on purpose: `Missing` is a
/// package to install and `NoPlatform` is a platform that has none, and a
/// screen that says "no jail" for both sends somebody looking for something
/// that cannot help (lot 197, decision 12).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JailState {
    /// `bwrap` answers and a jail comes up.
    Active,
    /// The person turned it off with `BLAZER_AUTO_JAIL=off`.
    Off,
    /// Linux, and there is no working jail: a package to install or to fix.
    Unusable(JailProblem),
    /// The platform has no jail at all, whatever the probe says.
    NoPlatform(Platform),
}

/// [`JailState`] from the probe and the platform. Pure: the two are arguments,
/// so a test pins both and never depends on the machine it runs on.
pub fn state(status: &JailStatus, platform: Platform) -> JailState {
    if *status == JailStatus::Disabled {
        return JailState::Off;
    }
    if !platform.has_a_jail() {
        return JailState::NoPlatform(platform);
    }
    match status.problem() {
        None => JailState::Active,
        Some(problem) => JailState::Unusable(problem),
    }
}

impl JailStatus {
    /// The reason to say out loud, or `None` when the jail is in place.
    pub fn problem(&self) -> Option<JailProblem> {
        match self {
            Self::Ready | Self::Disabled => None,
            Self::Missing => Some(JailProblem::Missing),
            Self::CannotStart(_) => Some(JailProblem::CannotStart),
        }
    }
}

/// The probe, once per process: `bwrap --version` is not free and the answer
/// cannot change inside a session.
pub fn status() -> JailStatus {
    static PROBE: std::sync::OnceLock<JailStatus> = std::sync::OnceLock::new();
    PROBE.get_or_init(probe).clone()
}

/// The answer from the environment and the machine, without the cache.
///
/// `BLAZER_AUTO_JAIL` pins it: `off` (or `0`/`false`) turns the jail off for
/// someone who does not want it; anything else probes. There is no `on`,
/// because "on" cannot invent a working bwrap: a machine where the jail cannot
/// start runs unjailed and says so.
pub fn probe() -> JailStatus {
    if switch_says_off(std::env::var("BLAZER_AUTO_JAIL").ok().as_deref()) {
        return JailStatus::Disabled;
    }
    if !cfg!(target_os = "linux") {
        return JailStatus::Missing;
    }
    if !blazer_common::sandbox::bubblewrap_supported() {
        return JailStatus::Missing;
    }
    // Installed is not the same as working: inside a container without user
    // namespaces `bwrap --version` answers and every jail dies at start. A real
    // (tiny) jail is the only honest probe.
    let shell = if Path::new("/bin/bash").exists() {
        "/bin/bash"
    } else {
        "/usr/bin/bash"
    };
    match std::process::Command::new("bwrap")
        .args(probe_jail_argv(shell))
        .output()
    {
        Ok(output) if output.status.success() => JailStatus::Ready,
        Ok(output) => {
            let detail = String::from_utf8_lossy(&output.stderr).trim().to_string();
            JailStatus::CannotStart(if detail.is_empty() {
                format!("bwrap exited with {}", output.status)
            } else {
                detail
            })
        }
        Err(error) => JailStatus::CannotStart(error.to_string()),
    }
}

/// The argv of the probe jail.
///
/// Deliberately WITHOUT `--unshare-pid` (lote 264): the PID namespace is
/// best-effort — `blazer_common::sandbox::pid_namespace_supported` decides
/// once per process whether the preamble asks for it — so a machine that
/// refuses it (a container where a fresh /proc cannot be mounted) still gets
/// a working jail and must answer `Ready` here, not `CannotStart`. Marking
/// that machine broken would run `auto` with no cage at all, which is worse
/// than a cage that shares the process view.
fn probe_jail_argv(shell: &str) -> Vec<String> {
    [
        "--die-with-parent",
        "--unshare-user-try",
        "--unshare-ipc",
        "--unshare-uts",
        "--unshare-cgroup-try",
        "--ro-bind",
        "/",
        "/",
        "--dev",
        "/dev",
        "--proc",
        "/proc",
        "--",
        shell,
        "-c",
        "true",
    ]
    .iter()
    .map(|arg| arg.to_string())
    .collect()
}

/// The one reading of `BLAZER_AUTO_JAIL`: off, `0` or `false` — anything else
/// (and nothing at all) leaves the probe in charge.
fn switch_says_off(raw: Option<&str>) -> bool {
    matches!(
        raw.map(str::trim),
        Some(value)
            if value.eq_ignore_ascii_case("off")
                || value == "0"
                || value.eq_ignore_ascii_case("false")
    )
}

/// What to mount, or `None` when this call must run as outside.
///
/// Pure on purpose: the mode, the probe's answer and the platform are
/// arguments, so a test pins all three and never depends on the machine it
/// happens to run on.
pub fn plan(
    mode: &PermissionMode,
    status: &JailStatus,
    linux: bool,
    workspace: Option<&Path>,
    cwd: Option<&Path>,
    home: Option<&Path>,
) -> Option<AgentJail> {
    if !linux || *mode != PermissionMode::BypassPermissions || *status != JailStatus::Ready {
        return None;
    }
    let workspace = workspace.filter(|dir| dir.is_dir())?;
    // The home is not required to exist (lote 132). When it is gone — another
    // test's temporary one, a folder on a disk that went away — the jail still
    // comes up with no home mounted: dropping the cage instead would run the
    // command in `auto` with nothing containing it, silently. Only a machine
    // with no `HOME` at all gets no jail here. The folder the command works in
    // is the one the jail cannot do without, and the builder says so in a
    // sentence when it is missing.
    let home = home?;
    // The folder the call asked to start in is writable too when it is not
    // inside the working folder: `bash` takes a `cwd`, and a build that has to
    // run in another checkout is a real thing. Nothing else is.
    let mut extra_rw = Vec::new();
    let start = cwd.unwrap_or(workspace);
    if !start.starts_with(workspace) && start.is_dir() {
        extra_rw.push(start.to_path_buf());
    }
    Some(AgentJail {
        home: home.to_path_buf(),
        workspace: workspace.to_path_buf(),
        hidden: crate::tools::guardrails::unmounted_in_jail(home),
        extra_rw,
        // The person's list is not `plan`'s to know: the executor stamps it on
        // the jail it gets back, so the list can change while a turn runs.
        pass_env: Vec::new(),
    })
}

/// Give an `auto` jail the places the person opened read-write (lote 226).
///
/// Only what is there is mounted — a lock whose folder is gone is a sentence
/// from the command, not from bwrap — and nothing the jail keeps hidden is
/// ever added, even if a hand-edited config names it. Deduplicated, because a
/// path may be both a call's own `cwd` and the person's list.
pub fn with_the_writable_paths(
    mut jail: AgentJail,
    paths: &[std::path::PathBuf],
) -> AgentJail {
    let hidden = crate::tools::guardrails::unmounted_in_jail(&jail.home);
    for path in paths {
        if !path.exists() {
            continue;
        }
        if hidden
            .iter()
            .any(|key| path == key || path.starts_with(key))
        {
            continue;
        }
        if !jail.extra_rw.contains(path) {
            jail.extra_rw.push(path.clone());
        }
    }
    jail
}

/// What one call of `bash` gets: where it runs, and whether the model has to be
/// told something about it.
#[derive(Debug, Clone)]
pub struct CallPlan {
    /// The jail to run in, or `None` to run as outside.
    pub jail: Option<AgentJail>,
    /// The line mixes an order that talks with a remote with something else, so
    /// it ran inside the jail and the remote part failed. The result carries
    /// [`MIXED_REMOTE_NOTE`], because only the agent can split the line.
    pub mixed_remote: bool,
}

impl CallPlan {
    fn outside() -> Self {
        Self {
            jail: None,
            mixed_remote: false,
        }
    }
}

/// [`plan`] for one command line (lote 105c, task `git-remoto`).
///
/// Inside the jail there is no keyring, and the person's token lives in the
/// desktop one. So in `auto`, a line that is **one** order to a remote — `git
/// push`, `git pull`, `git fetch`, `git ls-remote`, a `clone` of a remote, any
/// `gh` — runs as outside, in their session, and goes through the reviewer like
/// any other High action (`bash_classifier` gives it that level with the same
/// rule). A line that mixes it with anything else stays inside the jail: what
/// follows the first segment is what a wrapper hides, and the note tells the
/// agent to run the order alone.
pub fn plan_command(
    mode: &PermissionMode,
    status: &JailStatus,
    linux: bool,
    workspace: Option<&Path>,
    cwd: Option<&Path>,
    home: Option<&Path>,
    command: &str,
) -> CallPlan {
    let Some(jail) = plan(mode, status, linux, workspace, cwd, home) else {
        return CallPlan::outside();
    };
    match crate::tools::bash_classifier::remote_talk(command) {
        crate::tools::bash_classifier::RemoteTalk::Alone => CallPlan::outside(),
        crate::tools::bash_classifier::RemoteTalk::Mixed => CallPlan {
            jail: Some(jail),
            mixed_remote: true,
        },
        crate::tools::bash_classifier::RemoteTalk::None => CallPlan {
            jail: Some(jail),
            mixed_remote: false,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    /// A home with the two things the jail must tell apart: a readable
    /// toolchain and a key folder, plus the credential store `guardrails`
    /// already protects.
    fn fixture() -> (tempfile::TempDir, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        std::fs::create_dir_all(home.join(".cargo")).unwrap();
        std::fs::create_dir_all(home.join(".ssh")).unwrap();
        std::fs::write(home.join(".ssh/id_rsa"), b"PRIVATE").unwrap();
        std::fs::create_dir_all(home.join(".blazer")).unwrap();
        std::fs::write(home.join(".blazer/auth.json"), b"{}").unwrap();
        // The agent's folder lives inside the home on purpose: that is the
        // usual layout, and it is the one where the jail has to put a writable
        // mount on top of a read-only one.
        std::fs::create_dir_all(home.join("proyecto")).unwrap();
        (tmp, home)
    }

    /// `plan` with the workspace inside the fixture home.
    fn plan_in(home: &Path, mode: PermissionMode, status: JailStatus) -> Option<AgentJail> {
        let workspace = home.join("proyecto");
        plan(&mode, &status, true, Some(&workspace), None, Some(home))
    }

    #[test]
    fn auto_on_linux_with_a_working_bwrap_gets_the_jail() {
        let (_tmp, home) = fixture();
        let jail = plan_in(&home, PermissionMode::BypassPermissions, JailStatus::Ready)
            .expect("auto on Linux with a working bwrap must be jailed");
        assert_eq!(jail.home, home);
        assert_eq!(jail.workspace, home.join("proyecto"));
        assert!(
            jail.hidden.iter().any(|p| p.ends_with(".ssh")),
            "the keys must be left out: {:?}",
            jail.hidden
        );
        assert!(
            jail.hidden.iter().any(|p| p.ends_with("auth.json")),
            "the credential store must be left out: {:?}",
            jail.hidden
        );
    }

    /// `yolo` is the one to read twice: it approves everything and has no jail,
    /// the meaning it has in Codex, Claude Code, Vibe, Qwen and Gemini (decision
    /// of 06-12). A mode change that hands the jail back to it fails here.
    #[test]
    fn every_other_mode_runs_as_outside_because_the_table_decides_there() {
        let (_tmp, home) = fixture();
        for mode in [
            PermissionMode::Ask,
            PermissionMode::AcceptEdits,
            PermissionMode::Yolo,
            PermissionMode::Plan,
            PermissionMode::Default,
            PermissionMode::Swarm,
        ] {
            assert!(
                plan_in(&home, mode.clone(), JailStatus::Ready).is_none(),
                "{mode:?} must not be jailed: the permission table decides there, and YOLO is \
                 \"everything approved\" with no cage"
            );
        }
    }

    #[test]
    fn without_a_working_bwrap_auto_runs_as_outside() {
        let (_tmp, home) = fixture();
        for status in [
            JailStatus::Missing,
            JailStatus::CannotStart("bwrap: No permissions to create new namespace".into()),
            JailStatus::Disabled,
        ] {
            assert!(
                plan_in(&home, PermissionMode::BypassPermissions, status.clone()).is_none(),
                "there is no jail to run in with {status:?}"
            );
            assert!(
                status.problem().is_some() || status == JailStatus::Disabled,
                "a missing jail has to be sayable: {status:?}"
            );
        }
        assert_eq!(JailStatus::Missing.problem(), Some(JailProblem::Missing));
        assert_eq!(
            JailStatus::CannotStart("x".into()).problem(),
            Some(JailProblem::CannotStart)
        );
        assert_eq!(JailStatus::Ready.problem(), None);
        assert_eq!(
            JailStatus::Disabled.problem(),
            None,
            "turning it off on purpose is not a warning"
        );
    }

    #[test]
    fn macos_and_windows_never_get_a_jail() {
        let (_tmp, home) = fixture();
        assert!(plan(
            &PermissionMode::BypassPermissions,
            &JailStatus::Ready,
            false,
            Some(&home.join("proyecto")),
            None,
            Some(&home)
        )
        .is_none());
    }

    /// The screens say what is true here, and a platform that never had a jail
    /// is not a machine missing a package: those are two different answers and
    /// two different sentences (lote 197, decision 12).
    #[test]
    fn a_platform_without_a_jail_is_its_own_state() {
        assert_eq!(
            state(&JailStatus::Missing, Platform::Linux),
            JailState::Unusable(JailProblem::Missing),
            "on Linux a missing bwrap is a package to install"
        );
        assert_eq!(
            state(&JailStatus::CannotStart("no namespaces".into()), Platform::Linux),
            JailState::Unusable(JailProblem::CannotStart)
        );
        assert_eq!(state(&JailStatus::Ready, Platform::Linux), JailState::Active);
        assert_eq!(
            state(&JailStatus::Missing, Platform::Windows),
            JailState::NoPlatform(Platform::Windows),
            "Windows has no jail to miss"
        );
        assert_eq!(
            state(&JailStatus::Ready, Platform::MacOs),
            JailState::NoPlatform(Platform::MacOs),
            "a probe cannot invent a jail the platform does not have"
        );
    }

    /// The person's own switch outranks every other reason, on every platform:
    /// what they turned off is not the platform's fault and not a bad install.
    #[test]
    fn a_jail_turned_off_by_hand_is_said_the_same_everywhere() {
        for platform in [Platform::Linux, Platform::MacOs, Platform::Windows] {
            assert_eq!(state(&JailStatus::Disabled, platform), JailState::Off);
        }
    }

    /// `here()` is what a real build reads: it must answer the platform this
    /// test was compiled for, and only Linux has a jail to offer.
    #[test]
    fn this_platform_answers_for_itself() {
        let here = Platform::here();
        assert_eq!(here.has_a_jail(), cfg!(target_os = "linux"));
        if cfg!(windows) {
            assert_eq!(here, Platform::Windows);
            assert_eq!(here.name(), "Windows");
        } else if cfg!(target_os = "macos") {
            assert_eq!(here, Platform::MacOs);
            assert_eq!(here.name(), "macOS");
        } else {
            assert_eq!(here, Platform::Linux);
            assert_eq!(here.name(), "Linux");
        }
    }

    #[test]
    fn a_cwd_outside_the_folder_is_the_only_extra_write() {
        let (_tmp, home) = fixture();
        let elsewhere = home.join("otro-sitio");
        std::fs::create_dir_all(&elsewhere).unwrap();
        let jail = plan(
            &PermissionMode::BypassPermissions,
            &JailStatus::Ready,
            true,
            Some(&home.join("proyecto")),
            Some(&elsewhere),
            Some(&home),
        )
        .expect("auto is jailed");
        assert_eq!(
            jail.extra_rw,
            vec![elsewhere],
            "the folder the call asked to start in is writable, and nothing more"
        );

        // Inside the folder it is already writable: no extra bind is needed.
        let inside = home.join("proyecto/src");
        std::fs::create_dir_all(&inside).unwrap();
        let jail = plan(
            &PermissionMode::BypassPermissions,
            &JailStatus::Ready,
            true,
            Some(&home.join("proyecto")),
            Some(&inside),
            Some(&home),
        )
        .expect("auto is jailed");
        assert!(
            jail.extra_rw.is_empty(),
            "a cwd inside the folder adds no bind: {:?}",
            jail.extra_rw
        );
    }

    #[test]
    fn the_switch_off_is_read_but_never_invented() {
        assert!(!switch_says_off(None));
        assert!(!switch_says_off(Some("auto")));
        assert!(!switch_says_off(Some("")));
        assert!(switch_says_off(Some("off")));
        assert!(switch_says_off(Some("OFF")));
        assert!(switch_says_off(Some("0")));
        assert!(switch_says_off(Some("false")));
    }

    /// Decision of 13-12 (tanda A5, lote 105): the jail `auto` builds carries
    /// the person's list of variables (and the ones the agent asked for and
    /// was given), so a command inside finds them. The list lives on the
    /// executor, set at every turn and added to while the turn runs.
    #[test]
    fn the_jail_carries_the_env_list_the_executor_holds() {
        if skips_without_bwrap() {
            return;
        }
        let (_tmp, home) = fixture();
        let mut executor = ToolExecutor::new();
        executor.set_workspace_dir(Some(home.join("proyecto")));
        executor.set_permission_mode(PermissionMode::BypassPermissions);
        executor.set_jail_home(Some(home.to_path_buf()));
        executor.add_jail_pass_env("GH_TOKEN");
        executor.add_jail_pass_env("GH_TOKEN");
        executor.set_jail_pass_env(["MY_API_KEY".to_string()]);

        let jail = executor
            .call_plan(None, Some(&home.join("proyecto")), Some("ls"))
            .jail
            .expect("auto on Linux with a working bwrap is jailed");
        assert_eq!(
            jail.pass_env,
            vec!["MY_API_KEY".to_string()],
            "the list is the last one set, once per name"
        );

        // A grant that arrives while the turn runs joins the list the next
        // command reads.
        executor.add_jail_pass_env("GH_TOKEN");
        let jail = executor
            .call_plan(None, Some(&home.join("proyecto")), Some("ls"))
            .jail
            .expect("still jailed");
        assert_eq!(
            jail.pass_env,
            vec!["MY_API_KEY".to_string(), "GH_TOKEN".to_string()]
        );
    }

    // --- The jail through the tool the agent actually calls -------------- //

    use crate::tools::ToolExecutor;
    use crate::tools::ToolType;

    fn executor(mode: PermissionMode, home: &Path) -> ToolExecutor {
        let workspace = home.join("proyecto");
        std::fs::create_dir_all(&workspace).unwrap();
        let mut executor = ToolExecutor::new();
        executor.set_workspace_dir(Some(workspace));
        executor.set_permission_mode(mode);
        executor.set_jail_home(Some(home.to_path_buf()));
        executor
    }

    fn skips_without_bwrap() -> bool {
        if blazer_common::sandbox::bubblewrap_supported() {
            return false;
        }
        eprintln!(
            "skipped: no bwrap on this machine, so there is no jail to test. \
             Install bubblewrap to run this one."
        );
        true
    }

    /// The person's test, verbatim: in `auto` a command cannot leave a file
    /// outside the folder although it tries, and it can inside.
    #[tokio::test]
    async fn in_auto_a_command_cannot_write_outside_the_folder() {
        if skips_without_bwrap() {
            return;
        }
        let (_tmp, home) = fixture();
        let executor = executor(PermissionMode::BypassPermissions, &home);
        let outside = home.join("fuera.txt");
        let result = executor
            .execute(
                ToolType::Bash,
                serde_json::json!({
                    "command": format!(
                        "echo x > \"{}\" 2>/dev/null || echo NO_FUERA\ntouch dentro.txt && echo DENTRO",
                        outside.display()
                    )
                }),
            )
            .await
            .expect("bash runs");

        assert!(
            result.output.contains("NO_FUERA"),
            "the write outside the folder must fail: {}",
            result.output
        );
        assert!(
            !outside.exists(),
            "no file may appear outside the folder: {}",
            result.output
        );
        assert!(
            home.join("proyecto/dentro.txt").exists(),
            "a write inside the folder must work: {}",
            result.output
        );
    }

    /// The same command in every other mode goes where it always went: there
    /// is no jail there, because the permission table is what decides. `yolo`
    /// is in the list on purpose (105c): everything approved, no cage.
    #[tokio::test]
    async fn outside_auto_the_same_command_is_not_jailed() {
        for mode in [
            PermissionMode::Ask,
            PermissionMode::AcceptEdits,
            PermissionMode::Yolo,
            PermissionMode::Plan,
        ] {
            let (_tmp, home) = fixture();
            let executor = executor(mode.clone(), &home);
            let outside = home.join("fuera.txt");
            let result = executor
                .execute(
                    ToolType::Bash,
                    serde_json::json!({
                        "command": format!("echo x > \"{}\" && echo ESCRIBIO", outside.display())
                    }),
                )
                .await
                .expect("bash runs");
            assert!(
                result.output.contains("ESCRIBIO") && outside.exists(),
                "{mode:?} must run as outside, without bwrap: {}",
                result.output
            );
        }
    }

    /// Lote 105b: in `auto` the toolchain caches are writable — that is what
    /// `cargo` with a new dependency and `bun install` need — and the rest of
    /// the home still is not. Through the tool the agent actually calls, so the
    /// list has to reach the builder all the way from `plan`.
    #[tokio::test]
    async fn in_auto_the_caches_are_writable_and_the_home_is_not() {
        if skips_without_bwrap() {
            return;
        }
        let (_tmp, home) = fixture();
        std::fs::create_dir_all(home.join(".cargo/registry")).unwrap();
        std::fs::create_dir_all(home.join(".bun/install/cache")).unwrap();
        let executor = executor(PermissionMode::BypassPermissions, &home);
        let result = executor
            .execute(
                ToolType::Bash,
                serde_json::json!({
                    "command": "touch \"$HOME/.cargo/registry/probe\" && echo CARGO_CACHE\n\
                                touch \"$HOME/.bun/install/cache/probe\" && echo BUN_CACHE\n\
                                touch \"$HOME/fuera.txt\" 2>/dev/null || echo FUERA_FALLA"
                }),
            )
            .await
            .expect("bash runs");

        assert!(
            result.output.contains("CARGO_CACHE"),
            "~/.cargo/registry must be writable in auto: {}",
            result.output
        );
        assert!(
            result.output.contains("BUN_CACHE"),
            "~/.bun/install/cache must be writable in auto: {}",
            result.output
        );
        assert!(
            home.join(".cargo/registry/probe").exists()
                && home.join(".bun/install/cache/probe").exists(),
            "the caches must have been written for real: {}",
            result.output
        );
        assert!(
            result.output.contains("FUERA_FALLA") && !home.join("fuera.txt").exists(),
            "the rest of the home must stay read-only: {}",
            result.output
        );
    }

    // --- Lote 226: the places the person opens to the cage --------------- //

    /// A lock outside the project, the shape `cargo-safe` has: `~` is
    /// read-only in `auto`, so `flock` failed and nothing compiled. The list
    /// from `[sandbox] writable_paths` is mounted read-write — a file as well
    /// as a folder — and everything else stays shut.
    #[tokio::test]
    async fn in_auto_a_listed_lock_outside_the_project_is_writable() {
        if skips_without_bwrap() {
            return;
        }
        let (_tmp, home) = fixture();
        let lock = home.join("compartido/.cargo.lock");
        std::fs::create_dir_all(lock.parent().unwrap()).unwrap();
        std::fs::write(&lock, b"").unwrap();
        let mut executor = executor(PermissionMode::BypassPermissions, &home);
        executor.set_jail_writable_paths([lock.clone()]);
        let result = executor
            .execute(
                ToolType::Bash,
                serde_json::json!({
                    "command": format!(
                        "flock {} true && echo CANDADO\\n\\
                         touch {} && echo ESCRITO",
                        lock.display(),
                        lock.display()
                    )
                }),
            )
            .await
            .expect("bash runs");
        assert!(
            result.output.contains("CANDADO") && result.output.contains("ESCRITO"),
            "a listed lock must be writable inside the cage: {}",
            result.output
        );
    }

    /// Lote 226 — the executor's list reaches the jail it builds, and a key
    /// store a hand-edited config names still does not. Pure: no bwrap runs.
    #[test]
    fn the_persons_list_reaches_the_jail_and_a_key_never_does() {
        let (_tmp, home) = fixture();
        let lock = home.join("compartido/.cargo.lock");
        std::fs::create_dir_all(lock.parent().unwrap()).unwrap();
        std::fs::write(&lock, b"").unwrap();
        let jail = plan(
            &PermissionMode::BypassPermissions,
            &JailStatus::Ready,
            true,
            Some(&home.join("proyecto")),
            None,
            Some(&home),
        )
        .expect("auto is jailed");
        let jail = with_the_writable_paths(
            jail,
            &[
                lock.clone(),
                home.join(".ssh"),
                home.join("no-existe"),
            ],
        );
        assert_eq!(
            jail.extra_rw,
            vec![lock],
            "only what is there, and never a key store: {:?}",
            jail.extra_rw
        );
    }

    /// The rule on the list itself: never the home, never the root, never a
    /// key store or a key.
    #[test]
    fn a_jail_writable_path_is_never_the_home_the_root_or_a_key() {        use blazer_common::sandbox::valid_jail_writable_path as valid;
        assert_eq!(
            valid("/home/ana/proyectos/blazer/worktrees/.cargo.lock"),
            Some(std::path::PathBuf::from(
                "/home/ana/proyectos/blazer/worktrees/.cargo.lock"
            ))
        );
        for refused in [
            "~",
            "~/",
            "~/.cargo",
            "/",
            "relative/path",
            "/home/ana/../otro",
            "/home/ana/.ssh",
            "/home/ana/.ssh/id_rsa",
            "/home/ana/.gnupg/private-keys-v1.d",
            "/home/ana/.blazer/auth.json",
            "/home/ana/.password-store",
            "/home/ana/claves/id_ed25519",
            "/home/ana/certs/servidor.pem",
            "",
        ] {
            assert!(
                valid(refused).is_none(),
                "{refused:?} must not be opened to the jail"
            );
        }
    }

    // --- Task `ruta-que-ya-no-existe` (lote 132): what the jail does when a
    //     folder it mounts is gone by the time it runs ------------------- //

    /// A folder that is gone is a sentence, not `bwrap: Can't chdir to …`.
    ///
    /// A person's machine can lose the folder a call asked to start in — a
    /// temporary one, a disk that went away — and the command then has nowhere
    /// to start. Before this, bwrap's own text was the whole answer: no pid, no
    /// file, no hint, and `bash` looked like it had simply not started.
    #[tokio::test]
    async fn a_folder_that_is_gone_is_a_sentence_and_not_bwrap_text() {
        if skips_without_bwrap() {
            return;
        }
        let (_tmp, home) = fixture();
        let executor = executor(PermissionMode::BypassPermissions, &home);
        let gone = home.join("proyecto/desaparecida");
        std::fs::create_dir_all(&gone).unwrap();
        std::fs::remove_dir_all(&gone).unwrap();

        let error = executor
            .execute(
                ToolType::Bash,
                serde_json::json!({ "command": "echo HOLA", "cwd": gone }),
            )
            .await
            .expect_err("the jail has nowhere to start, so the command cannot run");
        let text = format!("{error:#}");
        assert!(
            text.contains("desaparecida"),
            "the sentence has to name the folder: {text}"
        );
        assert!(
            !text.contains("bwrap:"),
            "and never be bwrap's own text: {text}"
        );
    }

    /// The home is the other kind of mount: optional. When it is gone — a
    /// temporary home another test removed, a folder on a disk that went away —
    /// the command has to run **inside the jail** with no home mounted, because
    /// dropping the cage instead would be a silent hole in `auto`.
    ///
    /// The probe is a write outside the folder and outside the home: it lands
    /// only when there is no jail at all.
    #[tokio::test]
    async fn in_auto_a_home_that_is_gone_does_not_stop_the_command() {
        if skips_without_bwrap() {
            return;
        }
        let (tmp, home) = fixture();
        let mut executor = executor(PermissionMode::BypassPermissions, &home);
        let gone_home = tmp.path().join("un-home-que-ya-no-esta");
        std::fs::create_dir_all(&gone_home).unwrap();
        std::fs::remove_dir_all(&gone_home).unwrap();
        // The decision first, on its own: a home that is gone still gets a
        // jail, or the rest of this test would be measuring nothing.
        assert!(
            plan(
                &PermissionMode::BypassPermissions,
                &JailStatus::Ready,
                true,
                Some(&home.join("proyecto")),
                None,
                Some(&gone_home),
            )
            .is_some(),
            "a home that is gone must not take the jail with it"
        );
        executor.set_jail_home(Some(gone_home));
        // A folder of its own, outside the fixture and outside the jail's own
        // `/tmp`: a write there lands only when there is no jail at all. (The
        // fixture root is no good for this — bwrap recreates the parents of the
        // mounts it is given, and a file written there would be in the jail's
        // tmpfs, not on the disk.)
        let elsewhere = tempfile::tempdir().unwrap();
        let outside = elsewhere.path().join("fuera-de-la-jaula");
        let result = executor
            .execute(
                ToolType::Bash,
                serde_json::json!({
                    "command": format!(
                        "echo x > \"{}\" 2>/dev/null && echo ESCRIBIO_FUERA\n\
                         touch dentro.txt && echo DENTRO",
                        outside.display()
                    )
                }),
            )
            .await
            .expect("bash runs");

        assert!(
            !result.output.contains("ESCRIBIO_FUERA") && !outside.exists(),
            "a home that is gone must not take the jail with it: {}",
            result.output
        );
        assert!(
            home.join("proyecto/dentro.txt").exists(),
            "and a write inside the folder still has to work: {}",
            result.output
        );
    }

    // --- Task `git-remoto` (105c): what talks with a remote ---------------- //

    /// A workspace with one commit and a bare remote **outside** it. The remote
    /// is not mounted in the jail, so a push that arrives is a push that ran
    /// outside it: that is the evidence these tests read.
    fn repo_with_a_remote_outside(home: &Path) -> (std::path::PathBuf, std::path::PathBuf) {
        let workspace = home.join("proyecto");
        std::fs::create_dir_all(&workspace).unwrap();
        let remote = home.join("remoto.git");
        let git = |dir: &Path, args: &[&str]| {
            let out = std::process::Command::new("git")
                .args(args)
                .current_dir(dir)
                .env("GIT_AUTHOR_NAME", "t")
                .env("GIT_AUTHOR_EMAIL", "t@t")
                .env("GIT_COMMITTER_NAME", "t")
                .env("GIT_COMMITTER_EMAIL", "t@t")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_SYSTEM", "/dev/null")
                .output()
                .expect("git runs");
            assert!(
                out.status.success(),
                "git {args:?} failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        };
        git(home, &["init", "--bare", remote.to_str().unwrap()]);
        git(&workspace, &["init", "-q", "-b", "main"]);
        std::fs::write(workspace.join("a.txt"), "x").unwrap();
        git(&workspace, &["add", "a.txt"]);
        git(&workspace, &["commit", "-q", "-m", "uno"]);
        (workspace, remote)
    }

    /// Whether the bare remote has that ref: a push that arrived.
    fn remote_has(remote: &Path, reference: &str) -> bool {
        std::process::Command::new("git")
            .args(["rev-parse", "--verify", "--quiet", reference])
            .current_dir(remote)
            .output()
            .map(|out| out.status.success())
            .unwrap_or(false)
    }

    /// Task `git-remoto` (105c): in `auto`, an order that talks with a remote
    /// runs in the person's session, outside the jail, where their keyring and
    /// the remote are. The bare remote lives outside the agent's folder, so a
    /// push that arrives is the proof.
    #[tokio::test]
    async fn a_remote_order_in_auto_runs_outside_the_jail() {
        if skips_without_bwrap() {
            return;
        }
        let (_tmp, home) = fixture();
        let (_workspace, remote) = repo_with_a_remote_outside(&home);
        let executor = executor(PermissionMode::BypassPermissions, &home);
        let result = executor
            .execute(
                ToolType::Bash,
                serde_json::json!({
                    "command": format!(
                        "git push {} HEAD:refs/heads/desde-auto",
                        remote.display()
                    ),
                    "timeout_ms": 60_000,
                }),
            )
            .await
            .expect("bash runs");

        assert!(
            remote_has(&remote, "refs/heads/desde-auto"),
            "the push must arrive: it has to run outside the jail, where the remote is: {}",
            result.output
        );
    }

    /// The other half of the same decision: a line that mixes the remote order
    /// with anything else goes **inside** the jail — a compound line can hide
    /// anything after the first segment — and the result says so, because the
    /// agent is the one who can run the order alone.
    #[tokio::test]
    async fn a_line_that_mixes_a_remote_order_stays_in_the_jail() {
        if skips_without_bwrap() {
            return;
        }
        let (_tmp, home) = fixture();
        let (_workspace, remote) = repo_with_a_remote_outside(&home);
        let executor = executor(PermissionMode::BypassPermissions, &home);
        let result = executor
            .execute(
                ToolType::Bash,
                serde_json::json!({
                    "command": format!(
                        "git push {} HEAD:refs/heads/mezcla; echo FIN_DE_LA_LINEA",
                        remote.display()
                    ),
                    "timeout_ms": 60_000,
                }),
            )
            .await
            .expect("bash runs");

        assert!(
            result.output.contains("FIN_DE_LA_LINEA"),
            "the rest of the line runs: {}",
            result.output
        );
        assert!(
            !remote_has(&remote, "refs/heads/mezcla"),
            "inside the jail the remote is not there, so nothing arrives: {}",
            result.output
        );
        assert!(
            result.output.contains(MIXED_REMOTE_NOTE),
            "the result has to tell the agent to run the order alone: {}",
            result.output
        );
    }

    /// Task `colgarse` (105c): inside the jail a credential lookup has to fail
    /// fast with a sentence. It used to hang until the tool's budget ran out,
    /// because `gh`'s credential helper waits for a session bus that is not
    /// there (§11 of the 105 report).
    ///
    /// It mounts the person's real home on purpose: their `.gitconfig` and their
    /// helper chain are exactly what used to hang.
    #[tokio::test]
    async fn git_credentials_fail_fast_inside_the_jail() {
        if skips_without_bwrap() {
            return;
        }
        let Some(home) = blazer_common::env::home_dir() else {
            eprintln!("skipped: no home folder, so there is no git configuration to look up");
            return;
        };
        let tmp = tempfile::tempdir().unwrap();
        let workspace = tmp.path().join("proyecto");
        std::fs::create_dir_all(&workspace).unwrap();
        let mut executor = ToolExecutor::new();
        executor.set_workspace_dir(Some(workspace));
        executor.set_permission_mode(PermissionMode::BypassPermissions);
        executor.set_jail_home(Some(home));

        let started = std::time::Instant::now();
        let result = executor
            .execute(
                ToolType::Bash,
                serde_json::json!({
                    "command": "printf 'protocol=https\\nhost=github.com\\n\\n' \
                                 | git credential fill 2>&1 \
                                 | sed 's/^password=.*/password=REDACTED/'",
                    "timeout_ms": 20_000,
                }),
            )
            .await;
        let took = started.elapsed();
        let output = match result {
            Ok(result) => result.output,
            Err(error) => format!("{error}"),
        };

        assert!(
            took < std::time::Duration::from_secs(20),
            "a credential lookup must not eat the whole budget: took {took:?}"
        );
        assert!(
            !output.contains("timed out"),
            "it must fail, not hang: {output}"
        );
        assert!(
            output.contains("could not read Username")
                || output.contains("terminal prompts disabled")
                || output.contains("Requires authentication")
                || output.contains("could not read Password"),
            "and say why, in a sentence: {output}"
        );
        assert!(
            !output.contains("password="),
            "and never print the credential it did not find: {output}"
        );
    }

    /// The decision itself, pinned case by case: in `auto` one remote order
    /// leaves the jail, a line that mixes it stays, and nothing else moves.
    /// Guards, not reds — the two tests above are what was seen failing.
    #[test]
    fn only_one_remote_order_leaves_the_jail() {
        let (_tmp, home) = fixture();
        let workspace = home.join("proyecto");
        let decide = |mode: PermissionMode, command: &str| {
            plan_command(
                &mode,
                &JailStatus::Ready,
                true,
                Some(&workspace),
                None,
                Some(&home),
                command,
            )
        };

        for command in [
            "git push",
            "git push origin main",
            "git push origin main",
            "git pull --rebase",
            "git fetch --all",
            "git ls-remote origin",
            "git clone https://github.com/octocat/Hello-World",
            "git clone git@github.com:octocat/Hello-World.git",
            "git -C /tmp/otro fetch",
            "gh pr list",
            "gh api user",
        ] {
            let plan = decide(PermissionMode::BypassPermissions, command);
            assert!(plan.jail.is_none(), "{command} runs outside the jail");
            assert!(
                !plan.mixed_remote,
                "{command} is on its own, nothing to explain"
            );
        }

        for command in [
            "git status",
            "git commit -m x",
            "git clone ../otro-repo",
            "cargo test",
        ] {
            let plan = decide(PermissionMode::BypassPermissions, command);
            assert!(plan.jail.is_some(), "{command} stays inside the jail");
            assert!(!plan.mixed_remote, "{command} has no remote order in it");
        }

        for command in [
            "git push origin main && cargo test",
            "git fetch; git status",
            "git push > /tmp/salida",
            "echo $(git push)",
        ] {
            let plan = decide(PermissionMode::BypassPermissions, command);
            assert!(
                plan.jail.is_some(),
                "{command}: a line that mixes goes inside, where the jail sees it"
            );
            assert!(plan.mixed_remote, "{command} has to be explained");
        }

        // `yolo` has no jail at all, so there is nothing to explain either.
        let yolo = decide(PermissionMode::Yolo, "git push origin main && cargo test");
        assert!(yolo.jail.is_none() && !yolo.mixed_remote);

        // And a machine without bwrap does not refuse the command: it runs as
        // outside, as every other mode does.
        let no_bwrap = plan_command(
            &PermissionMode::BypassPermissions,
            &JailStatus::Missing,
            true,
            Some(&workspace),
            None,
            Some(&home),
            "git status",
        );
        assert!(no_bwrap.jail.is_none() && !no_bwrap.mixed_remote);
    }

    /// The four commands the person asked for by hand, through the same code
    /// path the TUI uses: the toolchain still works (`cargo --version`), the
    /// home is readable (`ls ~`), writing in it is refused, and writing in the
    /// folder is fine.
    ///
    /// It mounts the real home read-only on purpose: the toolchain has to be
    /// the person's, and a fixture's `.cargo` would be an empty one. The probe
    /// file is removed whatever happens, so a broken jail leaves nothing.
    #[tokio::test]
    async fn the_toolchain_keeps_working_inside_the_jail() {
        if skips_without_bwrap() {
            return;
        }
        let Some(home) = blazer_common::env::home_dir().filter(|home| home.join(".cargo").is_dir())
        else {
            eprintln!("skipped: no ~/.cargo on this machine, so there is no toolchain to check");
            return;
        };
        let tmp = tempfile::tempdir().unwrap();
        let workspace = tmp.path().join("proyecto");
        std::fs::create_dir_all(&workspace).unwrap();
        let mut executor = ToolExecutor::new();
        executor.set_workspace_dir(Some(workspace.clone()));
        executor.set_permission_mode(PermissionMode::BypassPermissions);
        executor.set_jail_home(Some(home.clone()));

        let probe = home.join(format!("blazer-jaula-probe-{}", std::process::id()));
        let command = format!(
            "cargo --version; ls ~ >/dev/null && echo LEI_HOME; \
             touch \"{probe}\" 2>/dev/null || echo FUERA_FALLA; \
             rm -f \"{probe}\"; \
             touch dentro.txt && echo DENTRO_BIEN",
            probe = probe.display()
        );
        let result = executor
            .execute(
                ToolType::Bash,
                serde_json::json!({ "command": command }),
            )
            .await
            .expect("bash runs");
        let out = &result.output;

        assert!(
            out.contains("cargo ") || out.contains("cargo-"),
            "cargo must still answer inside the jail: {out}"
        );
        assert!(out.contains("LEI_HOME"), "~ must be readable: {out}");
        assert!(
            out.contains("FUERA_FALLA"),
            "writing in the home must fail: {out}"
        );
        assert!(!probe.exists(), "and leave nothing behind");
        assert!(
            workspace.join("dentro.txt").exists(),
            "writing in the folder must work: {out}"
        );
    }

    /// A supershell is the other way into the machine, and it goes through the
    /// same jail: `~` is read-only inside it too.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_jailed_supershell_cannot_write_outside_the_folder() {
        if skips_without_bwrap() {
            return;
        }
        use crate::tools::supershell::{
            spawn_supershell_in_jail, strip_ansi, supershell_kill, supershell_read,
            supershell_write,
        };
        let (_tmp, home) = fixture();
        let workspace = home.join("proyecto");
        std::fs::create_dir_all(&workspace).unwrap();
        let jail = plan(
            &PermissionMode::BypassPermissions,
            &JailStatus::Ready,
            true,
            Some(&workspace),
            Some(&workspace),
            Some(&home),
        )
        .expect("auto is jailed");
        let handle = spawn_supershell_in_jail(None, None, Some(&workspace), None, Some(&jail))
            .await
            .expect("the shell spawns");
        tokio::time::sleep(tokio::time::Duration::from_millis(300)).await;
        let outside = home.join("fuera.txt");
        supershell_write(
            &handle.id,
            &format!(
                "echo x > \"{}\" 2>/dev/null || echo NO_FUERA\ntouch dentro.txt && echo DENTRO\n",
                outside.display()
            ),
            None,
            None,
        )
        .await
        .expect("the command is written");
        tokio::time::sleep(tokio::time::Duration::from_millis(600)).await;
        let output = supershell_read(&handle.id, Some(-1), 0, 200, None)
            .await
            .unwrap_or_default();
        // Close the shell before asserting: a failing assertion with the PTY
        // still open blocks the reader task and hangs the suite.
        let _ = supershell_kill(&handle.id, None).await;

        let clean = strip_ansi(&output);
        assert!(
            clean.contains("NO_FUERA"),
            "the shell must not write outside the folder: {clean}"
        );
        assert!(!outside.exists(), "no file may appear outside the folder");
        assert!(
            workspace.join("dentro.txt").exists(),
            "a write inside the folder must work: {clean}"
        );
    }

    // --- Lote 264: the jail's own PID namespace, and stopping ------------- //

    /// Lote 264: the probe jail never asks for the PID namespace. A machine
    /// that refuses one must still come up `Ready` — the isolation is
    /// best-effort and decided in `blazer_common::sandbox`, not here; marking
    /// that machine broken would run `auto` with no cage at all.
    #[test]
    fn the_probe_jail_does_not_depend_on_a_pid_namespace() {
        let argv = probe_jail_argv("/bin/bash");
        assert!(
            !argv.iter().any(|arg| arg == "--unshare-pid"),
            "a machine without a PID namespace must not be marked a broken jail: {argv:?}"
        );
        assert!(
            argv.windows(2).any(|w| w[0] == "--proc" && w[1] == "/proc"),
            "the probe still mounts a fresh /proc: {argv:?}"
        );
    }

    /// Every host PID whose argv[0] is `token`. A PID written from inside the
    /// jail is a namespace PID the host cannot check (lote 264), so a test
    /// that has to see a jailed process from outside names it with `exec -a`
    /// and looks for the token here. Only ever used on processes the test
    /// itself started.
    #[cfg(target_os = "linux")]
    fn pids_with_argv0(token: &str) -> Vec<u32> {
        let mut out = Vec::new();
        let Ok(entries) = std::fs::read_dir("/proc") else {
            return out;
        };
        for entry in entries.flatten() {
            let Some(pid) = entry
                .file_name()
                .to_str()
                .and_then(|name| name.parse::<u32>().ok())
            else {
                continue;
            };
            let Ok(cmdline) = std::fs::read(entry.path().join("cmdline")) else {
                continue;
            };
            if cmdline.split(|byte| *byte == 0).next() == Some(token.as_bytes()) {
                out.push(pid);
            }
        }
        out
    }

    /// Whether a PID namespace is there to test. Where the machine refuses
    /// one, the jail runs as it did before (with a warning in the log) and
    /// there is no new isolation to prove.
    #[cfg(target_os = "linux")]
    fn skips_without_pid_namespace() -> bool {
        if blazer_common::sandbox::pid_namespace_supported() {
            return false;
        }
        eprintln!(
            "skipped: this machine refuses a PID namespace inside the jail, so the jail runs \
             as it did before and there is no process isolation to test."
        );
        true
    }

    /// Polls until `token` names no process, up to `rounds` × 20 ms.
    #[cfg(target_os = "linux")]
    async fn wait_until_token_gone(token: &str, rounds: usize) -> Vec<u32> {
        let mut left = pids_with_argv0(token);
        for _ in 0..rounds {
            if left.is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            left = pids_with_argv0(token);
        }
        left
    }

    /// Lote 264: with the jail's own PID namespace, cutting a jailed command
    /// at its budget must still take everything it started. The stop signals
    /// the bwrap process from the host, and the namespace takes its whole
    /// tree down with it. The witness is a token in argv[0], because a PID
    /// written from inside the jail is not one the host can check.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_jailed_command_cut_at_its_budget_takes_its_whole_tree() {
        if skips_without_bwrap() || skips_without_pid_namespace() {
            return;
        }
        let (_tmp, home) = fixture();
        let executor = executor(PermissionMode::BypassPermissions, &home);
        let token = format!("blazer-jail-budget-{}", std::process::id());
        // A witness that the token process really existed while the command
        // ran, or the test would prove nothing.
        let seen = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let monitor = {
            let seen = seen.clone();
            let token = token.clone();
            tokio::spawn(async move {
                for _ in 0..300 {
                    if !pids_with_argv0(&token).is_empty() {
                        seen.store(true, std::sync::atomic::Ordering::SeqCst);
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                }
            })
        };
        let result = executor
            .execute(
                ToolType::Bash,
                serde_json::json!({
                    "command": format!("( exec -a {token} sleep 300 ) & wait"),
                    "timeout_ms": 1000,
                }),
            )
            .await;
        monitor.abort();
        let error = result.expect_err("the budget cuts the command");
        assert!(
            error.to_string().to_lowercase().contains("timed out"),
            "expected a timeout error, got: {error}"
        );
        assert!(
            seen.load(std::sync::atomic::Ordering::SeqCst),
            "the token process must have existed while the command ran"
        );
        let left = wait_until_token_gone(&token, 100).await;
        assert!(
            left.is_empty(),
            "nothing the jailed command started may outlive the stop: {left:?}"
        );
    }

    /// Lote 264: a jailed background task is stopped through the pid the
    /// registry recorded — the host-side pid of the bwrap process — and the
    /// namespace takes everything the command started down with it.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_jailed_background_task_dies_with_its_tree() {
        if skips_without_bwrap() || skips_without_pid_namespace() {
            return;
        }
        let (_tmp, home) = fixture();
        let executor = executor(PermissionMode::BypassPermissions, &home);
        let token = format!("blazer-jail-bg-{}", std::process::id());
        let result = executor
            .execute(
                ToolType::Bash,
                serde_json::json!({
                    "command": format!("( exec -a {token} sleep 300 ) & wait"),
                    "background": true,
                }),
            )
            .await
            .expect("starting a background task must not block");
        let task_id = result
            .output
            .lines()
            .find_map(|line| line.strip_prefix("task_id: "))
            .expect("the answer names the task")
            .trim()
            .to_string();
        // The task runs on, with its token process visible from the host.
        let mut running = false;
        for _ in 0..150 {
            if !pids_with_argv0(&token).is_empty() {
                running = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert!(running, "the background task must be running inside the jail");
        let pid = crate::tools::task_registry::global_registry()
            .get(&task_id)
            .and_then(|task| task.pid)
            .expect("the task records the pid it runs under");
        crate::tools::process_tree::kill_pid(pid);
        let left = wait_until_token_gone(&token, 100).await;
        assert!(
            left.is_empty(),
            "stopping the task must take its whole tree: {left:?}"
        );
    }

    /// Lote 264: a jailed supershell blocked on a foreground process must
    /// take that process down when it is killed — the kill signals the bwrap
    /// session from the host, and the namespace takes the whole tree with it.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn killing_a_jailed_supershell_takes_its_foreground_process() {
        if skips_without_bwrap() || skips_without_pid_namespace() {
            return;
        }
        use crate::tools::supershell::{
            spawn_supershell_in_jail, supershell_kill, supershell_write,
        };
        let (_tmp, home) = fixture();
        let workspace = home.join("proyecto");
        std::fs::create_dir_all(&workspace).unwrap();
        let jail = plan(
            &PermissionMode::BypassPermissions,
            &JailStatus::Ready,
            true,
            Some(&workspace),
            Some(&workspace),
            Some(&home),
        )
        .expect("auto is jailed");
        let handle = spawn_supershell_in_jail(None, None, Some(&workspace), None, Some(&jail))
            .await
            .expect("the shell spawns");
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        let token = format!("blazer-jail-pty-{}", std::process::id());
        supershell_write(
            &handle.id,
            &format!("( exec -a {token} sleep 300 )\n"),
            None,
            None,
        )
        .await
        .expect("the command is written");
        let mut running = false;
        for _ in 0..150 {
            if !pids_with_argv0(&token).is_empty() {
                running = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        // Close the shell before asserting: a failing assertion with the PTY
        // still open blocks the reader task and hangs the suite.
        let _ = supershell_kill(&handle.id, None).await;
        assert!(
            running,
            "the foreground process must have existed while the shell ran"
        );
        let left = wait_until_token_gone(&token, 100).await;
        assert!(
            left.is_empty(),
            "killing the shell must take its foreground process: {left:?}"
        );
    }
}
