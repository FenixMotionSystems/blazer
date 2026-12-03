//! Shared test-only helpers. Compiled only under `cfg(test)`.
//!
//! ANY test in this crate that redirects `blazer_dir()` via the process-global
//! `BLAZER_HOME` env var MUST go through [`blazer_home_guard`]: the guard holds
//! one crate-wide mutex, so parallel tests in DIFFERENT modules serialize on
//! the env var instead of racing it (each module having its own static lock was
//! the `skills`/`run_loop` flake — the locks never mutually excluded).

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard};

use blazer_common::llm::{ChatInput, LlmHealth, LlmProvider, StreamEvent};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

static BLAZER_HOME_LOCK: Mutex<()> = Mutex::new(());

/// The crate-wide lock over the process globals that decide where personal
/// files land (`BLAZER_HOME`, the tool-output base dir). A test that overrides
/// one of them holds this, so the barrier's picture of those places is never
/// taken halfway through someone else's override.
pub(crate) fn hold_the_globals() -> MutexGuard<'static, ()> {
    BLAZER_HOME_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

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

/// Points `HOME` — and `BLAZER_HOME` with it — at a fresh tempdir for the
/// lifetime of the guard, restoring both on Drop (even on panic).
///
/// Memory loading reads `HOME` (`~/.blazer/`, `~/.claude/CLAUDE.md`) and the
/// workspace tree reads `BLAZER_HOME`, so a test that wants to see a note in a
/// prompt has to own both. They share the crate-wide lock with
/// [`blazer_home_guard`], and taking it here means the two guards must not be
/// held at once.
pub(crate) struct HomeGuard {
    _lock: MutexGuard<'static, ()>,
    dir: tempfile::TempDir,
    prev_home: Option<std::ffi::OsString>,
    prev_blazer_home: Option<std::ffi::OsString>,
}

impl HomeGuard {
    fn new() -> Self {
        let lock = BLAZER_HOME_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::TempDir::new().unwrap();
        let prev_home = std::env::var_os("HOME");
        let prev_blazer_home = std::env::var_os("BLAZER_HOME");
        std::env::set_var("HOME", dir.path());
        std::env::set_var("BLAZER_HOME", dir.path());
        Self {
            _lock: lock,
            dir,
            prev_home,
            prev_blazer_home,
        }
    }

    /// The tempdir `HOME` currently points at.
    pub(crate) fn path(&self) -> &std::path::Path {
        self.dir.path()
    }
}

impl Drop for HomeGuard {
    fn drop(&mut self) {
        match self.prev_home.take() {
            Some(v) => std::env::set_var("HOME", v),
            None => std::env::remove_var("HOME"),
        }
        match self.prev_blazer_home.take() {
            Some(v) => std::env::set_var("BLAZER_HOME", v),
            None => std::env::remove_var("BLAZER_HOME"),
        }
    }
}

/// The single entry point every `HOME`-mutating test must use.
pub(crate) fn home_guard() -> HomeGuard {
    HomeGuard::new()
}

/// Points `BLAZER_HOME` at `dir` for as long as `f` runs, holding the crate-wide
/// lock: the same critical section [`blazer_home_guard`] takes, without a
/// tempdir made for the occasion.
///
/// It is how a test stands in for a sibling test that pins the home. The lock
/// is what keeps two pins apart, so a stand-in that skipped it would prove
/// nothing about the reader that is supposed to wait for it.
pub(crate) fn with_blazer_home_pinned<R>(dir: &std::path::Path, f: impl FnOnce() -> R) -> R {
    let _lock = BLAZER_HOME_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let previous = std::env::var_os("BLAZER_HOME");
    std::env::set_var("BLAZER_HOME", dir);
    let out = f();
    match previous {
        Some(value) => std::env::set_var("BLAZER_HOME", value),
        None => std::env::remove_var("BLAZER_HOME"),
    }
    out
}

/// Runs `f` with `BLAZER_HOME` unset, holding the crate-wide lock so no
/// sibling test can set it underneath.
///
/// This is how a test checks what `blazer_dir()` does when nobody pinned it —
/// and the answer must never be the real `~/.blazer`. The previous value is
/// restored on the way out.
pub(crate) fn without_blazer_home<R>(f: impl FnOnce() -> R) -> R {
    let _lock = BLAZER_HOME_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let previous = std::env::var_os("BLAZER_HOME");
    std::env::remove_var("BLAZER_HOME");
    let out = f();
    match previous {
        Some(value) => std::env::set_var("BLAZER_HOME", value),
        None => std::env::remove_var("BLAZER_HOME"),
    }
    out
}

/// One request captured by [`RecordingProvider`].  Keeping the provider
/// instance id beside the input makes routing tests able to distinguish
/// "the right request shape" from "the right provider object".
#[derive(Clone, Debug)]
pub(crate) struct RecordedProviderCall {
    pub(crate) provider_instance_id: String,
    pub(crate) input: ChatInput,
}

/// Network-free provider double for request-routing tests.
///
/// The provider records the complete `ChatInput` synchronously when a stream
/// starts, then emits one deterministic token and `Done`.  It intentionally
/// has no model/config resolution logic: callers choose the instance id and
/// inspect the captured input, which keeps later routing tests focused on the
/// runtime's selection rather than on an HTTP fixture.
pub(crate) struct RecordingProvider {
    pub(crate) instance_id: String,
    pub(crate) calls: Arc<Mutex<Vec<RecordedProviderCall>>>,
    response: String,
}

impl RecordingProvider {
    pub(crate) fn new(instance_id: impl Into<String>) -> Self {
        Self {
            instance_id: instance_id.into(),
            calls: Arc::new(Mutex::new(Vec::new())),
            response: "recorded response".to_string(),
        }
    }

    pub(crate) fn with_response(mut self, response: impl Into<String>) -> Self {
        self.response = response.into();
        self
    }
}

impl LlmProvider for RecordingProvider {
    fn health(&self) -> Pin<Box<dyn Future<Output = anyhow::Result<LlmHealth>> + Send + '_>> {
        Box::pin(async {
            Ok(LlmHealth {
                status: "ok".to_string(),
                slots_idle: None,
                slots_processing: None,
            })
        })
    }

    fn stream_completion(
        &self,
        input: ChatInput,
        _cancel: CancellationToken,
    ) -> mpsc::Receiver<StreamEvent> {
        self.calls
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(RecordedProviderCall {
                provider_instance_id: self.instance_id.clone(),
                input,
            });

        let response = self.response.clone();
        let (tx, rx) = mpsc::channel(4);
        tokio::spawn(async move {
            let _ = tx.send(StreamEvent::Token { content: response }).await;
            let _ = tx
                .send(StreamEvent::Done {
                    tokens_predicted: 0,
                    tokens_evaluated: 0,
                    duration_ms: 0,
                    finish_reason: None,
                })
                .await;
        });
        rx
    }
}
