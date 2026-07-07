//! Startup log rotation for the TUI's file logger.
//!
//! The TUI logs at `debug` by default into `~/.blazer/tui.log`, which grows
//! unbounded (observed at 488MB after a few weeks of agentic sessions).
//! Rotating at startup keeps at most one previous generation around, capping
//! disk usage at roughly 2× the threshold without pulling in a rolling-file
//! dependency or complicating the hot write path.

use std::path::Path;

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
    let _ = std::fs::rename(path, std::path::PathBuf::from(backup));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_dir() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("blazer-logrotate-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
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
}
