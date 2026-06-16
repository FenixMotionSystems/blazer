//! Persistent on-disk log of tool outputs.
//!
//! Every tool execution writes its full output (stdout + stderr or its result
//! string) to a stable path on disk so the user can `tail -f` from another
//! terminal, the web UI can serve them, and the user can grep through past
//! outputs. Persists across reboots.
//!
//! Path scheme: `~/.blazer/sessions/<session_id>/tool_outputs/<tool_call_id>.txt`
//!
//! Per-session FIFO cap of [`SESSION_OUTPUT_CAP_BYTES`] enforced by deleting
//! the oldest files (by mtime) when a write would exceed it.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::SystemTime;

use anyhow::{anyhow, Context, Result};

/// Maximum total size (bytes) of a single session's `tool_outputs/` directory.
pub const SESSION_OUTPUT_CAP_BYTES: u64 = 50 * 1024 * 1024;

/// Optional override for the base directory (defaults to `$HOME/.blazer`).
/// Used by tests via [`set_base_dir_for_tests`]; production code leaves it
/// unset and falls back to the home directory.
static BASE_DIR_OVERRIDE: OnceLock<std::sync::Mutex<Option<PathBuf>>> = OnceLock::new();

fn base_override_slot() -> &'static std::sync::Mutex<Option<PathBuf>> {
    BASE_DIR_OVERRIDE.get_or_init(|| std::sync::Mutex::new(None))
}

/// Override the base directory. Tests only.
#[doc(hidden)]
pub fn set_base_dir_for_tests(dir: Option<PathBuf>) {
    let slot = base_override_slot();
    let mut guard = slot.lock().unwrap_or_else(|e| e.into_inner());
    *guard = dir;
}

fn base_dir() -> Result<PathBuf> {
    let slot = base_override_slot();
    if let Some(p) = slot.lock().unwrap_or_else(|e| e.into_inner()).clone() {
        return Ok(p);
    }
    let home = dirs::home_dir()
        .or_else(|| std::env::var_os("HOME").map(PathBuf::from))
        .ok_or_else(|| anyhow!("Cannot determine home directory"))?;
    Ok(home.join(".blazer"))
}

/// Returns the `tool_outputs/` directory path for the given session.
/// Keep only filename-safe characters so a provider-supplied `tool_call_id` (or
/// `session_id`) can't traverse out of the session directory via `/` or `..`.
/// Tool-call ids from a malicious/compromised provider are otherwise written
/// straight into a path. Legit ids (uuids, `call_*`) are unchanged.
fn sanitize_id_component(s: &str) -> String {
    let cleaned: String = s
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.is_empty() {
        "unnamed".to_string()
    } else {
        cleaned
    }
}

pub fn output_dir(session_id: &str) -> PathBuf {
    // Fall back to a sensible path even if the home cannot be resolved; this
    // keeps the signature infallible for callers that only need the path.
    base_dir()
        .unwrap_or_else(|_| PathBuf::from("."))
        .join("sessions")
        .join(sanitize_id_component(session_id))
        .join("tool_outputs")
}

fn tool_file_path(session_id: &str, tool_call_id: &str) -> PathBuf {
    output_dir(session_id).join(format!("{}.txt", sanitize_id_component(tool_call_id)))
}

fn ensure_dir(dir: &Path) -> Result<()> {
    fs::create_dir_all(dir).with_context(|| format!("creating tool output dir {}", dir.display()))
}

/// Write the full output of a synchronous tool. Overwrites any previous file
/// for this `tool_call_id`. Enforces the per-session cap *after* writing.
pub fn write_tool_output(session_id: &str, tool_call_id: &str, content: &str) -> Result<()> {
    let path = tool_file_path(session_id, tool_call_id);
    if let Some(parent) = path.parent() {
        ensure_dir(parent)?;
    }
    let mut f = fs::File::create(&path)
        .with_context(|| format!("creating tool output file {}", path.display()))?;
    f.write_all(content.as_bytes())
        .with_context(|| format!("writing tool output to {}", path.display()))?;
    f.flush().ok();
    drop(f);
    enforce_session_cap(session_id, SESSION_OUTPUT_CAP_BYTES)?;
    Ok(())
}

