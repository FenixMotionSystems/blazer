//! Where the maintainer's own documents live.
//!
//! Three things used to sit inside `docs/`, which is the tree that is
//! published: the pending-fixes notebook, the roadmap and the archive of old
//! plans (119 copies of them). Javiju decided on 03-12 that they belong to the
//! private repository, and that nothing here points at them any more.
//!
//! These tests are the sweep the decision asks for: they fail if one of the
//! three comes back, and they fail if any file still names it. Compiled only
//! under `cfg(test)`, like `test_support`.

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    /// The three documents that left, as this repository used to name them.
    const PRIVATE_PATHS: &[&str] = &[
        "docs/PENDING_FIXES.md",
        "docs/superpowers/ROADMAP.md",
        "docs/organized/_archive",
    ];

    /// What a reference to them looks like. These are the whole path, not the
    /// bare word: a dated code comment that says `ROADMAP 2026-07-05` is
    /// evidence of a live test, not a link anybody is expected to follow.
    const NEEDLES: &[&str] = &["PENDING_FIXES", "superpowers/ROADMAP", "organized/_archive"];

    fn repo_root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
    }

    /// Only the file types a person reads or a build copies.
    fn is_scanned(path: &Path) -> bool {
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
        if name == "justfile" {
            return true;
        }
        matches!(
            path.extension().and_then(|e| e.to_str()).unwrap_or_default(),
            "md" | "rs" | "toml" | "json" | "ts" | "js" | "svelte" | "sh" | "yml" | "yaml" | "ftl"
                | "txt" | "css" | "html"
        )
    }

    fn walk(dir: &Path, found: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name();
            let name = name.to_string_lossy();
            // Builds, dependencies and the repository's own history.
            if name == "target" || name == "node_modules" || name == ".git" {
                continue;
            }
            if path.is_dir() {
                walk(&path, found);
            } else if is_scanned(&path) {
                found.push(path);
            }
        }
    }

    #[test]
    fn the_private_documents_are_not_in_this_repository() {
        let root = repo_root();
        let left: Vec<&str> = PRIVATE_PATHS
            .iter()
            .copied()
            .filter(|path| root.join(path).exists())
            .collect();
        assert!(
            left.is_empty(),
            "the maintainer's documents moved to the private repository, but these are still here: {left:?}"
        );
    }

    #[test]
    fn nothing_names_the_old_place_of_the_private_documents() {
        let root = repo_root();
        let mut files = Vec::new();
        walk(&root, &mut files);
        let mut hits = Vec::new();
        for path in files {
            // This file is the list of names to look for.
            if path.file_name().is_some_and(|n| n == "repo_docs.rs") {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            for (number, line) in text.lines().enumerate() {
                if NEEDLES.iter().any(|needle| line.contains(needle)) {
                    hits.push(format!(
                        "{}:{}: {}",
                        path.strip_prefix(&root).unwrap_or(&path).display(),
                        number + 1,
                        line.trim()
                    ));
                }
            }
        }
        assert!(
            hits.is_empty(),
            "nothing in this repository may point at the private documents; {} line(s) still do:\n{}",
            hits.len(),
            hits.join("\n")
        );
    }
}
