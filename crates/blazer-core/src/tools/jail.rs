//! P5 (lote 105): the jail `yolo` runs its commands in.
//!
//! In every other mode the permission table decides what runs, and it is the
//! table that protects the person. In `yolo` nothing asks, so on Linux `bash`
//! and `supershell_spawn` are wrapped in the same bubblewrap jail the runner
//! already uses (`blazer_common::sandbox`): the person's home read-only, the
//! agent's folder read-write, a `/tmp` of its own, the keys not there at all,
//! and the network open because yolo installs dependencies.
//!
//! The one exception inside the home is the toolchain caches
//! (`blazer_common::sandbox::agent_jail_caches`, lote 105b): `cargo`,
//! `bun`, `npm`, `pip`, `go` and `uv` write there on their own, and without
//! them `yolo` cannot add a dependency. They are data a tool rebuilds, not the
//! person's work, so they are mounted read-write and nothing else is.
//!
//! macOS and Windows have no bwrap. `yolo` keeps working there, unjailed, and
//! the TUI says so once per session and in `/status`: the difference between
//! "nothing is approving" and "nothing is containing" has to be visible.

use std::path::Path;

use blazer_common::sandbox::AgentJail;

use crate::PermissionMode;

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
    /// The person turned it off with `BLAZER_YOLO_JAIL=off`. Their choice, so
    /// it is not a warning.
    Disabled,
}

/// What the person has to be told, when the jail does not run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JailProblem {
    Missing,
    CannotStart,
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
/// `BLAZER_YOLO_JAIL` pins it: `off` (or `0`/`false`) turns the jail off for
/// someone who does not want it; anything else probes. There is no `on`,
/// because "on" cannot invent a working bwrap: a machine where the jail cannot
/// start runs unjailed and says so.
pub fn probe() -> JailStatus {
    if switch_says_off(std::env::var("BLAZER_YOLO_JAIL").ok().as_deref()) {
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
        .args([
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
        ])
        .arg(shell)
        .args(["-c", "true"])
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

/// The one reading of `BLAZER_YOLO_JAIL`: off, `0` or `false` — anything else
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
    if !linux || *mode != PermissionMode::Yolo || *status != JailStatus::Ready {
        return None;
    }
    let workspace = workspace.filter(|dir| dir.is_dir())?;
    let home = home.filter(|dir| dir.is_dir())?;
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
    })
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
    fn yolo_on_linux_with_a_working_bwrap_gets_the_jail() {
        let (_tmp, home) = fixture();
        let jail = plan_in(&home, PermissionMode::Yolo, JailStatus::Ready)
            .expect("yolo on Linux with a working bwrap must be jailed");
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

    #[test]
    fn every_other_mode_runs_as_outside_because_the_table_decides_there() {
        let (_tmp, home) = fixture();
        for mode in [
            PermissionMode::Ask,
            PermissionMode::AcceptEdits,
            PermissionMode::BypassPermissions,
            PermissionMode::Plan,
            PermissionMode::Default,
            PermissionMode::Swarm,
        ] {
            assert!(
                plan_in(&home, mode.clone(), JailStatus::Ready).is_none(),
                "{mode:?} must not be jailed: the permission table decides there"
            );
        }
    }

    #[test]
    fn without_a_working_bwrap_yolo_runs_as_outside() {
        let (_tmp, home) = fixture();
        for status in [
            JailStatus::Missing,
            JailStatus::CannotStart("bwrap: No permissions to create new namespace".into()),
            JailStatus::Disabled,
        ] {
            assert!(
                plan_in(&home, PermissionMode::Yolo, status.clone()).is_none(),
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
            &PermissionMode::Yolo,
            &JailStatus::Ready,
            false,
            Some(&home.join("proyecto")),
            None,
            Some(&home)
        )
        .is_none());
    }

    #[test]
    fn a_cwd_outside_the_folder_is_the_only_extra_write() {
        let (_tmp, home) = fixture();
        let elsewhere = home.join("otro-sitio");
        std::fs::create_dir_all(&elsewhere).unwrap();
        let jail = plan(
            &PermissionMode::Yolo,
            &JailStatus::Ready,
            true,
            Some(&home.join("proyecto")),
            Some(&elsewhere),
            Some(&home),
        )
        .expect("yolo is jailed");
        assert_eq!(
            jail.extra_rw,
            vec![elsewhere],
            "the folder the call asked to start in is writable, and nothing more"
        );

        // Inside the folder it is already writable: no extra bind is needed.
        let inside = home.join("proyecto/src");
        std::fs::create_dir_all(&inside).unwrap();
        let jail = plan(
            &PermissionMode::Yolo,
            &JailStatus::Ready,
            true,
            Some(&home.join("proyecto")),
            Some(&inside),
            Some(&home),
        )
        .expect("yolo is jailed");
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

    /// The person's test, verbatim: in `yolo` a command cannot leave a file
    /// outside the folder although it tries, and it can inside.
    #[tokio::test]
    async fn in_yolo_a_command_cannot_write_outside_the_folder() {
        if skips_without_bwrap() {
            return;
        }
        let (_tmp, home) = fixture();
        let executor = executor(PermissionMode::Yolo, &home);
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
    /// is no jail there, because the permission table is what decides.
    #[tokio::test]
    async fn outside_yolo_the_same_command_is_not_jailed() {
        for mode in [
            PermissionMode::Ask,
            PermissionMode::AcceptEdits,
            PermissionMode::BypassPermissions,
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

    /// Lote 105b: in `yolo` the toolchain caches are writable — that is what
    /// `cargo` with a new dependency and `bun install` need — and the rest of
    /// the home still is not. Through the tool the agent actually calls, so the
    /// list has to reach the builder all the way from `plan`.
    #[tokio::test]
    async fn in_yolo_the_caches_are_writable_and_the_home_is_not() {
        if skips_without_bwrap() {
            return;
        }
        let (_tmp, home) = fixture();
        std::fs::create_dir_all(home.join(".cargo/registry")).unwrap();
        std::fs::create_dir_all(home.join(".bun/install/cache")).unwrap();
        let executor = executor(PermissionMode::Yolo, &home);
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
            "~/.cargo/registry must be writable in yolo: {}",
            result.output
        );
        assert!(
            result.output.contains("BUN_CACHE"),
            "~/.bun/install/cache must be writable in yolo: {}",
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
        executor.set_permission_mode(PermissionMode::Yolo);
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
            &PermissionMode::Yolo,
            &JailStatus::Ready,
            true,
            Some(&workspace),
            Some(&workspace),
            Some(&home),
        )
        .expect("yolo is jailed");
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
}
