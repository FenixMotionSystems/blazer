//! What `auto` tells the person when its jail is not there.
//!
//! `auto` is the mode where the reviewer judges the High actions and the person
//! hardly ever sees a question, so the jail is the net behind the reviewer: on
//! Linux, `bash` and its supershell run inside the same bubblewrap jail the
//! runner uses (`blazer_core::tools::jail`). When it cannot be there, the
//! session says it once and `/status` carries the same news for as long as the
//! mode lasts.
//!
//! `yolo` says nothing on a machine that has a jail: the decision of 06-12 is
//! that it is «everything approved and no cage», the meaning it has in the other
//! harnesses, and a warning there would describe the mode as if it were a fault.
//! On a platform that has no jail at all, `/status` speaks for both modes at
//! once (lot 197, decision 12): the state is the platform's, and a person who
//! reads «auto» and «yolo» has to know that neither one contains a command
//! there.
//!
//! The reason is not the same everywhere, which is what
//! [`blazer_core::tools::jail::JailState`] is for. Linux has a jail to miss —
//! install `bwrap`, or find out why it does not start. macOS and Windows never
//! had one: «no encuentro bwrap» there would send the person looking for a
//! package that cannot help, so the sentence says instead that the platform is
//! what has no jail, and that the reviewer is still looking at the risky calls.

use blazer_core::tools::jail::{JailProblem, JailState, Platform};
use unic_langid::LanguageIdentifier;

use super::i18n;

/// What `auto` owes the person when the jail is not there: one sentence, in the
/// language they read, with the reason that is true on this machine.
pub(crate) fn auto_notice(
    lang: &LanguageIdentifier,
    platform: Platform,
    problem: JailProblem,
) -> String {
    if !platform.has_a_jail() {
        return i18n::t(
            lang,
            "auto-jail-no-platform",
            &[("platform", &platform.name())],
        )
        .to_string();
    }
    let key = match problem {
        JailProblem::Missing => "auto-jail-missing",
        JailProblem::CannotStart => "auto-jail-cannot-start",
    };
    i18n::t_simple(lang, key).to_string()
}

/// The `/status` row that says the same for as long as the mode lasts.
///
/// The person's own switch comes first: a jail they turned off by hand is their
/// decision, not a missing package, so it is named as such on every platform.
/// A platform with no jail has a sentence of its own, and it is the only one
/// that speaks about both `auto` and `yolo`: there is nothing to install and
/// nothing to select, so the row is about the machine.
pub(crate) fn status_row(lang: &LanguageIdentifier, state: &JailState) -> String {
    match state {
        JailState::Off => i18n::t_simple(lang, "status-auto-jail-off").to_string(),
        JailState::NoPlatform(platform) => i18n::t(
            lang,
            "status-jail-no-platform",
            &[("platform", &platform.name())],
        )
        .to_string(),
        JailState::Active => i18n::t_simple(lang, "status-auto-jail").to_string(),
        JailState::Unusable(JailProblem::Missing) => {
            i18n::t_simple(lang, "status-auto-jail-missing").to_string()
        }
        JailState::Unusable(JailProblem::CannotStart) => {
            i18n::t_simple(lang, "status-auto-jail-cannot-start").to_string()
        }
    }
}

