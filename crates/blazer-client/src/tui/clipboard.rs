use crate::tui::i18n::t_simple;
use unic_langid::LanguageIdentifier;

pub fn try_copy_to_clipboard(text: &str) -> bool {
    // A test build never touches the person's clipboard: the suite has no
    // business replacing what they copied, and a headless runner has no
    // clipboard to reach anyway. Report success so the caller's path is the
    // normal one; the door records the attempt (see `machine_guard`).
    if crate::tui::machine_guard::barred() {
        crate::tui::machine_guard::stopped(crate::tui::machine_guard::MachineExit::CopyToClipboard);
        return true;
    }
    #[cfg(target_os = "windows")]
    {
        if let Ok(mut clipboard) = arboard::Clipboard::new() {
            return clipboard.set_text(text).is_ok();
        }
        return false;
    }

    #[cfg(target_os = "macos")]
    {
        return feed_program("pbcopy", &[], text);
    }

    #[cfg(target_os = "linux")]
    {
        const TOOLS: &[(&str, &[&str])] = &[
            ("wl-copy", &[]),
            ("xclip", &["-selection", "clipboard"]),
            ("xsel", &["--clipboard", "--input"]),
        ];
        for (program, args) in TOOLS {
            if feed_program(program, args, text) {
                return true;
            }
        }
        return false;
    }

    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    false
}

/// Runs a clipboard program with `text` on its stdin and reports whether it
/// accepted it.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn feed_program(program: &str, args: &[&str], text: &str) -> bool {
    use std::io::Write;
    let mut command = std::process::Command::new(program);
    command.args(args);
    command.stdin(std::process::Stdio::piped());
    command.stdout(std::process::Stdio::null());
    command.stderr(std::process::Stdio::null());
    let Ok(mut child) = command.spawn() else {
        return false;
    };
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(text.as_bytes());
    }
    child.wait().is_ok_and(|status| status.success())
}

/// Toast body for a Ctrl+C attempt. The shortcut used to discard the copy
/// result, so a dead clipboard (no pbcopy, no X/Wayland server) looked
/// exactly like a successful copy — the only way to tell them apart was the
/// text still being selected.
///
/// Translated like the rest of the TUI: this text reaches the user, and it used
/// to be Spanish in an English session.
pub fn copy_result_message(lang: &LanguageIdentifier, copied: bool) -> String {
    if copied {
        t_simple(lang, "clipboard-copied").into_owned()
    } else {
        t_simple(lang, "clipboard-copy-failed").into_owned()
    }
}

/// Push the copy outcome as a toast. Extracted from the run loop so the
/// feedback is testable without a terminal.
pub fn push_copy_toast(
    toasts: &mut crate::tui::toast::Toasts,
    lang: &LanguageIdentifier,
    copied: bool,
) {
    toasts.push(
        if copied {
            crate::tui::toast::ToastKind::Success
        } else {
            crate::tui::toast::ToastKind::Error
        },
        "Blazer",
        copy_result_message(lang, copied),
    );
}

#[cfg(test)]
mod copy_result_message_tests {
    use super::*;
    use crate::tui::i18n::{lang_en, lang_es};

    // The run loop calls push_copy_toast after every Ctrl+C; the clipboard
    // itself is usually unavailable in tests, so the toast decision is what is
    // pinned.
    #[test]
    fn a_successful_copy_pushes_a_copied_toast_and_a_failed_one_a_warning() {
        let mut toasts = crate::tui::toast::Toasts::default();
        assert!(toasts.is_empty());
        let lang = lang_es();

        push_copy_toast(&mut toasts, &lang, true);
        assert_eq!(toasts.iter().count(), 1, "one toast after copying");
        assert_eq!(
            toasts.iter().next().unwrap().body,
            t_simple(&lang, "clipboard-copied"),
            "the toast says the copy worked"
        );

        push_copy_toast(&mut toasts, &lang, false);
        assert_eq!(toasts.iter().count(), 2, "one toast per attempt");
        assert_eq!(
            toasts.iter().nth(1).unwrap().body,
            t_simple(&lang, "clipboard-copy-failed"),
            "the toast says the copy failed"
        );
    }