/// Append a chunk to the streaming output file for `tool_call_id`. Creates the
/// file if it does not yet exist. Enforces the per-session cap after writing.
pub fn append_tool_output(session_id: &str, tool_call_id: &str, chunk: &str) -> Result<()> {
    let path = tool_file_path(session_id, tool_call_id);
    if let Some(parent) = path.parent() {
        ensure_dir(parent)?;
    }
    let mut f = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .with_context(|| format!("opening tool output file {}", path.display()))?;
    f.write_all(chunk.as_bytes())
        .with_context(|| format!("appending to tool output {}", path.display()))?;
    f.flush().ok();
    drop(f);
    enforce_session_cap(session_id, SESSION_OUTPUT_CAP_BYTES)?;
    Ok(())
}

/// Enforce a FIFO cap on the total bytes stored in the session's
/// `tool_outputs/` directory. Deletes the oldest files (by mtime) until the
/// total is <= `max_bytes`. No-op if the directory does not exist.
pub fn enforce_session_cap(session_id: &str, max_bytes: u64) -> Result<()> {
    let dir = output_dir(session_id);
    if !dir.exists() {
        return Ok(());
    }

    let mut files: Vec<(PathBuf, SystemTime, u64)> = Vec::new();
    for entry in
        fs::read_dir(&dir).with_context(|| format!("reading tool output dir {}", dir.display()))?
    {
        let entry = match entry {
            Ok(e) => e,
            Err(_) => continue,
        };
        let path = entry.path();
        let meta = match entry.metadata() {
            Ok(m) => m,
            Err(_) => continue,
        };
        if !meta.is_file() {
            continue;
        }
        let mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        files.push((path, mtime, meta.len()));
    }

    let mut total: u64 = files.iter().map(|(_, _, s)| *s).sum();
    if total <= max_bytes {
        return Ok(());
    }

    // Oldest first.
    files.sort_by(|a, b| a.1.cmp(&b.1));

    for (path, _, size) in files {
        if total <= max_bytes {
            break;
        }
        if fs::remove_file(&path).is_ok() {
            total = total.saturating_sub(size);
        }
    }

    Ok(())
}