/// Whether `/status` draws that row for `mode`, and which state it draws.
///
/// `auto` always gets it: the cage is that mode's net, and there are four
/// things to say about it. `yolo` gets it only where the platform has no jail,
/// because there the row is not about `yolo`'s missing cage — it is about the
/// machine, and it covers `auto` too. Every other mode says nothing: the
/// permission table is what protects them.
pub(crate) fn row_for(mode: &str, state: &JailState) -> Option<JailState> {
    match super::session_mode::permission_mode_for(mode) {
        blazer_core::PermissionMode::BypassPermissions => Some(state.clone()),
        blazer_core::PermissionMode::Yolo if matches!(state, JailState::NoPlatform(_)) => {
            Some(state.clone())
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::i18n::{lang_en, lang_es};
    use blazer_core::tools::jail::JailStatus;

    /// The two reasons, in both languages: Linux names the package it cannot
    /// find, and a platform that never had a jail says so instead of blaming
    /// one — with who is left looking at the risky calls.
    #[test]
    fn the_notice_gives_the_reason_of_the_platform() {
        // Linux: bwrap is the reason, and there are two ways for it to be gone.
        let missing_es = auto_notice(&lang_es(), Platform::Linux, JailProblem::Missing);
        assert!(
            missing_es.contains("No encuentro bwrap"),
            "the Linux sentence names the package: {missing_es}"
        );
        let missing_en = auto_notice(&lang_en(), Platform::Linux, JailProblem::Missing);
        assert!(missing_en.contains("bwrap not found"), "{missing_en}");
        let cannot_es = auto_notice(&lang_es(), Platform::Linux, JailProblem::CannotStart);
        assert!(
            cannot_es.contains("bwrap no arranca"),
            "installed is not the same as working: {cannot_es}"
        );
        let cannot_en = auto_notice(&lang_en(), Platform::Linux, JailProblem::CannotStart);
        assert!(cannot_en.contains("does not start"), "{cannot_en}");

        // Windows: no jail on that platform, and the sentence says what runs
        // the command and what still watches it.
        let windows_es = auto_notice(&lang_es(), Platform::Windows, JailProblem::Missing);
        assert!(
            windows_es.contains("En Windows"),
            "the sentence names the platform: {windows_es}"
        );
        assert!(
            windows_es.contains("tus permisos"),
            "with whose rights: {windows_es}"
        );
        assert!(
            windows_es.contains("revisor"),
            "and who is still looking: {windows_es}"
        );
        assert!(
            !windows_es.contains("bwrap"),
            "no bwrap on Windows: {windows_es}"
        );
        let windows_en = auto_notice(&lang_en(), Platform::Windows, JailProblem::Missing);
        assert!(
            windows_en.contains("On Windows")
                && windows_en.contains("your permissions")
                && windows_en.contains("reviewer"),
            "the English sentence says the same: {windows_en}"
        );

        // macOS has no jail either, and it is not Windows: the platform the
        // sentence names has to be the one the person is looking at.
        let macos_es = auto_notice(&lang_es(), Platform::MacOs, JailProblem::Missing);
        assert!(macos_es.contains("macOS"), "{macos_es}");
        assert!(!macos_es.contains("Windows"), "{macos_es}");

        assert_ne!(
            windows_es, windows_en,
            "the two languages are not one sentence"
        );
        // `CannotStart` cannot happen where there is no bwrap to start, and the
        // sentence does not depend on a probe that never ran.
        assert_eq!(
            windows_es,
            auto_notice(&lang_es(), Platform::Windows, JailProblem::CannotStart),
            "Windows does not talk about a bwrap that was never there"
        );
    }

    /// `/status` carries the same news while the mode lasts, in both languages,
    /// and it does not blame a package the platform was never going to have.
    #[test]
    fn the_status_row_gives_the_reason_of_the_platform() {
        let linux = status_row(
            &lang_es(),
            &JailState::Unusable(JailProblem::Missing),
        );
        assert!(linux.contains("no encuentro bwrap"), "{linux}");
        let ready = status_row(&lang_es(), &JailState::Active);
        assert!(ready.contains("activa (bwrap)"), "{ready}");

        let windows = status_row(
            &lang_es(),
            &JailState::NoPlatform(Platform::Windows),
        );
        assert!(
            windows.contains("no hay jaula")
                && windows.contains("Windows")
                && windows.contains("auto")
                && windows.contains("yolo"),
            "the row names the platform and both modes it applies to: {windows}"
        );
        assert!(!windows.contains("bwrap"), "{windows}");
        let windows_en = status_row(&lang_en(), &JailState::NoPlatform(Platform::Windows));
        assert!(
            windows_en.contains("No jail on Windows")
                && windows_en.contains("auto")
                && windows_en.contains("yolo"),
            "even a probe that claims a jail cannot make Windows have one: {windows_en}"
        );

        // The person's own switch is the reason, and it is not a missing
        // package and not the platform either.
        let off = status_row(&lang_es(), &JailState::Off);
        assert!(
            off.contains("apagada a mano"),
            "a jail turned off by hand is named as such: {off}"
        );
    }

    /// The row belongs to `auto` everywhere, and to `yolo` only on a machine
    /// that could never contain it — where the sentence is about the machine
    /// and covers both modes. Every other mode says nothing: the permission
    /// table is what protects them.
    #[test]
    fn only_auto_and_a_jailed_mode_on_a_bare_platform_get_a_row() {
        let windows = JailState::NoPlatform(Platform::Windows);
        let linux = JailState::Unusable(JailProblem::Missing);
        assert_eq!(row_for("auto", &windows), Some(windows.clone()));
        assert_eq!(row_for("auto", &linux), Some(linux.clone()));
        assert_eq!(
            row_for("yolo", &windows),
            Some(windows.clone()),
            "on a platform with no jail, yolo is not contained either"
        );
        assert_eq!(row_for("yolo", &linux), None, "yolo has no cage by decision");
        assert_eq!(row_for("yolo", &JailState::Active), None);
        assert_eq!(row_for("ask", &linux), None);
        assert_eq!(row_for("edit", &windows), None);
        assert_eq!(row_for("plan", &windows), None);
    }

    /// The probe's answer is not the state: only the platform decides whether a
    /// jail can exist here, and `jail::state` is the one place that says so.
    #[test]
    fn the_state_is_the_probes_answer_narrowed_by_the_platform() {
        assert_eq!(
            blazer_core::tools::jail::state(&JailStatus::Ready, Platform::Linux),
            JailState::Active
        );
        assert_eq!(
            blazer_core::tools::jail::state(&JailStatus::Missing, Platform::Windows),
            JailState::NoPlatform(Platform::Windows)
        );
    }
}
