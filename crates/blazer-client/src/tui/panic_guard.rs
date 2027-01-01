//! Panics go to the log, not on top of the screen.
//!
//! On 2026-12-03 a thread of the TUI panicked with `cannot access key "path" in
//! JSON string` and the default hook printed the message — and its backtrace —
//! to stderr, which is the terminal the TUI is drawing on. The text landed in
//! the middle of the frame and the whole screen came out shifted.
//!
//! So the TUI installs its own hook: the panic and its backtrace go to
//! `~/.blazer/tui.log`, and a discreet line in the conversation says an internal
//! failure happened and where the details are. Nothing is written to the
//! terminal, and a panic in a background task is exactly that — a note, not the
//! end of the session.

use std::sync::Mutex;

/// A panic this process survived, waiting to be shown once.
pub(crate) struct PanicReport {
    /// `file:line:column` of the panic — what the notice names.
    pub location: String,
    /// The panic message, as it was given to `panic!`.
    pub message: String,
}

static REPORTS: Mutex<Vec<PanicReport>> = Mutex::new(Vec::new());

/// Install the hook, once per process.
///
/// It does NOT chain to the previous hook: the default one is what wrote to
/// stderr, and stderr is the screen. The backtrace still travels — to the log,
/// where it can be read without destroying the interface.
pub(crate) fn install() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let _previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(|info| record(info)));
    });
}

/// Queue a report without panicking, for the tests that check what the person
/// sees. A real panic would go through the installed hook, and the hook is
/// exactly what stops libtest from printing why an assertion failed — so the
/// notice's wording is checked on an injected report, and the hook itself has
/// its own test.
#[cfg(test)]
pub(crate) fn record_for_test(location: &str, message: &str) {
    if let Ok(mut reports) = REPORTS.lock() {
        reports.push(PanicReport {
            location: location.to_string(),
            message: message.to_string(),
        });
    }
}

/// Take the panics that happened since the last call. The UI drains this once a
/// frame; a panic that arrives while the terminal is being torn down simply
/// stays in the log.
pub(crate) fn take_reports() -> Vec<PanicReport> {
    REPORTS
        .lock()
        .map(|mut reports| std::mem::take(&mut *reports))
        .unwrap_or_default()
}

fn record(info: &std::panic::PanicHookInfo<'_>) {
    let location = info
        .location()
        .map(|location| {
            format!(
                "{}:{}:{}",
                location.file(),
                location.line(),
                location.column()
            )
        })
        .unwrap_or_else(|| "unknown location".to_string());
    let message = payload_message(info.payload());
    // The place and the family, without the text, for `blazer report`.
    if let Some(place) = info.location() {
        crate::problems::record_panic(place.file(), place.line(), &message);
    }
    // `force_capture`, not `capture`: a panic is rare, and a backtrace that is
    // only there when RUST_BACKTRACE is set is a backtrace nobody has when it
    // matters. It goes to `tui.log` and nowhere else.
    let backtrace = std::backtrace::Backtrace::force_capture();
    tracing::error!(
        target: "blazer::panic",
        location = %location,
        message = %message,
        backtrace = %backtrace,
        "panic"
    );
    if let Ok(mut reports) = REPORTS.lock() {
        reports.push(PanicReport { location, message });
    }
}

/// The payload of a panic as text. `panic!("{x}")` and `panic_any(404)` both
/// arrive here, and neither is a `&'static str` in general.
fn payload_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(text) = payload.downcast_ref::<&'static str>() {
        return (*text).to_string();
    }
    if let Some(text) = payload.downcast_ref::<String>() {
        return text.clone();
    }
    "non-string panic payload".to_string()
}

impl super::App {
    /// Turn every panic this process survived into one quiet line in the
    /// conversation. Returns whether anything was said, so the caller redraws
    /// only then.
    ///
    /// The line names where it happened and says where the details are. The
    /// backtrace is in `tui.log`, not here: a screenful of frames in the middle
    /// of a conversation is the thing this replaces.
    pub(super) fn surface_panics(&mut self) -> bool {
        let reports = take_reports();
        if reports.is_empty() {
            return false;
        }
        let lang = self.lang.clone();
        for report in reports {
            let message = report.message.trim().to_string();
            let text = if message.is_empty() {
                super::i18n::t(
                    &lang,
                    "panic-notice-no-message",
                    &[("location", &report.location)],
                )
                .to_string()
            } else {
                super::i18n::t(
                    &lang,
                    "panic-notice",
                    &[("location", &report.location), ("message", &message)],
                )
                .to_string()
            };
            self.push_system_message(text);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The notice queue is process-wide, and libtest runs these in parallel:
    /// without this, one test drains the panic another one just provoked.
    static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// The whole point: a panic somewhere else in the process is recorded (and
    /// logged) instead of printed to the terminal, and the process keeps going.
    #[test]
    fn a_panic_in_a_background_task_is_reported_not_drawn() {
        let _guard = ONE_AT_A_TIME
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        install();

        // What a panicking `tokio::spawn` or `spawn_blocking` does to the
        // thread it runs on, without a runtime in the way.
        let worker = std::thread::spawn(|| panic!("cannot access key \"path\" in JSON string"));
        assert!(
            worker.join().is_err(),
            "the test's own thread must see the panic"
        );

        let reports = take_reports();
        let report = reports
            .iter()
            .find(|report| report.message.contains("cannot access key \"path\""))
            .unwrap_or_else(|| panic!("a panic must reach the notice queue"));
        assert!(
            report.location.contains("panic_guard"),
            "the notice names where it happened: {}",
            report.location
        );
        // Draining empties it: the notice is shown once, not on every frame.
        assert!(take_reports().is_empty());
    }

    /// What the person sees: one line in the conversation, in the language the
    /// interface is in, naming the place and pointing at the log. A screenful
    /// of backtrace is exactly what this replaces.
    #[test]
    fn the_notice_is_one_line_in_both_languages() {
        let _guard = ONE_AT_A_TIME
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Drained first: this test is about the wording, not about the hook.
        let _ = take_reports();
        record_for_test("crates/app/x.rs:10:5", "boom de prueba");

        let mut app = super::super::App::default();
        app.lang = super::super::i18n::lang_es();
        assert!(app.surface_panics(), "the panic must be said once");
        let spanish = app
            .active_session()
            .and_then(|session| session.messages.last())
            .map(|message| message.content.clone())
            .expect("a notice");
        assert!(spanish.contains("Fallo interno"), "{spanish}");
        assert!(spanish.contains("tui.log"), "{spanish}");
        assert!(spanish.contains("boom de prueba"), "{spanish}");
        assert!(
            !spanish.contains("at ") && !spanish.contains("stack backtrace"),
            "the notice must not carry a backtrace: {spanish}"
        );

        record_for_test("crates/app/x.rs:20:9", "second boom");
        app.lang = super::super::i18n::lang_en();
        assert!(app.surface_panics());
        let english = app
            .active_session()
            .and_then(|session| session.messages.last())
            .map(|message| message.content.clone())
            .expect("a notice");
        assert!(english.contains("Internal failure"), "{english}");
        assert!(english.contains("tui.log"), "{english}");
    }

    /// A panic payload is not always a `&'static str`.
    #[test]
    fn a_panic_with_a_value_payload_is_still_described() {
        assert_eq!(payload_message(&"texto directo"), "texto directo");
        assert_eq!(
            payload_message(&String::from("un String")),
            "un String".to_string()
        );
        assert_eq!(payload_message(&404u16), "non-string panic payload");
    }
}
