//! A program on `PATH` that answers in place of the real one, so a guard test
//! can prove the TUI never launched it.
//!
//! A door checks [`crate::tui::machine_guard::barred`] before spawning
//! anything. A test that only looked at the flag would still pass if somebody
//! moved the spawn above it, so the guard needs the other half: a shim named
//! like the program (`xdg-open`, `notify-send`, `wl-copy`…), first on `PATH`,
//! which leaves its name in a log when anything runs it. If the barrier is ever
//! removed, the shim runs — and the assertion fails without anything real
//! happening.
//!
//! `PATH` is process-global, so a guard holds the same lock the `HOME`-moving
//! tests hold: one test at a time owns the environment.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::MutexGuard;

use crate::tui::test_env::home_lock;

/// The programs the TUI's doors spawn on this platform, and the ones they used
/// to spawn before the door grew a system API (a notice no longer goes out
/// through `gdbus`/`notify-send`, lote 169 — the shim stays to catch a
/// regression). Empty where the doors talk to a system API instead of a
/// program (Windows: `arboard`).
fn programs() -> &'static [&'static str] {
    #[cfg(target_os = "linux")]
    {
        &[
            "xdg-open",
            "notify-send",
            "gdbus",
            "dbus-send",
            "wl-copy",
            "wl-paste",
            "xclip",
            "xsel",
        ]
    }
    #[cfg(target_os = "macos")]
    {
        &["open", "osascript", "pbcopy", "pbpaste", "pngpaste"]
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        &[]
    }
}

fn log_path(dir: &Path) -> PathBuf {
    dir.join("ran.log")
}

/// The shims, installed for as long as the guard lives.
pub(crate) struct Sentinels {
    _lock: MutexGuard<'static, ()>,
    dir: tempfile::TempDir,
    previous_path: Option<OsString>,
}

impl Sentinels {
    pub(crate) fn install() -> Self {
        let lock = home_lock();
        let dir = tempfile::TempDir::new().expect("a temp dir for the shims");
        let bin = dir.path().join("bin");
        std::fs::create_dir_all(&bin).expect("the shim directory");
        let log = log_path(dir.path());
        #[cfg(unix)]
        for program in programs() {
            let script = format!(
                "#!/bin/sh\necho {program} >> '{}'\nexit 1\n",
                log.display()
            );
            let path = bin.join(program);
            std::fs::write(&path, script).expect("a shim");
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))
                .expect("an executable shim");
        }
        let previous_path = std::env::var_os("PATH");
        // Joined with the platform's separator: Windows splits on `;`, and a `:`
        // there makes one malformed entry — the shim folder is never searched
        // and the first real entry of the old PATH is lost while the guard
        // lives, which is a way to break every other test that spawns a program.
        let mut entries = vec![bin.clone()];
        if let Some(previous) = &previous_path {
            entries.extend(std::env::split_paths(previous));
        }
        let path = std::env::join_paths(entries).expect("a PATH to set");
        std::env::set_var("PATH", path);
        Self {
            _lock: lock,
            dir,
            previous_path,
        }
    }

    /// The shims that actually ran, in the order they did.
    pub(crate) fn ran(&self) -> Vec<String> {
        std::fs::read_to_string(log_path(self.dir.path()))
            .map(|log| log.lines().map(str::to_string).collect())
            .unwrap_or_default()
    }
}

impl Drop for Sentinels {
    fn drop(&mut self) {
        match self.previous_path.take() {
            Some(path) => std::env::set_var("PATH", path),
            None => std::env::remove_var("PATH"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The detector has to catch a real launch, or every guard built on it is
    /// vacuous. This spawns a shim on purpose: it is the one place where
    /// "nothing ran" is not the expectation.
    #[test]
    #[cfg(unix)]
    fn a_sentinel_catches_a_program_that_really_runs() {
        let sentinels = Sentinels::install();
        let program = programs().first().expect("this platform has doors");
        std::process::Command::new(program)
            .arg("https://example.com")
            .status()
            .expect("the shim is on PATH");
        assert_eq!(sentinels.ran(), vec![program.to_string()]);
    }
}