/// Remove the entire `tool_outputs/` subdir for a session. Used when the
/// session is deleted. No-op if the directory does not exist.
pub fn cleanup_session(session_id: &str) -> Result<()> {
    let dir = output_dir(session_id);
    if !dir.exists() {
        return Ok(());
    }
    fs::remove_dir_all(&dir).with_context(|| format!("removing tool output dir {}", dir.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread::sleep;
    use std::time::Duration;
    use tempfile::TempDir;

    /// Mutex to serialize tests that mutate the global base dir override.
    fn test_lock() -> &'static std::sync::Mutex<()> {
        static LOCK: OnceLock<std::sync::Mutex<()>> = OnceLock::new();
        LOCK.get_or_init(|| std::sync::Mutex::new(()))
    }

    struct BaseGuard {
        _lock: std::sync::MutexGuard<'static, ()>,
        _tmp: TempDir,
    }

    impl BaseGuard {
        fn new() -> Self {
            let lock = test_lock().lock().unwrap_or_else(|e| e.into_inner());
            let tmp = TempDir::new().expect("tempdir");
            set_base_dir_for_tests(Some(tmp.path().to_path_buf()));
            Self {
                _lock: lock,
                _tmp: tmp,
            }
        }
    }

    impl Drop for BaseGuard {
        fn drop(&mut self) {
            set_base_dir_for_tests(None);
        }
    }

    #[test]
    fn malicious_tool_id_cannot_escape_session_dir() {
        let _g = BaseGuard::new();
        let session = "sess-escape";
        // A compromised provider returns a traversal-laden tool-call id.
        write_tool_output(session, "../../../../etc/evil", "x").expect("write ok");
        let dir = output_dir(session);
        // The write must land inside the session's tool_outputs dir.
        let entries: Vec<_> = fs::read_dir(&dir).unwrap().filter_map(|e| e.ok()).collect();
        assert_eq!(
            entries.len(),
            1,
            "exactly one sanitized file in the session dir"
        );
        let name = entries[0].file_name().to_string_lossy().to_string();
        assert!(
            !name.contains('/') && !name.contains("..") && name.ends_with(".txt"),
            "tool-call id must be sanitized to a flat filename, got {name}"
        );
    }

    #[test]
    fn write_creates_file_and_dirs() {
        let _g = BaseGuard::new();
        let session = "session-write";
        let tool = "tool-1";
        write_tool_output(session, tool, "hello world").expect("write ok");
        let path = output_dir(session).join(format!("{}.txt", tool));
        assert!(path.exists(), "file should exist at {}", path.display());
        let content = fs::read_to_string(&path).unwrap();
        assert_eq!(content, "hello world");
    }

    #[test]
    fn append_extends_file() {
        let _g = BaseGuard::new();
        let session = "session-append";
        let tool = "tool-2";
        append_tool_output(session, tool, "first ").expect("append 1");
        append_tool_output(session, tool, "second").expect("append 2");
        let path = output_dir(session).join(format!("{}.txt", tool));
        let content = fs::read_to_string(&path).unwrap();
        assert_eq!(content, "first second");
    }

    #[test]
    fn enforce_cap_evicts_oldest() {
        let _g = BaseGuard::new();
        let session = "session-cap";

        // Write three files, each 1 KiB. Cap at 2 KiB → oldest should go.
        let chunk = "x".repeat(1024);
        write_tool_output(session, "a", &chunk).expect("write a");
        sleep(Duration::from_millis(20));
        write_tool_output(session, "b", &chunk).expect("write b");
        sleep(Duration::from_millis(20));
        write_tool_output(session, "c", &chunk).expect("write c");

        enforce_session_cap(session, 2 * 1024).expect("enforce ok");

        let dir = output_dir(session);
        let remaining: Vec<String> = fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            !remaining.contains(&"a.txt".to_string()),
            "oldest (a.txt) should have been evicted; remaining: {:?}",
            remaining
        );
        assert!(remaining.contains(&"c.txt".to_string()));
    }

    #[test]
    fn cleanup_removes_dir() {
        let _g = BaseGuard::new();
        let session = "session-cleanup";
        write_tool_output(session, "t", "data").expect("write");
        let dir = output_dir(session);
        assert!(dir.exists());
        cleanup_session(session).expect("cleanup ok");
        assert!(!dir.exists(), "dir should be gone after cleanup");
        // Idempotent: second call should not error.
        cleanup_session(session).expect("cleanup again ok");
    }

    #[test]
    fn enforce_cap_idempotent() {
        let _g = BaseGuard::new();
        let session = "session-idem";
        let chunk = "y".repeat(512);
        write_tool_output(session, "a", &chunk).expect("write a");
        write_tool_output(session, "b", &chunk).expect("write b");

        // Cap is generous → nothing evicted, and calling twice is fine.
        enforce_session_cap(session, 10 * 1024).expect("enforce 1");
        enforce_session_cap(session, 10 * 1024).expect("enforce 2");

        let dir = output_dir(session);
        let count = fs::read_dir(&dir).unwrap().count();
        assert_eq!(count, 2);
    }

    #[test]
    fn enforce_cap_no_dir_is_ok() {
        let _g = BaseGuard::new();
        // Never wrote anything → directory does not exist; must not error.
        enforce_session_cap("ghost-session", 1024).expect("enforce empty");
    }
}
