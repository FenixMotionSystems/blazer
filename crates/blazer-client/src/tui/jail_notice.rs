//! What `auto` tells the person when its jail is not there.
//!
//! `auto` is the mode where the reviewer judges the High actions and the person
//! hardly ever sees a question, so the jail is the net behind the reviewer: on
//! Linux, `bash` and its supershell run inside the same bubblewrap jail the
//! runner uses (`blazer_core::tools::jail`). When it cannot be there, the
//! session says it once and `/status` carries the same news for as long as the
//! mode lasts.
//!
//! `yolo` says nothing, on every platform: the decision of 06-12 is that it is
//! «everything approved and no cage», the meaning it has in the other harnesses,
//! and a warning there would describe the mode as if it were a fault.
//!
//! The reason is not the same everywhere, which is what [`Host`] is for. Linux
//! has a jail to miss — install `bwrap`, or find out why it does not start.
//! macOS and Windows never had one: «no encuentro bwrap» there would send the
//! person looking for a package that cannot help, so the sentence says instead
//! that the platform is what has no jail, and that the reviewer is still looking
//! at the risky calls.

use blazer_core::tools::jail::{JailProblem, JailStatus};
use unic_langid::LanguageIdentifier;

use super::i18n;

/// The machine the TUI is running on, as far as a jail goes.
///
/// An enum rather than a `cfg!` at the call site so the notice can be tested
/// from Linux: a test asks for a platform, it does not have to run on one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Host {
    /// The only platform with a jail, and the only one where a missing `bwrap`
    /// is news the person can act on.
    Linux,
    MacOs,
    /// Windows: no jail, and no plan near (P6 has not started).
    Windows,
}

impl Host {
    /// The platform this process is running on.
    pub(crate) fn here() -> Self {
        if cfg!(windows) {
            Host::Windows
        } else if cfg!(target_os = "macos") {
            Host::MacOs
        } else {
            Host::Linux
        }
    }

    /// How the sentence names it.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Host::Linux => "Linux",
            Host::MacOs => "macOS",
            Host::Windows => "Windows",
        }
    }

    /// Whether a jail can exist here at all. Where it cannot, the reason a
    /// command runs with the person's own rights is the platform, not a package
    /// that is missing.
    pub(crate) fn has_a_jail(self) -> bool {
        matches!(self, Host::Linux)
    }
}

