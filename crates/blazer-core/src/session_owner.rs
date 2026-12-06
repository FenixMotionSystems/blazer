//! Owner lock per session: at most one process runs a session at a time.
//!
//! In direct mode every TUI process runs the sessions it has open. Two
//! processes that both appended to one `conversation.jsonl` would interleave
//! their turns, so a session is owned by whichever process holds the OS lock
//! on `<session dir>/owner.lock`. Other processes open it read-only.
//!
//! The lock is an exclusive `std::fs::File` lock held by the open handle. The
//! OS releases it when the handle is dropped or the process dies, so a crash
//! never leaves a session stuck "in another window" and no heartbeat is needed.
//! The PID and start time written into the file are for display only: the lock
//! is the truth, the text is not.

use std::collections::HashMap;
use std::fs::{File, OpenOptions, TryLockError};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, Weak};

use super::session::now_ts;

pub const OWNER_LOCK_FILE: &str = "owner.lock";

/// What the owner wrote into `owner.lock`. Display only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionOwnerInfo {
    pub pid: u32,
    pub started_at: String,
}

/// A session this process owns. Dropping it releases the lock.
///
/// Cloning it gives another holder of the SAME claim, not a second lock: the
/// session's owner is the process, and one process may open a session in two
/// places (the panel that watches it and the store that writes it). On Windows
/// a second handle to the same file cannot share the first one's lock, so
/// without this a process would lock itself out of its own session.
#[derive(Debug, Clone)]
pub struct SessionOwnerLock {
    entry: Arc<SessionOwnerEntry>,
}

#[derive(Debug)]
struct SessionOwnerEntry {
    /// Never read: this handle is here for the OS lock it holds. Dropping it
    /// would release a session this process still owns, so the field stays.
    #[allow(dead_code)]
    file: File,
    path: PathBuf,
}

/// The paths this process already owns. Weak on purpose: when every handle for
/// a session is gone the OS lock goes with the last one, and the next claim
/// takes it again from scratch.
static OWNED: OnceLock<Mutex<HashMap<PathBuf, Weak<SessionOwnerEntry>>>> = OnceLock::new();

#[derive(Debug)]
pub enum SessionOwnerClaim {
    Owned(SessionOwnerLock),
    /// Another handle holds the lock. The info is `None` when it could not be
    /// read (on Windows the locked region cannot be read from another handle).
    HeldElsewhere(Option<SessionOwnerInfo>),
}

/// Try to take the owner lock of the session stored in `session_dir`.
///
/// Never blocks. The directory must exist; callers create it first when a
/// turn is about to write into it anyway. A path this process already owns is
/// handed back as a second holder of the same claim.
pub fn claim_session_owner(session_dir: &Path) -> std::io::Result<SessionOwnerClaim> {
    let path = session_dir.join(OWNER_LOCK_FILE);
    if let Some(entry) = already_owned(&path) {
        return Ok(SessionOwnerClaim::Owned(SessionOwnerLock { entry }));
    }
    let mut file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(&path)?;
    match file.try_lock() {
        Ok(()) => {
            write_owner_info(&mut file)?;
            let entry = Arc::new(SessionOwnerEntry {
                file,
                path: path.clone(),
            });
            remember_owned(&path, &entry);
            Ok(SessionOwnerClaim::Owned(SessionOwnerLock { entry }))
        }
        Err(TryLockError::WouldBlock) => {
            drop(file);
            Ok(SessionOwnerClaim::HeldElsewhere(read_owner_info(&path)))
        }
        Err(TryLockError::Error(error)) => Err(error),
    }
}

/// This process's live claim on `path`, if it still has one.
fn already_owned(path: &Path) -> Option<Arc<SessionOwnerEntry>> {
    let registry = OWNED.get_or_init(|| Mutex::new(HashMap::new()));
    let mut owned = registry.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    match owned.get(path).and_then(Weak::upgrade) {
        Some(entry) => Some(entry),
        None => {
            owned.remove(path);
            None
        }
    }
}

fn remember_owned(path: &Path, entry: &Arc<SessionOwnerEntry>) {
    let registry = OWNED.get_or_init(|| Mutex::new(HashMap::new()));
    let mut owned = registry.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    owned.insert(path.to_path_buf(), Arc::downgrade(entry));
}

fn write_owner_info(file: &mut File) -> std::io::Result<()> {
    let info = format!("pid={}\nstarted_at={}\n", std::process::id(), now_ts());
    file.set_len(0)?;
    file.seek(SeekFrom::Start(0))?;
    file.write_all(info.as_bytes())?;
    file.flush()
}

