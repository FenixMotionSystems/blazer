//! Another TUI window, for tests: a real OS process that holds a session's
//! owner lock the way a second window does.
//!
//! The lock is reentrant inside one process (the panel and the agent's store
//! may hold one session through two handles), so a claim taken by the test
//! process itself would be shared, not refused. The holder must be a process
//! of its own. This mirrors the core's `owner_lock_tests` holder.

use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use blazer_core::session_owner::{session_owner_is_held, OWNER_LOCK_FILE};

/// The process holding the lock. Killing it on drop releases the lock.
pub(crate) struct OtherWindow(Child);

impl OtherWindow {
    /// Starts the holder for the session in `session_dir` and returns once the
    /// lock is really taken.
    pub(crate) fn holding(session_dir: &Path) -> Self {
        std::fs::create_dir_all(session_dir).expect("the session directory");
        let window = OtherWindow(spawn_holder(&session_dir.join(OWNER_LOCK_FILE)));
        let deadline = Instant::now() + Duration::from_secs(10);
        while !session_owner_is_held(session_dir).expect("the lock can be probed") {
            assert!(Instant::now() < deadline, "the other process never took the lock");
            std::thread::sleep(Duration::from_millis(20));
        }
        window
    }
}

impl Drop for OtherWindow {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// `flock` takes the same lock the claim takes. The shell hands its descriptor
/// to `sleep` and execs it, so this is ONE process: killing it releases the
/// lock.
#[cfg(unix)]
fn spawn_holder(lock: &Path) -> Child {
    Command::new("sh")
        .arg("-c")
        .arg(format!(
            "exec 9>'{}'; flock -x 9; exec sleep 60",
            lock.display()
        ))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("flock is available")
}

/// Windows: the lock is a byte-range lock on the file, the same one
/// `File::try_lock` takes there, held by a PowerShell process.
///
/// Not "open with no sharing": a file opened `FileShare.None` cannot be opened
/// by anybody else at all, and every caller probes the lock by opening the file
/// (`session_owner_is_held`), so the probe failed with a sharing violation
/// instead of answering "another window has it". Locking byte 0 is enough: the
/// claim locks the whole file and the two ranges overlap.
#[cfg(windows)]
fn spawn_holder(lock: &Path) -> Child {
    Command::new("powershell")
        .arg("-NoProfile")
        .arg("-Command")
        .arg(format!(
            "$f=[System.IO.File]::Open('{}','OpenOrCreate','ReadWrite','ReadWrite'); $f.Lock(0,1); Start-Sleep -Seconds 60",
            lock.display()
        ))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("powershell is available")
}
