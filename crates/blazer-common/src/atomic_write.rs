//! Writing a JSON file so no reader sees half of it.
//!
//! Every store of Blazer's own — the connectors, the generation tiers, the
//! permission rules, an exported family — is written the same way: the text
//! goes to a partial file next to the target and a rename puts it in place. A
//! reader either sees the whole old file or the whole new one.
//!
//! The partial file is **the writer's own** (`{name}.json.part.<pid>.<n>`). It
//! used to be one name for everyone, and two writers of the same file — the TUI
//! and the server on the same host, which share `~/.blazer/connectors.json`, or
//! two tests that landed in one directory — took each other's partial away: the
//! second rename found no file and answered `NotFound`, and the switch the
//! person had just made was lost.

use std::sync::atomic::{AtomicU64, Ordering};

/// Writes `text` to `path`, through a partial file of this writer's own.
///
/// The directories above `path` are created if they are not there. A partial
/// file that did not make it to its place is removed on the way out: a failed
/// save leaves nothing behind.
pub fn write_atomically(path: &std::path::Path, text: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let partial = partial_path(path);
    let written = std::fs::write(&partial, text)
        .and_then(|()| std::fs::rename(&partial, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&partial);
    }
    written
}

/// `connectors.json` becomes `connectors.json.part.4242.7`: the pid tells two
/// processes apart, the counter two writers inside one.
fn partial_path(path: &std::path::Path) -> std::path::PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let extension = path
        .extension()
        .map(|extension| extension.to_string_lossy().into_owned())
        .unwrap_or_else(|| "json".to_string());
    path.with_extension(format!(
        "{extension}.part.{}.{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_partial_file_is_the_writers_own() {
        let path = std::path::Path::new("/tmp/x/connectors.json");
        let first = partial_path(path);
        let second = partial_path(path);
        assert_ne!(first, second, "two writes may not share a partial file");
        assert_eq!(
            first.parent(),
            path.parent(),
            "the partial goes next to the file it will become, so the rename stays in one directory"
        );
        let name = first.file_name().unwrap().to_string_lossy().into_owned();
        assert!(
            name.starts_with("connectors.json.part."),
            "the partial keeps the file's name: {name}"
        );
    }

    #[test]
    fn what_is_written_is_what_is_read_back() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("stored.json");
        write_atomically(&path, r#"{"a":1}"#).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), r#"{"a":1}"#);
        let leftovers: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(leftovers, vec!["stored.json".to_string()], "{leftovers:?}");
    }
}
