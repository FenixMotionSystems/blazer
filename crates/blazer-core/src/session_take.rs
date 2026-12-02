//! D2 — `/take` between two windows of the same machine.
//!
//! A session has one owner and the rest are spectators (D1). Inside one
//! computer the hand-over is a file and the owner lock, and nothing else: the
//! window that watches leaves `owner.request` in the session folder, the owner
//! sees it on its next turn of the loop, stops what it is doing, lets go of the
//! lock and becomes a spectator; the window that asked picks the lock up and
//! re-reads the session from disk.
//!
//! Two files and an OS lock is the simplest mechanism that behaves the same on
//! Linux and on Windows: both platforms have file locks (D1 already relies on
//! them) and neither needs a socket, a port or a daemon. A process that dies
//! mid-hand-over leaves the lock free and the request file behind, and the next
//! window that asks overwrites it. The handover end to end — two real
//! processes, one letting go while the other takes the lock — is
//! `blazer-client`'s `tui::app_local_take` test; a unit test here can only fake
//! the second window, and a fake one proved nothing (review lote 35, point 2.8).
//!
//! Nothing about the work is copied: the transcript is on disk, one entry per
//! step, flushed as each step lands. The window that lets go does so after its
//! turn is stopped, so the new owner reads a finished file — no step is lost and
//! none is read twice.

use std::path::Path;

use serde::{Deserialize, Serialize};

/// The request file, inside the session folder next to `owner.lock`.
pub const OWNER_REQUEST_FILE: &str = "owner.request";

/// Who is asking for the session and when. Display and identity only: the
/// request is not a lock, and the truth is still the owner lock.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnerRequest {
    pub pid: u32,
    pub requested_at: String,
}

/// Leave a request for the window that owns `session_dir`.
pub fn request_control(session_dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(session_dir)?;
    let request = OwnerRequest {
        pid: std::process::id(),
        requested_at: super::session::now_ts(),
    };
    let body = serde_json::to_vec(&request).unwrap_or_default();
    std::fs::write(session_dir.join(OWNER_REQUEST_FILE), body)
}

/// A request left by ANOTHER window, if there is one.
///
/// This process's own request is not one: a window that owns the session and
/// asks for it would otherwise hand it to itself.
pub fn another_window_asks_for_control(session_dir: &Path) -> Option<OwnerRequest> {
    let raw = std::fs::read(session_dir.join(OWNER_REQUEST_FILE)).ok()?;
    let request: OwnerRequest = serde_json::from_slice(&raw).ok()?;
    (request.pid != std::process::id()).then_some(request)
}

/// The request has been answered (or gave up): take it away, so the next
/// window that owns the session is not handed it by a stale file.
pub fn clear_request(session_dir: &Path) {
    let _ = std::fs::remove_file(session_dir.join(OWNER_REQUEST_FILE));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_is_written_read_and_taken_away() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path()).unwrap();

        assert!(another_window_asks_for_control(dir.path()).is_none());

        request_control(dir.path()).unwrap();
        assert!(
            another_window_asks_for_control(dir.path()).is_none(),
            "this window's own request is not somebody asking"
        );

        // Another window's request: a pid that is not this process.
        let foreign = serde_json::to_vec(&OwnerRequest {
            pid: 0,
            requested_at: "2026-12-01T16:00:00Z".into(),
        })
        .unwrap();
        std::fs::write(dir.path().join(OWNER_REQUEST_FILE), foreign).unwrap();
        let request = another_window_asks_for_control(dir.path()).expect("the request is read");
        assert_eq!(request.pid, 0);
        assert_eq!(request.requested_at, "2026-12-01T16:00:00Z");

        clear_request(dir.path());
        assert!(another_window_asks_for_control(dir.path()).is_none());
    }
}
