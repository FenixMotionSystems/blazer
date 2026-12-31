//! What the published tree may not carry.
//!
//! `docs/` is the tree that ships, and it used to carry the maintainer's own
//! working files: the pending-fixes notebook, the roadmap, the archive of old
//! plans (119 copies), the editorial staging area, the design notes, the
//! implementation specs, the autonomous night audits and the platform vision.
//! The maintainer decided on 03-12 and 04-12 that they belong to the private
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
                // The config examples ship as `*.env.example` and the like: a
                // reader copies them whole (lot 197).
                | "example" | "env"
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
            if name == "target"
                || name == "node_modules"
                || name == "build"
                || name == ".svelte-kit"
                || name == ".git"
            {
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

    /// What the maintainer's machine is called, the paths only it has, and the
    /// two names a person goes by. A published page is read by people who have
    /// none of it, and a host name, a home directory or a first name in a page
    /// is a small leak that survives every review.
    ///
    /// The sweep reads the source too (lote 96): a fixture, a comment or a
    /// screen string says the name as plainly as a page does, and it is the
    /// harder place to notice, because nobody reads a fixture. The first name
    /// joined the list on lot 197: it is the other half of the account name, and
    /// a placeholder in a field is a name the reader sees.
    ///
    /// The list is not written here, because it would publish what it guards:
    /// `BLAZER_PRIVATE_WORDS` brings it, separated by commas, on the machine that
    /// has something to hide. Without it the old provider id is still watched.
    fn forbidden_words() -> Vec<String> {
        let mut words = vec!["aura".to_string()]; // blazer-lint: private-name: an old provider id
        if let Ok(more) = std::env::var("BLAZER_PRIVATE_WORDS") {
            words.extend(more.split(',').map(str::trim).filter(|w| !w.is_empty()).map(String::from));
        }
        words
    }

    /// How a line that has to keep one of those names says so.
    ///
    /// The names this tree stopped using did not stop existing. A provider id
    /// written by an older installation — and the fixtures that prove it still
    /// loads — has to keep it, or the rename breaks the machines that are
    /// already running. The marker lives in whatever comment the file already
    /// has (`//`, `#`, `<!-- -->`), so it is one greppable string in Rust, in a
    /// locale file and in a page alike.
    ///
    /// It covers its own line and the one after it: a fixture that has to
    /// survive is usually explained on the line above (a comment inside a JSON
    /// literal is not a thing), and the reason and the name belong together.
    const ALLOWED_MARKER: &str = "blazer-lint: private-name";

    /// Files that may carry one with no marker, and why. The list is meant to
    /// stay empty or nearly so, and an entry that stops naming anything fails
    /// the sweep: when the reason goes, the exception goes with it.
    const ALLOWED_PATHS: &[(&str, &str)] = &[];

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

    /// A word as a reader sees it: `restaurar` is not `aura`. // blazer-lint: private-name: the example is the point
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
        let words = forbidden_words();
        let mut hits = Vec::new();
        for page in published_docs(&root) {
            let Ok(text) = std::fs::read_to_string(&page) else {
                continue;
            };
            let shown = page.strip_prefix(&root).unwrap_or(&page).display().to_string();
            for (number, line) in text.lines().enumerate() {
                let mut reasons: Vec<String> = words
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
            // `/` on both platforms: the index writes `architecture/A.md` and a
            // Windows `display()` says `architecture\A.md`, which no index line
            // contains (lote 130).
            let relative = relative.display().to_string().replace('\\', "/");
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

    /// The same sweep over the code, which is where a name hides best.
    ///
    /// A published page is read by somebody who does not have this machine; a
    /// fixture is read by nobody, so the machine's name sits in one for years.
    /// `restaurar` and `laura` are not it — that is `contains_word`'s job — so
    /// what is left has to say why it is still there, and the two ways it can
    /// are written down above.
    #[test]
    fn the_source_tree_carries_no_private_machine_either() {
        let root = repo_root();
        let mut files = Vec::new();
        walk(&root, &mut files);
        files.sort();
        let words = forbidden_words();
        let mut hits = Vec::new();
        for path in files {
            // `/` on both platforms: the allowance list is written the way the
            // tree is, and a Windows `display()` says `.github\workflows\deploy.yml`,
            // which matches no allowance and turns an excused line into a hit
            // (lote 130).
            let shown = path
                .strip_prefix(&root)
                .unwrap_or(&path)
                .display()
                .to_string()
                .replace('\\', "/");
            if ALLOWED_PATHS
                .iter()
                .any(|(allowed, _)| *allowed == shown.as_str())
            {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            let mut excused_here = false;
            for (number, line) in text.lines().enumerate() {
                let marked = line.contains(ALLOWED_MARKER);
                if excused_here || marked {
                    excused_here = marked;
                    continue;
                }
                for word in &words {
                    if contains_word(line, word) {
                        hits.push(format!(
                            "{shown}:{}: {} — names `{word}`",
                            number + 1,
                            line.trim()
                        ));
                    }
                }
            }
        }
        assert!(
            hits.is_empty(),
            "the code ships beside the pages, and it names this machine the same way; {} line(s) do:\n{}",
            hits.len(),
            hits.join("\n")
        );
    }

    /// An exception that stopped applying is a lie the next reader believes.
    #[test]
    fn every_allowed_path_still_names_something() {
        let root = repo_root();
        let mut stale = Vec::new();
        for (relative, _) in ALLOWED_PATHS {
            let Ok(text) = std::fs::read_to_string(root.join(relative)) else {
                stale.push(format!("{relative}: gone, so its exception goes too"));
                continue;
            };
            let names = text
                .lines()
                .any(|line| forbidden_words().iter().any(|word| contains_word(line, word)));
            if !names {
                stale.push(format!("{relative}: names nothing any more, so its exception goes"));
            }
        }
        assert!(
            stale.is_empty(),
            "repo_docs carries an exception it no longer needs:\n{}",
            stale.join("\n")
        );
    }

    // ── The model a reader is offered ────────────────────────────────────────
    //
    // Decision 19 (10-12): what is published names no concrete model as an
    // example. A page, an example file, a prompt and the files under `deploy/`
    // are all copied by somebody who has no way of knowing why that id and not
    // another, and a product's documentation is not the place to advertise one
    // vendor's week. The organisation stays; a provider is not a model and
    // stays with it.

    /// The families whose ids are models. The sweep looks for one next to a
    /// version, not for the word: `llama.cpp` and `llama-server` are programs,
    /// `qwen4-35b` and `gpt-5.2` are models.
    const MODEL_FAMILIES: &[&str] = &[
        "gpt", "claude", "gemini", "qwen", "deepseek", "kimi", "glm", "llama", "mistral", "gemma",
        "grok", "phi", "mimo", "minimax", "command-r",
    ];

    /// A model id carries a version, and a version carries a number. That is
    /// what tells `qwen4-35b` (a model) from `llama-server` (a program) and
    /// `chatgpt-subscription` (this tree's own page) without a list of every
    /// model ever published.
    fn names_a_model(token: &str) -> bool {
        let lower = token.to_ascii_lowercase();
        // `org/model` names one too, and the organisation is not the family.
        for part in lower.split('/') {
            for &family in MODEL_FAMILIES {
                let Some(rest) = part.strip_prefix(family) else {
                    continue;
                };
                let Some(first) = rest.chars().next() else {
                    continue;
                };
                if !(first.is_ascii_digit() || first == '-') {
                    continue;
                }
                if rest.chars().any(|c| c.is_ascii_digit()) {
                    return true;
                }
            }
        }
        false
    }

    /// A line as the words a reader sees: a model id keeps its `-`, `.` and
    /// `/`, and everything else separates.
    fn tokens_in(line: &str) -> Vec<&str> {
        line.split(|c: char| {
            !(c.is_alphanumeric() || matches!(c, '-' | '.' | ':' | '/' | '_'))
        })
        .filter(|token| !token.is_empty())
        .collect()
    }

    /// How a line that has to name a model says so. Same shape and same reach
    /// as [`ALLOWED_MARKER`]: its own line and the one after it.
    const MODEL_ALLOWED_MARKER: &str = "blazer-lint: model-name";

    /// The pages where a model is the subject and not an example: what the
    /// wire format accepts differs by generation, and «`xhigh` exists since
    /// GPT-5.2» is a fact about OpenAI that no placeholder can carry. The list
    /// is meant to stay this short, and an entry that stops naming a model
    /// fails the sweep.
    const MODEL_PAGES: &[(&str, &str)] = &[(
        "docs/architecture/llm-wire-formats.md",
        "the page is about what each provider's wire format takes, and there the model is the \
         subject: a level that exists «since GPT-5.2» is a fact about OpenAI, and a placeholder \
         would make the table say nothing (lot 197)",
    )];

    /// Everything this tree offers to be copied: the published pages, every
    /// file under `examples/`, the prompts the agent and the configurator read,
    /// and `deploy/` — the compose file is installed on the server by the
    /// deploy and the example TOML is baked into the image, so both are copied
    /// by whoever deploys (lote 204, point 6).
    fn published_text_files(root: &Path) -> Vec<PathBuf> {
        let mut files = published_docs(root);
        let mut examples = Vec::new();
        walk(&root.join("examples"), &mut examples);
        let mut prompts = Vec::new();
        walk(&root.join("prompts"), &mut prompts);
        prompts.retain(|path| path.extension().is_some_and(|e| e == "md"));
        let mut deploy = Vec::new();
        walk(&root.join("deploy"), &mut deploy);
        files.extend(examples);
        files.extend(prompts);
        files.extend(deploy);
        files.sort();
        files.dedup();
        files
    }

    #[test]
    fn the_published_tree_offers_no_concrete_model_as_an_example() {
        let root = repo_root();
        let mut hits = Vec::new();
        for path in published_text_files(&root) {
            let shown = path
                .strip_prefix(&root)
                .unwrap_or(&path)
                .display()
                .to_string()
                .replace('\\', "/");
            if MODEL_PAGES.iter().any(|(allowed, _)| *allowed == shown.as_str()) {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            let mut excused_here = false;
            for (number, line) in text.lines().enumerate() {
                let marked = line.contains(MODEL_ALLOWED_MARKER);
                if excused_here || marked {
                    excused_here = marked;
                    continue;
                }
                for token in tokens_in(line) {
                    if names_a_model(token) {
                        hits.push(format!(
                            "{shown}:{}: {} — names the model `{token}`",
                            number + 1,
                            line.trim()
                        ));
                    }
                }
            }
        }
        assert!(
            hits.is_empty(),
            "a page, an example or a prompt is copied by somebody who cannot tell why that model \
             and not another; {} line(s) name one:\n{}",
            hits.len(),
            hits.join("\n")
        );
    }

    /// The same rule as [`every_allowed_path_still_names_something`], for the
    /// one page that is allowed to name a model.
    #[test]
    fn every_model_exception_still_names_a_model() {
        let root = repo_root();
        let mut stale = Vec::new();
        for (relative, _) in MODEL_PAGES {
            let Ok(text) = std::fs::read_to_string(root.join(relative)) else {
                stale.push(format!("{relative}: gone, so its exception goes too"));
                continue;
            };
            let names = text
                .lines()
                .any(|line| tokens_in(line).into_iter().any(names_a_model));
            if !names {
                stale.push(format!("{relative}: names no model any more, so its exception goes"));
            }
        }
        assert!(
            stale.is_empty(),
            "the model sweep carries an exception it no longer needs:\n{}",
            stale.join("\n")
        );
    }

    /// The rule itself, so it cannot quietly become «no word with a number».
    #[test]
    fn a_model_id_and_a_program_are_told_apart() {
        for model in [
            "qwen4-35b-a3b",
            "Qwen/Qwen4-27B",
            "gpt-5.6-luna",
            "anthropic/claude-sonnet-4",
            "deepseek-v4.1-flash",
            "llama3.2",
            "MiniMax-M2.7",
        ] {
            assert!(names_a_model(model), "`{model}` is a model id");
        }
        for other in [
            "llama-server",
            "llama.cpp",
            "chatgpt-subscription.md",
            "provider/model-name",
            "model-name",
            "models.dev",
            "mistral",
        ] {
            assert!(!names_a_model(other), "`{other}` is not a model id");
        }
    }
}
