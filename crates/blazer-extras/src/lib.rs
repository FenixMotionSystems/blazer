//! Blazer's extras: the connectors Blazer ships with but that are not core.
//!
//! Each connector lives in its own folder with its code, its guide for the
//! model (`guide.md`) and its tests. The person switches them on and off
//! (web «Conectores», TUI `/extras`; registry in `blazer_common::connectors`),
//! and `blazer-core` only pulls this crate in with its `extras` feature: a
//! Blazer built without it answers "built without extras" instead.
//!
//! This crate depends on `blazer-common` only, never on `blazer-core`, so a
//! connector cannot quietly grow into a core dependency.

pub mod contacts;
pub mod figma;
pub mod github;
pub mod mail;
/// What each connector found where it runs: the key, the file or the helper
/// binaries, for the card that says so (decisions of 11-12, 26.1 and 26.4).
pub mod presence;
pub mod storage;
pub mod youtube;

/// What a connector action returns. `blazer-core` turns it into its own result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolResult {
    pub success: bool,
    pub output: String,
    pub error: Option<String>,
}

impl ToolResult {
    pub fn ok(output: impl Into<String>) -> Self {
        Self {
            success: true,
            output: output.into(),
            error: None,
        }
    }
}

/// `~/.blazer/tmp`, the same scratch place `blazer-core` uses.
pub fn blazer_tmp_dir() -> std::path::PathBuf {
    blazer_common::machine_guard::scratch_dir("tmp")
}

/// One lock for the tests that move the credential store (`BLAZER_AUTH_FILE`)
/// or a connector's environment variables. Both are process-wide, and cargo
/// runs the tests of one binary in parallel.
#[cfg(test)]
pub(crate) mod test_env {
    use std::sync::{Mutex, MutexGuard, OnceLock};

    pub(crate) fn lock() -> MutexGuard<'static, ()> {
        static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        LOCK.get_or_init(|| Mutex::new(()))
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}
