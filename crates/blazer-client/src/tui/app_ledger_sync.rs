//! Handing this machine's spending over to the server, from the TUI.
//!
//! The trip itself lives in `blazer_common::ledger_upload` (the headless host
//! makes the same one). What belongs here is when the TUI does it and what it
//! says about it:
//!
//! * **When there is a server.** With a server configured and reachable, what
//!   is pending goes up on `/cost` and on `/status`, and again after each turn
//!   — a turn is exactly when new calls appear. With no server, the local book
//!   is all there is, as it always was.
//! * **Once per process, not once per call.** A tick that runs every second
//!   must not ask the server every second; the upload is started when there is
//!   a reason to believe something is pending, and the answer is remembered.
//!
//! The bookkeeping that makes a repeat harmless is in the server (a union by
//! id) and in the cursor (`~/.blazer/ledger/.uploaded`), so nothing here needs
//! to remember which calls it sent.

use super::*;
use blazer_common::ledger_upload::{self, UploadOutcome};

/// What the last trip said, for the screens that want to report it.
#[derive(Clone, Debug, Default)]
pub struct LedgerSyncState {
    /// `Some` once a trip has answered.
    pub last: Option<UploadOutcome>,
    /// A trip is in flight: another one waits rather than piling up.
    pub running: bool,
}

/// The shared cell a background trip writes its answer into. A plain
/// `Arc<Mutex<…>>` so an `App` clone does not need to be `Send`-owning.
pub type LedgerSyncHandle = std::sync::Arc<std::sync::Mutex<LedgerSyncState>>;

impl App {
    /// A handle a detached task can hold, so the answer outlives `&self`.
    fn ledger_sync_handle(&self) -> LedgerSyncHandle {
        std::sync::Arc::clone(&self.ledger_sync)
    }
}

impl App {
    /// Where this machine's ledger lives, and where the cursor goes with it.
    fn ledger_upload_dir() -> Option<std::path::PathBuf> {
        blazer_common::ledger::default_dir()
    }

    /// Start handing pending calls to the server, if there is one and nothing
    /// is already in flight.
    ///
    /// Silent when there is no server: that is the normal direct-mode case and
    /// deserves no notice. The answer is kept on `App` for the screens.
    pub(super) fn start_ledger_upload(&mut self) {
        if self
            .ledger_sync
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .running
        {
            return;
        }
        let (Some(dir), Some(ledger)) =
            (Self::ledger_upload_dir(), blazer_common::ledger::active())
        else {
            return;
        };
        // Nothing new since last time: do not even make the request.
        let cursor = ledger_upload::read_cursor(&dir);
        if ledger_upload::pending(&ledger, cursor.as_deref(), 1).is_empty() {
            return;
        }
        let url = self
            .connection_snapshot
            .server_url
            .as_deref()
            .map(str::trim)
            .filter(|url| !url.is_empty())
            .map(str::to_string);
        // Only an address this installation actually names: `resolved_server_url`
        // would invent `http://localhost:8080`, and uploading spending to a
        // server nobody configured is worse than keeping it here.
        let Some(url) = url else {
            return;
        };
        let token = self.server_api_token_snapshot();
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        self.ledger_sync
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .running = true;
        let state = self.ledger_sync_handle();
        handle.spawn(async move {
            let outcome =
                ledger_upload::upload_pending(&url, token.as_deref(), &dir, ledger_upload::BATCH)
                    .await;
            if outcome.is_failure() {
                tracing::warn!(
                    target: "blazer::ledger",
                    ?outcome,
                    "could not hand this machine's spending to the server"
                );
            }
            let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
            guard.running = false;
            guard.last = Some(outcome);
        });
    }

    /// The last answer, when there is one.
    pub(super) fn ledger_sync_last(&self) -> Option<UploadOutcome> {
        self.ledger_sync
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .last
            .clone()
    }
}

#[cfg(test)]
mod tests {
    use blazer_common::ledger_upload::UploadOutcome;

    /// What each answer means for the person, as the screens need to say it:
    /// a successful trip is silent, a problem is not.
    #[test]
    fn only_a_failed_trip_is_something_to_report() {
        assert!(!UploadOutcome::NoServer.is_failure());
        assert!(!UploadOutcome::NothingPending.is_failure());
        assert!(!UploadOutcome::Uploaded {
            entries: 3,
            batches: 1
        }
        .is_failure());
        assert!(!UploadOutcome::ServerLedgerOff.is_failure());
        assert!(UploadOutcome::Failed {
            why: "no route to host".into(),
            entries_uploaded: 0
        }
        .is_failure());
    }
}
