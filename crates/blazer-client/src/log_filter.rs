//! What `~/.blazer/tui.log` actually keeps.
//!
//! Measured 2026-09-17 on a real 79 MB log: 385.763 lines, of which the
//! `ignore` crate walking directories wrote 48%, `globset` 24% and HTTP/2
//! frame bookkeeping another 24%. Blazer's own lines were **3,7%**. The file
//! defaults to `debug` so that something is always recorded, and that default
//! is exactly what let three dependencies bury the thing the log exists for.

/// Crates that wrote thousands of lines per session into the measured log and
/// that nobody opens `tui.log` to read. Counted in that file, not guessed:
/// `ignore` 185.483 lines, `globset` 91.234, `h2` 92.718 (its spans included),
/// `hyper_util` 882, `reqwest` 93.
///
/// They drop to `warn`, not off: when a request dies, the first useful line is
/// often theirs.
const NOISY_DEPENDENCIES: &[&str] = &["ignore", "globset", "h2", "hyper_util", "reqwest"];

/// Traces of ours that fire per keystroke or per frame. Off unless named, so
/// that turning the log up stays a safe thing to do, and each one can be asked
/// for on its own:
///
/// ```text
/// RUST_LOG=debug,ignore=warn,blazer::keys=debug blazer
/// ```
const DIAGNOSTIC_TARGETS: &[&str] = &["blazer::keys"];

/// The filter used when `RUST_LOG` says nothing. `RUST_LOG` still wins whole:
/// setting it replaces this, so `RUST_LOG=ignore=debug` gets the noise back.
pub(crate) fn default_directives() -> String {
    let mut directives = String::from("debug");
    for dependency in NOISY_DEPENDENCIES {
        directives.push(',');
        directives.push_str(dependency);
        directives.push_str("=warn");
    }
    for diagnostic in DIAGNOSTIC_TARGETS {
        directives.push(',');
        directives.push_str(diagnostic);
        directives.push_str("=off");
    }
    directives
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use tracing_subscriber::{fmt, prelude::*, EnvFilter};

    /// Run `emit` with the default filter installed and return what was logged.
    fn capture(emit: impl FnOnce()) -> String {
        let path = std::env::temp_dir().join(format!(
            "blazer-log-filter-{}-{}.log",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        {
            let file = std::fs::File::create(&path).expect("create capture file");
            let subscriber = tracing_subscriber::registry()
                .with(
                    fmt::layer()
                        .with_writer(Mutex::new(file))
                        .with_ansi(false),
                )
                .with(EnvFilter::new(default_directives()));
            tracing::subscriber::with_default(subscriber, emit);
        }
        let captured = std::fs::read_to_string(&path).expect("read capture file");
        let _ = std::fs::remove_file(&path);
        captured
    }

    #[test]
    fn a_noisy_dependency_is_dropped_and_blazer_is_kept() {
        let captured = capture(|| {
            tracing::debug!(target: "ignore", "walked a directory");
            tracing::debug!(target: "globset", "compiled a glob");
            tracing::debug!(target: "blazer::swarm", "member paused for context");
        });
        assert!(captured.contains("member paused for context"), "{captured}");
        assert!(!captured.contains("walked a directory"), "{captured}");
        assert!(!captured.contains("compiled a glob"), "{captured}");
    }

    /// Silencing is not blindfolding: a dependency that reports a real problem
    /// is still the first thing you need when a request dies.
    #[test]
    fn a_real_problem_in_a_noisy_dependency_still_gets_through() {
        let captured = capture(|| {
            tracing::warn!(target: "h2", "connection reset by peer");
            tracing::debug!(target: "h2", "send frame=Reset");
        });
        assert!(captured.contains("connection reset by peer"), "{captured}");
        assert!(!captured.contains("send frame=Reset"), "{captured}");
    }

    /// Some of our own traces are per-keystroke or per-frame: useful when you
    /// are hunting that exact thing, pure noise the rest of the time. They are
    /// off unless asked for by name, which is what keeps "turn the log up" a
    /// safe thing to do.
    #[test]
    fn a_diagnostic_trace_of_ours_is_off_until_it_is_asked_for() {
        let captured = capture(|| {
            tracing::debug!(target: "blazer::keys", "code=Char('+')");
            tracing::debug!(target: "blazer::swarm", "member turn ended");
        });
        assert!(!captured.contains("Char('+')"), "{captured}");
        assert!(captured.contains("member turn ended"), "{captured}");
    }

    #[test]
    fn asking_for_a_diagnostic_by_name_turns_it_on() {
        let directives = format!("{},blazer::keys=debug", default_directives());
        let path = std::env::temp_dir().join(format!(
            "blazer-log-keys-{}-{}.log",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        {
            let file = std::fs::File::create(&path).expect("create capture file");
            let subscriber = tracing_subscriber::registry()
                .with(fmt::layer().with_writer(Mutex::new(file)).with_ansi(false))
                .with(EnvFilter::new(directives));
            tracing::subscriber::with_default(subscriber, || {
                tracing::debug!(target: "blazer::keys", "code=Char('+')");
            });
        }
        let captured = std::fs::read_to_string(&path).expect("read capture file");
        let _ = std::fs::remove_file(&path);
        assert!(captured.contains("Char('+')"), "{captured}");
    }

    /// Every crate named here was counted in that 79 MB file, never guessed.
    #[test]
    fn the_default_keeps_debug_for_everything_not_named() {
        let directives = default_directives();
        assert!(directives.starts_with("debug"), "{directives}");
        for measured in ["ignore", "globset", "h2", "hyper_util", "reqwest"] {
            assert!(directives.contains(&format!("{measured}=warn")), "{directives}");
        }
    }
}
