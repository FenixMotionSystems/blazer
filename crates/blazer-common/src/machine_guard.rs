//! The barrier that keeps a build under test off the person's machine.
//!
//! The TUI suite once opened two real «continue in Codex» login tabs on the
//! desktop, wrote the real `~/.blazer/client.toml` and left sub-agent files in
//! the real `~/.blazer/sessions` (01-12). Every one of those harms left the
//! process through one of four doors:
//!
//! * [`temp_blazer_dir`] — everything that writes `~/.blazer` goes through
//!   `blazer_core::blazer_dir()`, and the writable config stores
//!   (`blazer_common::llm::writable_providers_path` and the files beside it)
//!   ask [`active`] before resolving the real home;
//! * the browser opener (`open_external`, `blazer_mcp::oauth`);
//! * the desktop notifier (`notify-send` / `osascript`);
//! * the clipboard (`wl-copy`/`xclip`/`pbcopy`/`arboard`…).
//!
//! Those doors ask [`active`] before doing anything. In a test build it is
//! true, and each door [`record`]s what it was asked to do instead of doing
//! it, so a guard test can prove both halves: the request reached the door,
//! and nothing left the process.
//!
//! [`active`] is true for two different builds:
//!
//! * `cfg!(test)` — the crate's own unit tests;
//! * the `test-barrier` feature — a test binary that *links* this crate. Cargo
//!   does not pass `--test` to dependencies, so the feature is what makes the
//!   barrier reachable from the TUI's or the server's tests: each crate lists
//!   `blazer-common` with that feature in its `[dev-dependencies]`, and a
//!   normal `cargo build` leaves it off.

use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

/// Whether this build must not touch the person's machine.
pub fn active() -> bool {
    cfg!(test) || cfg!(feature = "test-barrier")
}

/// One way out of the process that a test build has to block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MachineExit {
    /// Open a URL or a file with the system's handler.
    Open(String),
    /// Show a desktop notice.
    Notice { title: String, body: String },
    /// Put text in the clipboard.
    CopyToClipboard,
    /// Read the clipboard.
    PasteFromClipboard,
}

static ATTEMPTS: Mutex<Vec<MachineExit>> = Mutex::new(Vec::new());

/// Note an exit that was stopped, so tests can see it was asked for.
pub fn record(exit: MachineExit) {
    if let Ok(mut attempts) = ATTEMPTS.lock() {
        attempts.push(exit);
    }
}

/// Every exit recorded so far, oldest first.
pub fn attempts() -> Vec<MachineExit> {
    ATTEMPTS
        .lock()
        .map(|attempts| attempts.clone())
        .unwrap_or_default()
}

/// Forget what was recorded, for a test that starts from a known point.
pub fn forget_attempts() {
    if let Ok(mut attempts) = ATTEMPTS.lock() {
        attempts.clear();
    }
}

/// The `blazer` folder under the platform's config directory (`~/.config/blazer`
/// on Linux). A test build gets one of its own under the temp directory: the
/// TUI mirrors every session's metadata there (`current_session.json`,
/// `sessions/<id>.json`), and a test that opens a session has no business
/// rewriting the person's.
pub fn blazer_config_dir() -> Option<PathBuf> {
    if active() {
        return Some(temp_dir("blazer-config"));
    }
    Some(dirs::config_dir()?.join("blazer"))
}

/// One directory of this process under the system temp directory, emptied on
/// first use. Stable per name for the life of the process.
pub fn temp_dir(name: &str) -> PathBuf {
    static DIRS: Mutex<Vec<(String, PathBuf)>> = Mutex::new(Vec::new());
    if let Ok(dirs) = DIRS.lock() {
        if let Some((_, path)) = dirs.iter().find(|(kept, _)| kept == name) {
            return path.clone();
        }
    }
    let path = std::env::temp_dir().join(format!("{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&path);
    let _ = std::fs::create_dir_all(&path);
    if let Ok(mut dirs) = DIRS.lock() {
        dirs.push((name.to_string(), path.clone()));
    }
    path
}

/// The `~/.blazer` a test build gets instead of the real one: a directory of
/// its own under the system's temp directory, one per process, created on the
/// first call and emptied when a previous owner left it behind (a recycled
/// pid must not inherit another run's config).
///
/// Stable for the life of the process, so two calls compare equal and a test
/// that writes and reads back finds its file where it left it. A test that
/// needs a directory of its own still points `BLAZER_HOME` at one; that wins
/// over this, because `blazer_dir()` checks it first.
pub fn temp_blazer_dir() -> PathBuf {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| temp_dir("blazer-tests")).clone()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Mutex, MutexGuard};

    /// The recorder is one list for the whole process, so the tests that clear
    /// it have to take turns: a sibling clearing it mid-assertion is how the
    /// first version of these tests failed.
    static RECORDER: Mutex<()> = Mutex::new(());

    fn recorder() -> MutexGuard<'static, ()> {
        RECORDER.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// The barrier's own promise: a test build never lands in the real
    /// `~/.blazer`.
    #[test]
    fn a_test_build_keeps_its_blazer_dir_out_of_the_real_home() {
        assert!(active(), "the crate's own tests are a test build");
        let dir = temp_blazer_dir();
        let real = dirs::home_dir()
            .expect("a home directory")
            .join(".blazer");
        assert_ne!(dir, real, "the real ~/.blazer is never the test home");
        assert!(
            dir.starts_with(std::env::temp_dir()),
            "{dir:?} lives under the system temp directory"
        );
    }

    /// The project metadata (`current_session.json`, the session mirror) lives
    /// under the platform's config directory. A test build gets its own there
    /// too; running one module alone used to create
    /// `~/.config/blazer/<folder>/sessions/<id>.json` in the person's home.
    #[test]
    fn a_test_build_keeps_the_project_metadata_out_of_the_real_config() {
        let dir = blazer_config_dir().expect("a config directory");
        assert!(
            dir.starts_with(std::env::temp_dir()),
            "{dir:?} lives under the system temp directory"
        );
        assert_ne!(
            Some(dir.clone()),
            dirs::config_dir().map(|base| base.join("blazer")),
            "never the person's own"
        );
        assert_eq!(dir, blazer_config_dir().expect("still there"), "one per process");
    }

    #[test]
    fn the_test_home_is_one_directory_for_the_whole_process() {
        assert_eq!(temp_blazer_dir(), temp_blazer_dir());
    }

    /// What a door does: it is asked, it records, and it does not act.
    #[test]
    fn a_stopped_exit_is_recorded_once_per_attempt() {
        let _recorder = recorder();
        forget_attempts();
        record(MachineExit::CopyToClipboard);
        record(MachineExit::Open("https://example.com".into()));
        let recorded = attempts();
        assert_eq!(recorded.len(), 2);
        assert_eq!(recorded[0], MachineExit::CopyToClipboard);
        assert_eq!(
            recorded[1],
            MachineExit::Open("https://example.com".into())
        );
        forget_attempts();
        assert!(attempts().is_empty());
    }

    /// The recorder is one list shared by every thread: a door called from a
    /// worker (the agent loop runs off the UI thread) is still seen.
    #[test]
    fn a_recorded_exit_from_another_thread_is_visible() {
        let _recorder = recorder();
        forget_attempts();
        let handle = std::thread::spawn(|| record(MachineExit::PasteFromClipboard));
        handle.join().unwrap();
        assert_eq!(attempts(), vec![MachineExit::PasteFromClipboard]);
        forget_attempts();
    }
}