    /// Before the barrier a Ctrl+C test wrote the person's clipboard. In a
    /// test build both directions stop at the door and no clipboard program
    /// runs (`Sentinels` pins that half).
    #[test]
    fn a_test_build_never_reaches_the_clipboard() {
        let sentinels = crate::tui::machine_guard_tests::Sentinels::install();
        blazer_common::machine_guard::forget_attempts();

        assert!(try_copy_to_clipboard("texto de una prueba"));
        assert_eq!(try_paste_from_clipboard(), None);

        let asked = blazer_common::machine_guard::attempts();
        assert!(
            asked.contains(&crate::tui::machine_guard::MachineExit::CopyToClipboard),
            "{asked:?}"
        );
        assert!(
            asked.contains(&crate::tui::machine_guard::MachineExit::PasteFromClipboard),
            "{asked:?}"
        );
        assert!(
            sentinels.ran().is_empty(),
            "no clipboard program may run: {:?}",
            sentinels.ran()
        );
    }

    /// The bug: both strings were literals, so an English session was told
    /// «Copiado» / «No se pudo copiar».
    #[test]
    fn the_copy_toast_speaks_the_language_of_the_session() {
        let en = lang_en();
        assert_eq!(copy_result_message(&en, true), "Copied");
        assert_eq!(copy_result_message(&en, false), "Could not copy");
        assert_eq!(copy_result_message(&lang_es(), true), "Copiado");
        assert_eq!(copy_result_message(&lang_es(), false), "No se pudo copiar");
    }
}

pub fn try_paste_from_clipboard() -> Option<String> {
    // Same barrier as the copy: a test build reports "nothing on the
    // clipboard" instead of reading the person's.
    if crate::tui::machine_guard::barred() {
        crate::tui::machine_guard::stopped(crate::tui::machine_guard::MachineExit::PasteFromClipboard);
        return None;
    }
    #[cfg(target_os = "windows")]
    {
        // Use Win32 API via arboard — avoids PowerShell subprocess (~300ms startup penalty)
        if let Ok(mut clipboard) = arboard::Clipboard::new() {
            if let Ok(text) = clipboard.get_text() {
                let trimmed = text.trim_end_matches(['\r', '\n']).to_string();
                if !trimmed.is_empty() {
                    return Some(trimmed);
                }
            }
        }
        return None;
    }

    #[cfg(target_os = "macos")]
    {
        if let Ok(out) = std::process::Command::new("pbpaste")
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .output()
        {
            if out.status.success() {
                return Some(String::from_utf8_lossy(&out.stdout).into_owned());
            }
        }
    }

    #[cfg(target_os = "linux")]
    {
        // In-process first: `arboard` asks the compositor (Wayland's data
        // control protocol) or the X server directly, with no program to start.
        // Measured on this machine (lote 138, `informe-vibe-lote-138`): the
        // same text read costs 45 ms p50 / 69 ms p95 as `wl-paste
        // --no-newline` and 7 ms p50 / 10 ms p95 through arboard, and a cold
        // `wl-paste` went past 120 ms.
        //
        // Only a failed connection falls through to the programs: when arboard
        // reaches a clipboard, its answer is the clipboard's — no text there
        // means `wl-paste` would find the same. A session arboard cannot reach
        // (an X server without DISPLAY, a Wayland socket it may not open) still
        // has `wl-paste`, `xclip` and `xsel`.
        if let Ok(mut clipboard) = arboard::Clipboard::new() {
            return clipboard
                .get_text()
                .ok()
                // The same ending as Windows: a copied line arrives with its
                // newline, and the box already has one.
                .map(|text| text.trim_end_matches(['\r', '\n']).to_string())
                .filter(|text| !text.is_empty());
        }
        for (program, args) in &[
            ("wl-paste", vec!["--no-newline"]),
            ("xclip", vec!["-selection", "clipboard", "-o"]),
            ("xsel", vec!["--clipboard", "--output"]),
        ] {
            if let Ok(out) = std::process::Command::new(program)
                .args(args)
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::null())
                .output()
            {
                if out.status.success() {
                    if let Ok(text) = String::from_utf8(out.stdout) {
                        return Some(text);
                    }
                    return None;
                }
            }
        }
    }

    #[cfg(not(target_os = "windows"))]
    None
}
