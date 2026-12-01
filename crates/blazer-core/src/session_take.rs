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
//! window that asks overwrites it.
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
    use crate::{session_dir, SessionEntry, SessionStore};

    fn entry(text: &str) -> SessionEntry {
        SessionEntry::User {
            content: text.to_string(),
            ts: crate::session::now_ts(),
            kind: None,
        }
    }

    fn users(store: &SessionStore) -> Vec<String> {
        store
            .load()
            .unwrap()
            .into_iter()
            .filter_map(|entry| match entry {
                SessionEntry::User { content, .. } => Some(content),
                _ => None,
            })
            .collect()
    }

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

    /// The design's test: asking for the control with a turn under way stops
    /// it, and no step is lost or read twice. The turn's steps are the session
    /// entries the owner flushed before letting go; the new owner re-reads the
    /// file and continues from it.
    #[test]
    fn taking_control_mid_work_neither_loses_nor_duplicates_a_step() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        let session = "two-windows";
        let sd = session_dir(base, session);
        std::fs::create_dir_all(&sd).unwrap();

        // The owner: one step finished and flushed while the turn was running.
        let mut owner = SessionStore::new_in_dir(base, session).unwrap();
        owner.append(&entry("paso 1")).unwrap();

        // The other window asks; the owner sees it on its next loop turn.
        let other = serde_json::to_vec(&OwnerRequest {
            pid: 0,
            requested_at: "2026-12-01T16:00:00Z".into(),
        })
        .unwrap();
        std::fs::write(sd.join(OWNER_REQUEST_FILE), other).unwrap();
        assert!(another_window_asks_for_control(&sd).is_some());

        // The owner stops the turn (the TUI's `abandon_active_turn` keeps what
        // the turn already did), drops the lock and turns the request down.
        drop(owner);
        clear_request(&sd);

        // The window that asked picks the lock up and continues from disk.
        let mut next = SessionStore::new_in_dir(base, session).unwrap();
        next.append(&entry("paso 2")).unwrap();

        let reader = SessionStore::new_in_dir(base, session).unwrap();
        assert_eq!(
            users(&reader),
            vec!["paso 1".to_string(), "paso 2".to_string()],
            "every step exactly once, in the order it happened"
        );
    }
}
