#[cfg(test)]
pub(crate) mod test_override {
    use std::cell::RefCell;
    use std::path::PathBuf;

    thread_local! {
        static PATH: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
    }

    pub(crate) struct Guard;

    impl Drop for Guard {
        fn drop(&mut self) {
            PATH.with(|path| *path.borrow_mut() = None);
        }
    }

    /// Thread-local on purpose: a process-global path would make every parallel
    /// test's config write land in this test's temp file.
    pub(crate) fn override_client_config_path(path: PathBuf) -> Guard {
        PATH.with(|slot| *slot.borrow_mut() = Some(path));
        Guard
    }

    pub(super) fn current() -> Option<PathBuf> {
        PATH.with(|path| path.borrow().clone())
    }
}

pub fn find_client_config_path() -> Option<std::path::PathBuf> {
    // Tests must never decide where the user's real config lives by pointing
    // the whole process HOME at a tempdir: another parallel test writing a
    // config would land in that tempdir and race the assertion. The override
    // is only the path, under its own lock.
    #[cfg(test)]
    if let Some(path) = test_override::current() {
        return Some(path);
    }
    let cwd = std::env::current_dir().ok()?;
    let mut dir: &std::path::Path = &cwd;
    loop {
        let candidate = dir.join("blazer-client.toml");
        if candidate.exists() {
            return Some(candidate);
        }
        match dir.parent() {
            Some(p) => dir = p,
            None => break,
        }
    }
    // The one place the client decides where `~/.blazer` is: `blazer_dir()`
    // honours `BLAZER_HOME` and, in a build under test, points at a temp
    // directory instead of the person's. It used to be `home.join(".blazer")`
    // here, so simply resolving the language of a test wrote the real
    // `~/.blazer/client.toml` — 109 test modules did, on 01-12.
    let global_dir = blazer_core::blazer_dir();
    let global = global_dir.join("client.toml");
    if !global.exists() {
        let _ = std::fs::create_dir_all(&global_dir);
        // Only keys `BlazerClientToml` can actually receive. This used to
        // write `[modes]`, `[workspace]`, `[tools]` and `[sessions]` too —
        // none of which any code reads, so every new user got a config file
        // full of settings that did nothing. `[tools] bash_timeout` was the
        // worst of them: it sat where a reader would look for tool limits
        // while enforcing none. Real tool permissions live in
        // `~/.blazer/permissions.json` (`/permisos`).
        let default_config = r#"[connection]
mode = "direct"
provider = "custom"
base_url = "http://localhost:11434/v1"
model = "llama3"

[ui]
lang = "es"
theme = "default"
"#;
        let _ = std::fs::write(&global, default_config);
    }
    Some(global)
}

pub fn find_server_config_path() -> Option<std::path::PathBuf> {
    let cwd = std::env::current_dir().ok()?;
    let mut dir: &std::path::Path = &cwd;
    loop {
        let candidate = dir.join("blazer-server.toml");
        if candidate.exists() {
            return Some(candidate);
        }
        match dir.parent() {
            Some(p) => dir = p,
            None => break,
        }
    }
    let global = blazer_core::blazer_dir().join("config.toml");
    if global.exists() {
        Some(global)
    } else {
        None
    }
}

/// Locate the `themes/` directory with TUI theme files. Mirrors the
/// `find_client_config_path` pattern: walk up from the cwd looking for a
/// `themes/` dir, then fall back to a `themes/` dir next to the executable.
pub fn find_themes_dir() -> Option<std::path::PathBuf> {
    let cwd = std::env::current_dir().ok()?;
    let mut dir: &std::path::Path = &cwd;
    loop {
        let candidate = dir.join("themes");
        if candidate.is_dir() {
            return Some(candidate);
        }
        match dir.parent() {
            Some(p) => dir = p,
            None => break,
        }
    }
    let exe_dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
    let candidate = exe_dir.join("themes");
    candidate.is_dir().then_some(candidate)
}

#[cfg(test)]
mod default_config_tests {
    /// The config written for a first-time user must be one the TUI can read
    /// back. It used to carry four sections nothing read; a starter file that
    /// teaches settings which do nothing is worse than a short one.
    #[test]
    fn the_written_default_contains_only_readable_sections() {
        // Same source string the writer uses, kept in sync by construction:
        // if the writer's TOML changes shape this test reads the new shape.
        let source = include_str!("config_paths.rs");
        let start = source
            .find("let default_config = r#\"")
            .expect("the default config literal moved");
        let body = &source[start + "let default_config = r#\"".len()..];
        let end = body
            .find("\"#;")
            .expect("unterminated default config literal");
        let toml_text = &body[..end];

        let table: toml::Table =
            toml::from_str(toml_text).expect("the default config is not valid TOML");

        for section in table.keys() {
            assert!(
                ["connection", "workspace", "ui", "workloads"].contains(&section.as_str()),
                "the default config writes `[{section}]`, which BlazerClientToml \
                 does not declare — a new user would get a setting that does nothing"
            );
        }
        assert!(
            table.contains_key("connection"),
            "the default config must at least say how to connect"
        );
    }
}