/// What `auto` owes the person when the jail is not there: one sentence, in the
/// language they read, with the reason that is true on this machine.
pub(crate) fn auto_notice(lang: &LanguageIdentifier, host: Host, problem: JailProblem) -> String {
    if !host.has_a_jail() {
        return i18n::t(
            lang,
            "auto-jail-no-platform",
            &[("platform", &host.name())],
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
pub(crate) fn status_row(lang: &LanguageIdentifier, host: Host, status: &JailStatus) -> String {
    if *status == JailStatus::Disabled {
        return i18n::t_simple(lang, "status-auto-jail-off").to_string();
    }
    if !host.has_a_jail() {
        return i18n::t(
            lang,
            "status-auto-jail-no-platform",
            &[("platform", &host.name())],
        )
        .to_string();
    }
    let key = match status {
        JailStatus::Ready => "status-auto-jail",
        JailStatus::Missing => "status-auto-jail-missing",
        JailStatus::CannotStart(_) => "status-auto-jail-cannot-start",
        JailStatus::Disabled => "status-auto-jail-off",
    };
    i18n::t_simple(lang, key).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::i18n::{lang_en, lang_es};

    /// The two reasons, in both languages: Linux names the package it cannot
    /// find, and a platform that never had a jail says so instead of blaming
    /// one — with who is left looking at the risky calls.
    #[test]
    fn the_notice_gives_the_reason_of_the_platform() {
        // Linux: bwrap is the reason, and there are two ways for it to be gone.
        let missing_es = auto_notice(&lang_es(), Host::Linux, JailProblem::Missing);
        assert!(
            missing_es.contains("No encuentro bwrap"),
            "the Linux sentence names the package: {missing_es}"
        );
        let missing_en = auto_notice(&lang_en(), Host::Linux, JailProblem::Missing);
        assert!(missing_en.contains("bwrap not found"), "{missing_en}");
        let cannot_es = auto_notice(&lang_es(), Host::Linux, JailProblem::CannotStart);
        assert!(
            cannot_es.contains("bwrap no arranca"),
            "installed is not the same as working: {cannot_es}"
        );
        let cannot_en = auto_notice(&lang_en(), Host::Linux, JailProblem::CannotStart);
        assert!(cannot_en.contains("does not start"), "{cannot_en}");

        // Windows: no jail on that platform, and the sentence says what runs
        // the command and what still watches it.
        let windows_es = auto_notice(&lang_es(), Host::Windows, JailProblem::Missing);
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
        let windows_en = auto_notice(&lang_en(), Host::Windows, JailProblem::Missing);
        assert!(
            windows_en.contains("On Windows")
                && windows_en.contains("your permissions")
                && windows_en.contains("reviewer"),
            "the English sentence says the same: {windows_en}"
        );

        // macOS has no jail either, and it is not Windows: the platform the
        // sentence names has to be the one the person is looking at.
        let macos_es = auto_notice(&lang_es(), Host::MacOs, JailProblem::Missing);
        assert!(macos_es.contains("macOS"), "{macos_es}");
        assert!(!macos_es.contains("Windows"), "{macos_es}");

        assert_ne!(windows_es, windows_en, "the two languages are not one sentence");
        // `CannotStart` cannot happen where there is no bwrap to start, and the
        // sentence does not depend on a probe that never ran.
        assert_eq!(
            windows_es,
            auto_notice(&lang_es(), Host::Windows, JailProblem::CannotStart),
            "Windows does not talk about a bwrap that was never there"
        );
    }

    /// `/status` carries the same news while the mode lasts, in both languages,
    /// and it does not blame a package the platform was never going to have.
    #[test]
    fn the_status_row_gives_the_reason_of_the_platform() {
        let linux = status_row(&lang_es(), Host::Linux, &JailStatus::Missing);
        assert!(linux.contains("no encuentro bwrap"), "{linux}");
        let ready = status_row(&lang_es(), Host::Linux, &JailStatus::Ready);
        assert!(ready.contains("activa (bwrap)"), "{ready}");

        let windows = status_row(&lang_es(), Host::Windows, &JailStatus::Missing);
        assert!(
            windows.contains("no hay jaula") && windows.contains("Windows"),
            "the row says which platform has no jail: {windows}"
        );
        assert!(!windows.contains("bwrap"), "{windows}");
        let windows_en = status_row(&lang_en(), Host::Windows, &JailStatus::Ready);
        assert!(
            windows_en.contains("no jail on Windows"),
            "even a probe that claims a jail cannot make Windows have one: {windows_en}"
        );

        // The person's own switch is the reason wherever it is set: it is not a
        // missing package, and it is not the platform either.
        for host in [Host::Linux, Host::MacOs, Host::Windows] {
            let off = status_row(&lang_es(), host, &JailStatus::Disabled);
            assert!(
                off.contains("apagada a mano"),
                "a jail turned off by hand is named as such: {off}"
            );
        }
    }

    /// `cfg!` is what a real build reads; asking `here()` must never panic and
    /// must answer the platform this test is compiled for.
    #[test]
    fn this_platform_answers_for_itself() {
        let here = Host::here();
        assert_eq!(here.has_a_jail(), cfg!(target_os = "linux"));
        assert!(!here.name().is_empty());
        if cfg!(windows) {
            assert_eq!(here, Host::Windows);
        } else if cfg!(target_os = "macos") {
            assert_eq!(here, Host::MacOs);
        } else {
            assert_eq!(here, Host::Linux);
        }
    }
}
