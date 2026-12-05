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
/// first use. Stable per name for the life of the process, and removed when the
/// process ends: a suite that has finished leaves nothing behind in `/tmp`
/// (before this, one `blazer-tests-<pid>`, one `blazer-config-<pid>`, one
/// `blazer-tmp-<pid>` and one `blazer-supershell-<pid>` stayed per run — 3.000
/// of the first and 2.000 of the third were sitting there on 05-12).
pub fn temp_dir(name: &str) -> PathBuf {
    static DIRS: Mutex<Vec<(String, PathBuf)>> = Mutex::new(Vec::new());
    // The list is held across the creation on purpose: two threads that both
    // looked before the entry was written used to wipe and create the
    // directory twice, and the second wipe took the first one's files with it.
    let mut dirs = match DIRS.lock() {
        Ok(dirs) => dirs,
        Err(poisoned) => poisoned.into_inner(),
    };
    if let Some((_, path)) = dirs.iter().find(|(kept, _)| kept == name) {
        return path.clone();
    }
    let path = std::env::temp_dir().join(format!("{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&path);
    let _ = std::fs::create_dir_all(&path);
    dirs.push((name.to_string(), path.clone()));
    drop(dirs);
    remove_when_the_process_ends(&path);
    path
}

/// A path of this process's own under the system temp directory, one per call:
/// `blazer-backend-test-<pid>/<n>`. It is not created; what a test puts there
/// goes when the process does, with the directory that holds it, so a suite that
/// has finished leaves nothing in `/tmp`.
///
/// This is what a test that used to spell
/// `temp_dir().join(format!("blazer-thing-{}-{}", pid, uuid))` wants: it only
/// ever needed a name nobody else had, and it never removed it — thousands of
/// those were sitting in `/tmp` on 05-12.
pub fn unique_temp_path(prefix: &str) -> PathBuf {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    temp_dir(prefix).join(
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            .to_string(),
    )
}

/// `unique_temp_path`, created: a directory of this process's own, one per call.
pub fn unique_temp_dir(prefix: &str) -> PathBuf {
    let path = unique_temp_path(prefix);
    let _ = std::fs::create_dir_all(&path);
    path
}

/// The directories of this process that have to go when it does.
static MADE: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// Registers `path` to be removed when the process ends.
///
/// A `TempDir` cannot do this job: these folders are the fake `~/.blazer` and
/// the fake lock-free scratch of the whole test process, so they live as long
/// as it does, and a static is never dropped. `atexit` is the one hook Rust
/// gives a test binary for "the process is ending"; the handler only walks the
/// list this file writes.
fn remove_when_the_process_ends(path: &PathBuf) {
    #[cfg(target_os = "linux")]
    {
        use std::sync::Once;
        static REGISTERED: Once = Once::new();
        REGISTERED.call_once(|| {
            // SAFETY: the handler takes the mutex below with `try_lock` and only
            // removes directories this file created, so it cannot deadlock and
            // cannot touch a path it was not given.
            unsafe { libc::atexit(remove_the_directories_this_process_made) };
        });
    }
    if let Ok(mut made) = MADE.lock() {
        made.push(path.clone());
    }
}

#[cfg(target_os = "linux")]
extern "C" fn remove_the_directories_this_process_made() {
    let Ok(made) = MADE.try_lock() else {
        return;
    };
    for path in made.iter() {
        let _ = std::fs::remove_dir_all(path);
    }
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

/// The `~/.blazer` this process must use: the one place the workspace answers
/// that question. `blazer_core::blazer_dir()` is this function — `blazer-core`
/// depends on this crate and not the other way round, so the answer lives here
/// and core asks for it.
///
/// `BLAZER_HOME` wins when it names a folder (tests and side-by-side isolated
/// installs). Otherwise a build under test gets [`temp_blazer_dir`] and a
/// normal build gets the real `<home>/.blazer`.
///
/// Everything that keeps a file of Blazer's own under the person's home asks
/// this: the config stores, the credentials, the session logs, the models.dev
/// cache, the ledger, the price book, the MCP servers, the skills. A site that
/// builds the path itself with `home_dir().join(".blazer")` keeps reading the
/// person's folder inside a build under test — that is how the server's suite
/// came to read the real `models.json` on 02-12 (42.800 times in one run) and,
/// a week before, the real `routes.json`.
pub fn blazer_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("BLAZER_HOME") {
        let dir = dir.trim();
        if !dir.is_empty() {
            return PathBuf::from(dir);
        }
    }
    if active() {
        return temp_blazer_dir();
    }
    crate::env::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".blazer")
}

/// A folder of this process's own for a tool that keeps a file open while it
/// runs: `~/.blazer/<name>` in a normal build — `tmp` for the command and git
/// output, `supershell` for the shells' logs — and in a build under test a
/// directory the barrier owns.
///
/// This is the one folder that does not follow [`blazer_dir`] under test, and
/// the reason is a log that has to outlive its command. `BLAZER_HOME` is a
/// process-global every test that pins a folder switches, and several delete
/// theirs when the test ends: a command that writes its output into a folder a
/// neighbour takes away mid-run answers with nothing — `git rev-parse
/// --show-toplevel` "succeeding" with an empty output — and the test that only
/// ran a command fails on the neighbour's timing. Nothing here is read across
/// runs, so one folder per process is what it always wanted to be.
pub fn scratch_dir(name: &str) -> PathBuf {
    if active() {
        return temp_dir(&format!("blazer-{name}"));
    }
    blazer_dir().join(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One name is one directory even when the first readers arrive together:
    /// the directory used to be created outside the registry's lock, so two
    /// threads that both missed the entry wiped and created it twice, and the
    /// second wipe took the first one's files with it.
    #[test]
    fn one_name_is_one_directory_even_from_many_threads() {
        let name = format!("racing-{}", std::process::id());
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(16));
        let mut threads = Vec::new();
        for writer in 0..16 {
            let barrier = std::sync::Arc::clone(&barrier);
            let name = name.clone();
            threads.push(std::thread::spawn(move || {
                barrier.wait();
                let dir = temp_dir(&name);
                let marker = dir.join(format!("marker-{writer}"));
                std::fs::write(&marker, b"here").expect("a test can write its marker");
            }));
        }
        for thread in threads {
            thread.join().unwrap();
        }
        let dir = temp_dir(&name);
        let markers = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|entry| entry.ok())
            .count();
        assert_eq!(markers, 16, "a marker went missing in {}", dir.display());
    }

    use std::sync::{Mutex, MutexGuard};

    /// The recorder is one list for the whole process, so the tests that clear
    /// it have to take turns: a sibling clearing it mid-assertion is how the
    /// first version of these tests failed.
    static RECORDER: Mutex<()> = Mutex::new(());

    fn recorder() -> MutexGuard<'static, ()> {
        RECORDER
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// The barrier's own promise: a test build never lands in the real
    /// `~/.blazer`.
    #[test]
    fn a_test_build_keeps_its_blazer_dir_out_of_the_real_home() {
        assert!(active(), "the crate's own tests are a test build");
        let dir = temp_blazer_dir();
        let real = dirs::home_dir().expect("a home directory").join(".blazer");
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
        assert_eq!(
            dir,
            blazer_config_dir().expect("still there"),
            "one per process"
        );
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
        assert_eq!(recorded[1], MachineExit::Open("https://example.com".into()));
        forget_attempts();
        assert!(attempts().is_empty());
    }

    /// Every file of Blazer's own this crate keeps under the person's home, by
    /// the function that answers its path, with the variable that may move it.
    ///
    /// The list is the guard: on 02-12 the server's suite read the real
    /// `~/.blazer/models.json` 42.800 times in one run because `cache_path`
    /// built the path with `home_dir()` instead of asking here, and a test's
    /// answer depended on whose machine ran it. A new home file added without
    /// joining this list is the same hole again.
    fn personal_paths() -> Vec<(&'static str, Option<&'static str>, Option<PathBuf>)> {
        vec![
            (
                "accounts.json",
                Some("BLAZER_ACCOUNTS_FILE"),
                crate::accounts::default_accounts_path(),
            ),
            (
                "auth.json",
                Some("BLAZER_AUTH_FILE"),
                crate::auth::auth_store_path(),
            ),
            (
                "connectors.json",
                Some("BLAZER_CONNECTORS_FILE"),
                crate::connectors::ConnectorsConfig::home_path(),
            ),
            (
                "generation-models.json",
                Some("BLAZER_GENERATION_MODELS_FILE"),
                crate::generation::catalog::GenerationCatalog::home_path(),
            ),
            (
                "generation.json",
                Some("BLAZER_GENERATION_FILE"),
                crate::generation::tiers::GenerationTiersConfig::home_path(),
            ),
            (
                "generation-schemas",
                None,
                Some(crate::generation::schema::FalSchemaReader::default_cache_dir()),
            ),
            (
                "ledger",
                Some("BLAZER_LEDGER_DIR"),
                crate::ledger::default_dir(),
            ),
            ("models.json", None, crate::models_dev::cache_path()),
            (
                "permissions.json",
                Some("BLAZER_PERMISSIONS_FILE"),
                crate::permission_rules::PermissionRules::user_path(),
            ),
            (
                "prices.json",
                Some("BLAZER_PRICE_BOOK"),
                crate::price_book::default_path(),
            ),
            ("blazer.env", None, Some(blazer_dir().join("blazer.env"))),
        ]
    }

    /// The guard for every home file of this crate: in a build under test the
    /// path is the barrier's, never the person's.
    #[test]
    fn a_test_build_keeps_every_personal_file_out_of_the_real_blazer_dir() {
        let _home_lock = crate::env::test_env::home_lock();
        let real = crate::env::home_dir()
            .expect("a home directory")
            .join(".blazer");
        let here = blazer_dir();
        assert!(
            !here.starts_with(&real),
            "the barrier's own folder is not the person's: {here:?}"
        );
        let mut wrong = Vec::new();
        for (name, moves_with, path) in personal_paths() {
            let Some(path) = path else {
                // No home to build a path from is the only way to have none,
                // and the barrier always answers one.
                wrong.push(format!("{name}: no path at all"));
                continue;
            };
            if path.starts_with(&real) {
                wrong.push(format!("{name}: {path:?} is inside {real:?}"));
                continue;
            }
            // A sibling test may be holding an override of its own
            // (`BLAZER_AUTH_FILE` and friends) while this one runs; then the
            // path is that test's file and the promise above is the whole of
            // it.
            let overridden = moves_with.is_some_and(|name| std::env::var_os(name).is_some());
            if !overridden && !path.starts_with(&here) {
                wrong.push(format!("{name}: {path:?} is not under {here:?}"));
            }
        }
        assert!(
            wrong.is_empty(),
            "every file of ours is the barrier's, not the person's:\n{}",
            wrong.join("\n")
        );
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