/// Whether some handle currently holds the owner lock of `session_dir`.
///
/// A probe: it takes the lock and gives it straight back. In the process that
/// owns the session it also reports `true`, so callers that hold a claim
/// themselves must not ask this question about that session.
pub fn session_owner_is_held(session_dir: &Path) -> std::io::Result<bool> {
    let path = session_dir.join(OWNER_LOCK_FILE);
    if !path.exists() {
        return Ok(false);
    }
    let file = OpenOptions::new().read(true).write(true).open(&path)?;
    match file.try_lock() {
        Ok(()) => {
            let _ = file.unlock();
            Ok(false)
        }
        Err(TryLockError::WouldBlock) => Ok(true),
        Err(TryLockError::Error(error)) => Err(error),
    }
}

impl SessionOwnerLock {
    /// The file this lock lives in.
    pub fn path(&self) -> &Path {
        &self.entry.path
    }
}

fn read_owner_info(path: &Path) -> Option<SessionOwnerInfo> {
    let mut text = String::new();
    File::open(path).ok()?.read_to_string(&mut text).ok()?;
    let mut pid = None;
    let mut started_at = None;
    for line in text.lines() {
        if let Some(value) = line.strip_prefix("pid=") {
            pid = value.trim().parse::<u32>().ok();
        } else if let Some(value) = line.strip_prefix("started_at=") {
            started_at = Some(value.trim().to_string());
        }
    }
    Some(SessionOwnerInfo {
        pid: pid?,
        started_at: started_at.unwrap_or_default(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_process_shares_its_own_claim_and_drops_it_with_the_last_handle() {
        let dir = tempfile::tempdir().unwrap();
        let first = match claim_session_owner(dir.path()).unwrap() {
            SessionOwnerClaim::Owned(lock) => lock,
            other => panic!("first claim must own the session, got {other:?}"),
        };

        // A second claim from the same process is the same owner: the panel
        // that watches a session and the store that writes it are one process,
        // and on Windows a second handle cannot share the first one's lock.
        let second = match claim_session_owner(dir.path()).unwrap() {
            SessionOwnerClaim::Owned(lock) => lock,
            other => panic!("the same process keeps its own session, got {other:?}"),
        };
        assert!(session_owner_is_held(dir.path()).unwrap());

        drop(first);
        assert!(
            session_owner_is_held(dir.path()).unwrap(),
            "one handle is still open"
        );
        drop(second);

        assert!(!session_owner_is_held(dir.path()).unwrap());
        assert!(matches!(
            claim_session_owner(dir.path()).unwrap(),
            SessionOwnerClaim::Owned(_)
        ));
    }

    #[test]
    fn a_session_nobody_claimed_is_not_held() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!session_owner_is_held(dir.path()).unwrap());
    }

    /// The half a unit test CAN put a real lock behind: another handle — which
    /// is exactly what another process looks like to the OS — keeps the
    /// session, and the claim says so. The handover itself, with a second
    /// process that really takes it over, is `tui::app_local_take`'s test.
    ///
    /// Who holds it is only readable on Unix: a Windows lock is a lock on the
    /// bytes, and another handle cannot read the region it locked, so
    /// `owner.lock` is written for the holder's machine and nobody else's. The
    /// refusal itself — `HeldElsewhere` — is the same on both.
    #[test]
    fn a_lock_another_handle_holds_is_reported_with_who_and_since_when() {
        let dir = tempfile::tempdir().unwrap();
        let lock_path = dir.path().join(OWNER_LOCK_FILE);
        std::fs::write(&lock_path, "pid=4242\nstarted_at=2026-12-02T09:12:00+00:00\n").unwrap();

        let other = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&lock_path)
            .unwrap();
        other.try_lock().expect("the other window holds it");

        match claim_session_owner(dir.path()).unwrap() {
            SessionOwnerClaim::HeldElsewhere(info) => {
                #[cfg(unix)]
                {
                    let info = info.expect("a foreign lock's pid and start time are readable");
                    assert_eq!(info.pid, 4242);
                    assert_eq!(info.started_at, "2026-12-02T09:12:00+00:00");
                }
                #[cfg(not(unix))]
                assert!(
                    info.is_none(),
                    "the locked region cannot be read from another handle: {info:?}"
                );
            }
            other => panic!("a foreign lock must be reported, got {other:?}"),
        }
        assert!(session_owner_is_held(dir.path()).unwrap());

        drop(other);
        assert!(
            matches!(
                claim_session_owner(dir.path()).unwrap(),
                SessionOwnerClaim::Owned(_)
            ),
            "the window that lets go leaves the lock free"
        );
    }
}
