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
//!
//! The second half is about the tree telling the truth: a published page that
//! points at a file which no longer exists is the same lie as a page about a
//! feature that was removed, and it is the one a reader cannot check. They also
//! keep the maintainer's machine out of the published tree — a host name, a
//! private address — and the index honest, one line per page.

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

    /// What the maintainer's machine is called, and the paths only it has. A
    /// published page is read by people who have none of it, and a host name or
    /// a home directory in a page is a small leak that survives every review.
    const FORBIDDEN_WORDS: &[&str] = &["aura"];

    /// The pages that ship: the root README and every Markdown file under
    /// `docs/`, in a stable order so a failure reads the same twice.
    fn published_docs(root: &Path) -> Vec<PathBuf> {
        let mut pages = vec![root.join("README.md")];
        let mut under_docs = Vec::new();
        walk(&root.join("docs"), &mut under_docs);
        under_docs.retain(|path| path.extension().is_some_and(|e| e == "md"));
        under_docs.sort();
        pages.extend(under_docs);
        pages
    }

    /// Every inline code span, which is how these pages name a file.
    fn code_spans(text: &str) -> Vec<String> {
        let mut spans = Vec::new();
        let mut rest = text;
        while let Some(open) = rest.find('`') {
            let after = &rest[open + 1..];
            let Some(close) = after.find('`') else { break };
            spans.push(after[..close].trim().to_string());
            rest = &after[close + 1..];
        }
        spans
    }

    /// A path written the way a reader would: from the repository root, or from
    /// the `src/` of one of the crates.
    fn resolves_to_a_file(root: &Path, span: &str) -> Option<PathBuf> {
        if span.starts_with("crates/") {
            let path = root.join(span);
            return path.exists().then_some(path);
        }
        // `blazer-core/src/main.rs` is the same file as `crates/blazer-core/src/main.rs`.
        if span.split('/').next().is_some_and(|first| first.starts_with("blazer-"))
            && span.contains("/src/")
        {
            let path = root.join("crates").join(span);
            return path.exists().then_some(path);
        }
        if !span.ends_with(".rs") || span.contains("://") || span.contains(' ') {
            return None;
        }
        let relative = span.strip_prefix("src/").unwrap_or(span);
        let mut roots = vec![root.join("web/src")];
        let Ok(entries) = std::fs::read_dir(root.join("crates")) else {
            return None;
        };
        for entry in entries.flatten() {
            roots.push(entry.path().join("src"));
        }
        for src in roots {
            let path = src.join(relative);
            if path.exists() {
                return Some(path);
            }
        }
        None
    }

    /// The spans a page offers as a source file, so a failure names only those.
    fn looks_like_a_source_path(span: &str) -> bool {
        if span.contains('#') || span.contains('<') || span.contains('>') || span.contains('*') {
            return false;
        }
        span.starts_with("crates/")
            || (span.ends_with(".rs") && !span.starts_with("http"))
    }

    #[test]
    fn every_source_file_the_published_docs_name_exists() {
        let root = repo_root();
        let mut missing = Vec::new();
        for page in published_docs(&root) {
            let Ok(text) = std::fs::read_to_string(&page) else {
                continue;
            };
            let shown = page.strip_prefix(&root).unwrap_or(&page).display().to_string();
            for span in code_spans(&text) {
                if !looks_like_a_source_path(&span) || resolves_to_a_file(&root, &span).is_some() {
                    continue;
                }
                missing.push(format!("{shown}: `{span}`"));
            }
        }
        assert!(
            missing.is_empty(),
            "the published docs name a source file this repository does not have; {} do:\n{}",
            missing.len(),
            missing.join("\n")
        );
    }

    /// A word as a reader sees it: `restaurar` is not `aura`.
    fn contains_word(line: &str, word: &str) -> bool {
        line.split(|c: char| !c.is_alphanumeric())
            .any(|candidate| candidate.eq_ignore_ascii_case(word))
    }

    /// Every four-octet address in the line that only a private network can
    /// reach. Loopback is left alone: a server on `127.0.0.1` is every reader's.
    fn private_addresses(line: &str) -> Vec<String> {
        let mut found = Vec::new();
        let mut token = String::new();
        for ch in line.chars().chain(std::iter::once(' ')) {
            if ch.is_ascii_digit() || ch == '.' {
                token.push(ch);
                continue;
            }
            if !token.is_empty() {
                if let Some(address) = private_address(&token) {
                    found.push(address);
                }
                token.clear();
            }
        }
        found
    }

    fn private_address(token: &str) -> Option<String> {
        let parts: Vec<&str> = token.split('.').collect();
        if parts.len() != 4 {
            return None;
        }
        let mut octets = [0u16; 4];
        for (slot, part) in octets.iter_mut().zip(&parts) {
            if part.is_empty() || part.len() > 3 {
                return None;
            }
            *slot = part.parse().ok().filter(|value| *value <= 255)?;
        }
        let private = octets[0] == 10
            || (octets[0] == 172 && (16..=31).contains(&octets[1]))
            || (octets[0] == 192 && octets[1] == 168);
        private.then(|| token.to_string())
    }

    #[test]
    fn the_published_docs_carry_no_private_machine() {
        let root = repo_root();
        let mut hits = Vec::new();
        for page in published_docs(&root) {
            let Ok(text) = std::fs::read_to_string(&page) else {
                continue;
            };
            let shown = page.strip_prefix(&root).unwrap_or(&page).display().to_string();
            for (number, line) in text.lines().enumerate() {
                let mut reasons: Vec<String> = FORBIDDEN_WORDS
                    .iter()
                    .filter(|word| contains_word(line, word))
                    .map(|word| format!("the private name `{word}`"))
                    .collect();
                if line.contains("/home/") {
                    reasons.push("a home directory".to_string());
                }
                reasons.extend(
                    private_addresses(line)
                        .into_iter()
                        .map(|address| format!("the private address `{address}`")),
                );
                if !reasons.is_empty() {
                    hits.push(format!(
                        "{shown}:{}: {} — {}",
                        number + 1,
                        line.trim(),
                        reasons.join(", ")
                    ));
                }
            }
        }
        assert!(
            hits.is_empty(),
            "the published docs are read by people who have none of this machine; {} line(s) carry it:\n{}",
            hits.len(),
            hits.join("\n")
        );
    }

    #[test]
    fn the_index_names_every_published_page() {
        let root = repo_root();
        let index = std::fs::read_to_string(root.join("docs/README.md"))
            .expect("docs/README.md is the index, and it is missing");
        let mut unlisted = Vec::new();
        for page in published_docs(&root) {
            let Ok(relative) = page.strip_prefix(root.join("docs")) else {
                continue;
            };
            let relative = relative.display().to_string();
            if relative == "README.md" || index.contains(&relative) {
                continue;
            }
            unlisted.push(relative);
        }
        assert!(
            unlisted.is_empty(),
            "docs/README.md is the index of this tree; {} page(s) are not in it:\n{}",
            unlisted.len(),
            unlisted.join("\n")
        );
    }
}
