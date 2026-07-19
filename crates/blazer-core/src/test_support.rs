//! Shared test-only helpers. Compiled only under `cfg(test)`.
//!
//! ANY test in this crate that redirects `blazer_dir()` via the process-global
//! `BLAZER_HOME` env var MUST go through [`blazer_home_guard`]: the guard holds
//! one crate-wide mutex, so parallel tests in DIFFERENT modules serialize on
//! the env var instead of racing it (each module having its own static lock was
//! the `skills`/`run_loop` flake — the locks never mutually excluded).

use std::sync::{Mutex, MutexGuard};

static BLAZER_HOME_LOCK: Mutex<()> = Mutex::new(());

/// Points `BLAZER_HOME` at a fresh tempdir for the lifetime of the guard and
/// restores the previous value on Drop (even on panic). Holds the crate-wide
/// lock, so a second guard blocks until the first is dropped.
pub(crate) struct BlazerHomeGuard {
    _lock: MutexGuard<'static, ()>,
    dir: tempfile::TempDir,
    prev: Option<std::ffi::OsString>,
}

impl BlazerHomeGuard {
    fn new() -> Self {
        let lock = BLAZER_HOME_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::TempDir::new().unwrap();
        let prev = std::env::var_os("BLAZER_HOME");
        std::env::set_var("BLAZER_HOME", dir.path());
        Self {
            _lock: lock,
            dir,
            prev,
        }
    }

    /// The tempdir `BLAZER_HOME` currently points at.
    pub(crate) fn path(&self) -> &std::path::Path {
        self.dir.path()
    }
}

impl Drop for BlazerHomeGuard {
    fn drop(&mut self) {
        match &self.prev {
            Some(v) => std::env::set_var("BLAZER_HOME", v),
            None => std::env::remove_var("BLAZER_HOME"),
        }
    }
}

/// The single entry point every `BLAZER_HOME`-mutating test must use.
pub(crate) fn blazer_home_guard() -> BlazerHomeGuard {
    BlazerHomeGuard::new()
}
