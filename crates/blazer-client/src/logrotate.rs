//! Log rotation for the TUI's file logger.
//!
//! The TUI logs at `debug` by default into `~/.blazer/tui.log`, which grows
//! unbounded (observed at 488MB after a few weeks of agentic sessions).
//! Rotating keeps at most one previous generation around, capping disk usage at
//! roughly 2× the threshold without pulling in a rolling-file dependency or
//! complicating the hot write path.

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// How often the writer looks at the size of the file it is appending to.
/// `fstat` on an open handle, so this is cheap; a session can be open for days
/// and the whole point is that the file must not.
const CHECK_EVERY: Duration = Duration::from_secs(5);

/// If `path` is larger than `max_bytes`, rename it to `<path>.1` (replacing
/// any previous backup) so the caller starts a fresh file. Errors are
/// swallowed — logging must never block the TUI from starting.
pub fn rotate_if_large(path: &Path, max_bytes: u64) {
    let Ok(meta) = std::fs::metadata(path) else {
        return; // missing file: nothing to rotate
    };
    if meta.len() <= max_bytes {
        return;
    }
    let mut backup = path.as_os_str().to_owned();
    backup.push(".1");
    let _ = std::fs::rename(path, PathBuf::from(backup));
}

/// The tracing layer's file writer, which owns the file rather than opening it
/// once at startup. Rotation used to happen only on the way in, so a session
/// left open for a day still wrote a day's worth of debug into one file.
pub struct RotatingLogWriter {
    state: Mutex<RotatingState>,
}

struct RotatingState {
    file: std::fs::File,
    path: PathBuf,
    max_bytes: u64,
    check_every: Duration,
    checked_at: Instant,
}

impl RotatingLogWriter {
    /// Open `path` for appending, rotating it first if the previous run left it
    /// over the limit.
    pub fn open(path: impl AsRef<Path>, max_bytes: u64) -> io::Result<Self> {
        Self::open_checking_every(path, max_bytes, CHECK_EVERY)
    }

    /// Same, with the size check cadence spelled out: the tests cannot wait
    /// five seconds between writes.
    pub fn open_checking_every(
        path: impl AsRef<Path>,
        max_bytes: u64,
        check_every: Duration,
    ) -> io::Result<Self> {
        let path = path.as_ref().to_path_buf();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        rotate_if_large(&path, max_bytes);
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)?;
        Ok(Self {
            state: Mutex::new(RotatingState {
                file,
                path,
                max_bytes,
                check_every,
                checked_at: Instant::now(),
            }),
        })
    }
}

impl RotatingState {
    /// Rotate when the file we hold has grown past the limit.
    ///
    /// The size comes from `fstat` on the handle we already have, so the hot
    /// write path does no path lookup and no open; the check itself is bounded
    /// to once per `check_every`. The rename leaves this handle on the old
    /// inode, so the file is reopened right after it: what was written up to
    /// here stays in `.1` and the next byte lands in a fresh `tui.log`.
    fn rotate_if_large_now(&mut self) {
        if self.checked_at.elapsed() < self.check_every {
            return;
        }
        self.checked_at = Instant::now();
        let Ok(meta) = self.file.metadata() else {
            return;
        };
        if meta.len() <= self.max_bytes {
            return;
        }
        let mut backup = self.path.as_os_str().to_owned();
        backup.push(".1");
        if std::fs::rename(&self.path, PathBuf::from(backup)).is_err() {
            return;
        }
        if let Ok(fresh) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
        {
            self.file = fresh;
        }
    }
}

impl Write for RotatingState {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.rotate_if_large_now();
        self.file.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

/// One log event holds the lock from its first byte to its last, exactly as the
/// `Mutex<File>` it replaces did.
pub struct RotatingLogGuard<'a> {
    state: std::sync::MutexGuard<'a, RotatingState>,
}

impl Write for RotatingLogGuard<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.state.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.state.flush()
    }
}

impl<'a> tracing_subscriber::fmt::writer::MakeWriter<'a> for RotatingLogWriter {
    type Writer = RotatingLogGuard<'a>;

    fn make_writer(&'a self) -> Self::Writer {
        RotatingLogGuard {
            state: self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_dir() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("blazer-logrotate-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// What the tracing layer does with one event, without a subscriber.
    fn write_event(writer: &RotatingLogWriter, bytes: &[u8]) {
        use tracing_subscriber::fmt::writer::MakeWriter;
        let mut guard = writer.make_writer();
        guard.write_all(bytes).unwrap();
        guard.flush().unwrap();
    }

    #[test]
    fn rotates_oversized_log_to_backup() {
        let dir = tmp_dir();
        let log = dir.join("tui.log");
        std::fs::write(&log, vec![b'x'; 100]).unwrap();

        rotate_if_large(&log, 10);

        assert!(!log.exists(), "oversized log must be moved away");
        let backup = dir.join("tui.log.1");
        assert_eq!(std::fs::metadata(&backup).unwrap().len(), 100);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn keeps_small_log_in_place() {
        let dir = tmp_dir();
        let log = dir.join("tui.log");
        std::fs::write(&log, b"small").unwrap();

        rotate_if_large(&log, 1024);

        assert!(log.exists(), "small log must not be rotated");
        assert!(!dir.join("tui.log.1").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn replaces_previous_backup() {
        let dir = tmp_dir();
        let log = dir.join("tui.log");
        let backup = dir.join("tui.log.1");
        std::fs::write(&log, vec![b'n'; 50]).unwrap();
        std::fs::write(&backup, b"old backup").unwrap();

        rotate_if_large(&log, 10);

        assert_eq!(std::fs::metadata(&backup).unwrap().len(), 50);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn missing_file_is_a_noop() {
        let dir = tmp_dir();
        rotate_if_large(&dir.join("does-not-exist.log"), 10);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The session writes more than the limit while it is open. Closing and
    /// reopening the TUI is not a rotation policy.
    #[test]
    fn a_log_that_grows_during_the_session_is_rotated() {
        let dir = tmp_dir();
        let log = dir.join("tui.log");
        let writer = RotatingLogWriter::open_checking_every(&log, 16, Duration::ZERO).unwrap();

        write_event(&writer, b"a line long enough to pass the limit\n");
        write_event(&writer, b"next\n");

        let backup = dir.join("tui.log.1");
        assert_eq!(
            std::fs::metadata(&backup).map(|m| m.len()).unwrap_or(0),
            37,
            "the grown log goes to .1"
        );
        assert_eq!(
            std::fs::read_to_string(&log).unwrap(),
            "next\n",
            "and the session keeps writing into a fresh file"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
