//! Did the file change since we last looked?
//!
//! The cheap half of every live reload in Blazer. The server asks before it
//! resolves a provider (`providers.json`) and the TUI asks once a second for
//! `client.toml`; both want the same answer from the same four lines, so the
//! answer lives here instead of in each of them.
//!
//! Size and mtime, not a hash: reading the file to decide whether to read the
//! file is the cost this avoids. Two identical stamps mean "probably the same
//! bytes"; a save that preserves both — an `mv` of a copy with the same length
//! in the same second — would fool it, and the next real edit fixes it.

/// What "the file as we last saw it" is made of: its length and its
/// modification time.
pub type FileStamp = (u64, std::time::SystemTime);

/// Size and mtime of a file, or `None` when it does not exist.
///
/// A directory is `None` too: this answers for files, and a directory's mtime
/// says nothing about what is in it.
pub fn file_stamp(path: &std::path::Path) -> Option<FileStamp> {
    let meta = std::fs::metadata(path).ok().filter(|meta| meta.is_file())?;
    Some((meta.len(), meta.modified().unwrap_or(std::time::UNIX_EPOCH)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_file_has_no_stamp() {
        let dir = tempfile::TempDir::new().unwrap();
        assert_eq!(file_stamp(&dir.path().join("nothing.toml")), None);
    }

    #[test]
    fn a_directory_has_no_stamp() {
        let dir = tempfile::TempDir::new().unwrap();
        assert_eq!(
            file_stamp(dir.path()),
            None,
            "a directory is not a file we could re-read"
        );
    }

    #[test]
    fn the_same_file_answers_the_same_stamp() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("client.toml");
        std::fs::write(&path, "[ui]\ntheme = \"default\"\n").unwrap();
        let first = file_stamp(&path).expect("a file that exists has a stamp");
        assert_eq!(
            file_stamp(&path),
            Some(first),
            "two looks at an untouched file agree"
        );
    }

    #[test]
    fn saving_the_file_moves_the_stamp() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("client.toml");
        std::fs::write(&path, "[ui]\ntheme = \"default\"\n").unwrap();
        let before = file_stamp(&path);
        std::thread::sleep(std::time::Duration::from_millis(5));
        std::fs::write(&path, "[ui]\ntheme = \"latte\"\n").unwrap();
        assert_ne!(before, file_stamp(&path), "the edit has to be visible");
    }
}
