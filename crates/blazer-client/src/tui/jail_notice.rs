//! Where `yolo` stands, as far as the machine can help.
//!
//! `yolo` is defined as «asks nothing»: its net is the forbidden row of the
//! table and, where there is one, a jail around the commands. Linux gets one
//! from P5, which is not built for the TUI's own shell yet; Windows gets none
//! and P6 — the biggest piece of the plan — has not started (design
//! `2026-11-13-tabla-de-permisos-y-modos.md`, «En la TUI no hay jaula»). So on
//! Windows `yolo` runs commands with the person's own rights and nothing in
//! between, and this module is the sentence that says so: once per session,
//! when the mode is entered, and in `/status` for as long as it lasts (report
//! of lot 102, §5.2).

use unic_langid::LanguageIdentifier;

use super::i18n;

/// The machine the TUI is running on, as far as a jail goes.
///
/// An enum rather than a `cfg!` at the call site so the notice can be tested
/// from Linux: a test asks for a platform, it does not have to run on one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Host {
    /// Linux and macOS: no jail for the TUI's shell today, and a plan that
    /// adds one (P5).
    WithAPlan,
    /// Windows: no jail, no plan near, and — unlike Linux — not even the
    /// guardrails' own list of Windows paths to lean on (P6).
    Windows,
}

impl Host {
    /// The platform this process is running on.
    pub(crate) fn here() -> Self {
        if cfg!(windows) {
            Host::Windows
        } else {
            Host::WithAPlan
        }
    }

    /// Whether `yolo` here runs commands with the person's rights and nothing
    /// in between.
    pub(crate) fn has_no_jail(self) -> bool {
        matches!(self, Host::Windows)
    }
}

/// What `yolo` owes the person on a machine with no jail: a title and a
/// sentence, in the language they read. `None` where the plan's jail is the
/// next step — a notice about a missing net, on a machine that is getting one,
/// would be noise on every session.
pub(crate) fn yolo_notice(
    lang: &LanguageIdentifier,
    host: Host,
) -> Option<(String, String)> {
    if !host.has_no_jail() {
        return None;
    }
    Some((
        i18n::t_simple(lang, "yolo-no-jail-title").to_string(),
        i18n::t_simple(lang, "yolo-no-jail").to_string(),
    ))
}

/// The `/status` row that says the same for as long as the mode lasts.
pub(crate) fn status_line(lang: &LanguageIdentifier, host: Host) -> Option<String> {
    host.has_no_jail()
        .then(|| i18n::t_simple(lang, "status-yolo-no-jail").to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::i18n::{lang_en, lang_es};

    /// The sentence exists in both languages, it is about Windows, and it says
    /// the one thing that matters: nothing separates the command from the
    /// person's own rights.
    #[test]
    fn the_notice_says_it_in_both_languages_and_only_where_there_is_no_jail() {
        let (title_es, body_es) =
            yolo_notice(&lang_es(), Host::Windows).expect("Windows has no jail");
        assert!(body_es.contains("Windows"), "the sentence names Windows: {body_es}");
        assert!(
            body_es.contains("no aísla los comandos"),
            "the sentence says what yolo does not do: {body_es}"
        );
        assert!(body_es.contains("tus permisos"), "with whose rights: {body_es}");
        assert!(!title_es.is_empty() && !title_es.contains("missing"));

        let (title_en, body_en) =
            yolo_notice(&lang_en(), Host::Windows).expect("Windows has no jail");
        assert!(
            body_en.contains("doesn't sandbox commands"),
            "the English sentence says what yolo does not do: {body_en}"
        );
        assert!(body_en.contains("your permissions"), "with whose rights: {body_en}");
        assert!(!title_en.is_empty() && !title_en.contains("missing"));
        assert_ne!(body_es, body_en, "the two languages are not one sentence");

        // Where the jail is the next step there is nothing to say.
        assert!(yolo_notice(&lang_es(), Host::WithAPlan).is_none());
        assert!(yolo_notice(&lang_en(), Host::WithAPlan).is_none());
        assert!(status_line(&lang_es(), Host::WithAPlan).is_none());
        assert!(status_line(&lang_en(), Host::WithAPlan).is_none());
    }

    /// `/status` carries the same news while the mode lasts, in both languages.
    #[test]
    fn the_status_row_says_it_too() {
        let es = status_line(&lang_es(), Host::Windows).expect("Windows has no jail");
        let en = status_line(&lang_en(), Host::Windows).expect("Windows has no jail");
        assert!(es.contains("sin jaula") && es.contains("Windows"), "{es}");
        assert!(en.contains("no sandbox") && en.contains("Windows"), "{en}");
    }

    /// `cfg!(windows)` is what a real build reads; asking `here()` must never
    /// panic and must answer one of the two.
    #[test]
    fn this_platform_answers_for_itself() {
        let here = Host::here();
        assert_eq!(here.has_no_jail(), cfg!(windows));
    }

    /// What the person sees: switching into `yolo` says it once, and a second
    /// switch in the same session says nothing. A machine that is getting the
    /// jail is told nothing at all.
    #[test]
    fn entering_yolo_says_it_once_per_session_and_only_where_there_is_no_jail() {
        use crate::tui::App;
        let _home = crate::tui::test_env::HomeGuard::new();

        let mut app = App::default();
        app.lang = lang_es();
        app.host = Host::Windows;
        app.handle_command("/mode yolo");
        let shown: Vec<String> = app
            .toasts
            .iter()
            .map(|toast| format!("{} · {}", toast.title, toast.body))
            .collect();
        assert_eq!(shown.len(), 1, "one notice, not a wall of them: {shown:?}");
        assert!(
            shown[0].contains("no aísla los comandos") && shown[0].contains("tus permisos"),
            "the notice says what yolo does not do, and with whose rights: {shown:?}"
        );
        // Out of yolo and back in: the session already heard it.
        app.handle_command("/mode edit");
        app.handle_command("/mode yolo");
        assert_eq!(
            app.toasts.iter().count(),
            1,
            "once per session, not once per switch"
        );

        // And where the jail is the next step, nothing is said.
        let mut linux = App::default();
        linux.lang = lang_en();
        linux.host = Host::WithAPlan;
        linux.handle_command("/mode yolo");
        assert!(
            linux.toasts.is_empty(),
            "Linux is not told about Windows: {:?}",
            linux.toasts.iter().map(|t| &t.body).collect::<Vec<_>>()
        );
    }
}
