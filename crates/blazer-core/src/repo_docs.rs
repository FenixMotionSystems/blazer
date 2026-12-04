//! What the published tree may not carry.
//!
//! `docs/` is the tree that ships, and it used to carry the maintainer's own
//! working files: the pending-fixes notebook, the roadmap, the archive of old
//! plans (119 copies), the editorial staging area, the design notes, the
//! implementation specs, the autonomous night audits and the platform vision.
//! Javiju decided on 03-12 and 04-12 that they belong to the private
//! repository: what stays is what is written for someone who *uses* Blazer,
//! not for someone who builds it.
//!
//! These tests are the sweep those decisions ask for: they fail if one of the
//! paths comes back, and they fail if any file still names one. Compiled only
//! under `cfg(test)`, like `test_support`.

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    /// The documents that left, as this repository used to name them. The
    /// first three went on 03-12; the rest on 04-12, with the published tree
    /// cut down to the reference a reader of the product needs. The security
    /// audit of 06-17 was the last to go (lote 87, 04-12): it was technical and
    /// acceptable, and still a record of how the maintainer built the thing,
    /// not a document for whoever uses it.
    const PRIVATE_PATHS: &[&str] = &[
        "docs/PENDING_FIXES.md",
        "docs/superpowers/ROADMAP.md",
        "docs/organized/_archive",
        "docs/organized",
        "docs/notes",
        "docs/specs",
        "docs/audit-2026-06-17.md",
        "docs/audit-2026-07-08.md",
        "docs/audit-2026-07-11.md",
        "docs/audit-2026-07-17.md",
        "docs/architecture/ARCHITECTURE_VISION.md",
        "docs/blazer-deep-analysis-for-image-prompt.md",
        "docs/web-run-endpoint-spec.md",
    ];

    /// What a reference to them looks like. These are the whole path (or the
    /// whole file name), not the bare word: a dated code comment that says
    /// `ROADMAP 2026-07-05` is evidence of a live test, not a link anybody is
    /// expected to follow.
    const NEEDLES: &[&str] = &[
        "PENDING_FIXES",
        "superpowers/ROADMAP",
        "organized/_archive",
        "docs/organized",
        "docs/notes/",
        "docs/specs/",
        "audit-2026-06-17",
        "audit-2026-07-08",
        "audit-2026-07-11",
        "audit-2026-07-17",
        "ARCHITECTURE_VISION",
        "blazer-deep-analysis",
        "web-run-endpoint-spec",
    ];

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
