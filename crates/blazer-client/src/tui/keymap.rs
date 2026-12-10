//! The one door a terminal key goes through before any modal sees it.
//!
//! The terminals disagree on shapes, not on meanings: Ctrl+V arrives as
//! `Char('v')+CONTROL` in kitty, as a bracketed paste in Windows Terminal,
//! and never in a terminal that keeps the chord for itself; Shift+Enter is
//! `CSI 13;2u` with a keyboard protocol and a plain CR without one; Ctrl+J is
//! the newline every terminal can send, because raw mode keeps 0x0A for it.
//! This module turns those shapes into [`InputAction`]s once, at the top of
//! the run loop, so the composer and the modals below only ever see the
//! canonical key or an action that is applied in one place.
//!
//! The per-terminal answers are in [`super::terminal`]; the prose table is
//! `docs/terminal-keyboard-support.md`.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::paste::{paste_shortcut, Clipboard, PasteRead, PasteShortcut};

/// What a key means to Blazer, once the terminal's shape is set aside.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum InputAction {
    /// A canonical key: every arm of the dispatcher understands it.
    Key(KeyEvent),
    /// Send the message. Enter, in every terminal.
    Submit,
    /// Cancel, close or go back. Esc, in every terminal.
    Cancel,
    /// A line break inside the message: Shift+Enter where the terminal can
    /// tell it apart, Ctrl+J everywhere.
    Newline,
    /// Text the terminal pasted (bracketed paste, or Ctrl+Shift+V in the
    /// terminals that paste on their own).
    PasteText(String),
    /// Ctrl+V: the clipboard's text, or its image when there is no text.
    PasteClipboard,
    /// Alt+V: the clipboard's image, whatever else the clipboard carries.
    PasteImage,
}

impl InputAction {
    /// What this paste has to read from the clipboard, when it has to read at
    /// all.
    ///
    /// The read is the slow half of a paste (a `wl-paste` process on Linux, an
    /// OS round trip on Windows), so the run loop asks for exactly this once,
    /// on a worker, and applies the answer when it lands. A terminal paste that
    /// arrived with its text has nothing to read: the text is already here.
    pub(super) fn paste_read(&self) -> Option<PasteRead> {
        match self {
            Self::PasteText(text) if text.is_empty() => Some(PasteRead::Image),
            Self::PasteClipboard => Some(PasteRead::TextThenImage),
            Self::PasteImage => Some(PasteRead::Image),
            _ => None,
        }
    }

    /// The canonical key the existing dispatcher handles, for the actions
    /// that are a key in the end. Paste and newline are applied directly and
    /// never reach a modal.
    pub(super) fn as_key(&self) -> Option<KeyEvent> {
        match self {
            Self::Key(key) => Some(*key),
            Self::Submit => Some(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            Self::Cancel => Some(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)),
            Self::Newline | Self::PasteText(_) | Self::PasteClipboard | Self::PasteImage => None,
        }
    }
}

/// Translate one normalized key event into what Blazer means by it.
///
/// Called after `normalize_altgr` and `paste_burst.classify`, so AltGr
/// punctuation is already a character and a newline inside a paste is already
/// Shift+Enter.
pub(super) fn translate_key(key: KeyEvent) -> InputAction {
    match key.code {
        // Esc keeps every meaning it has further down; the layer only
        // guarantees that every terminal's cancel arrives as this key.
        KeyCode::Esc => InputAction::Cancel,
        KeyCode::Enter if key.modifiers == KeyModifiers::NONE => InputAction::Submit,
        // Shift+Enter reaches us only from terminals with a keyboard
        // protocol (or from a paste, which `PasteBurst` already turned into
        // this shape); everywhere else the terminal sends a plain CR.
        KeyCode::Enter if key.modifiers == KeyModifiers::SHIFT => InputAction::Newline,
        // Ctrl+J is 0x0A, which raw mode keeps for us: the one line break
        // every terminal can send, protocol or not.
        KeyCode::Char('j') if key.modifiers == KeyModifiers::CONTROL => InputAction::Newline,
        // The paste chords keep one table, lot 58's `paste_shortcut`: Ctrl
        // anywhere is text (Ctrl+V, Ctrl+Shift+V, Ctrl+Alt+V — the last two
        // are what the terminals that keep Ctrl+V leave us), Alt without
        // Ctrl is the image alone. Windows Terminal, VS Code and Warp keep
        // Ctrl+V for their own paste; those never get here.
        KeyCode::Char('v' | 'V') => match paste_shortcut(key.modifiers) {
            Some(PasteShortcut::Text) => InputAction::PasteClipboard,
            Some(PasteShortcut::Image) => InputAction::PasteImage,
            None => InputAction::Key(key),
        },
        _ => InputAction::Key(key),
    }
}

impl super::App {
    /// Apply an action that is not a key. Returns whether something changed
    /// and the screen should be drawn.
    ///
    /// Modals never see a paste or a newline: the paste goes to the modal's
    /// own field through the same sinks the text input uses, and a newline
    /// only exists in the composer.
    pub(super) fn apply_input_action(
        &mut self,
        action: InputAction,
        clipboard: &mut dyn Clipboard,
    ) -> bool {
        // A paste or a line break is a keystroke like any other: the guard has
        // to see it, or a prompt that appears right after one is born armed
        // and the next Enter answers it instead of the message.
        self.note_key_for_prompt_guard(std::time::Instant::now());
        match action {
            InputAction::PasteText(text) => {
                if !self.startup_complete {
                    return false;
                }
                // One table decides where a paste goes, modal fields and
                // filters included: lot 58's `paste_text_with`. A modal that
                // no handler names swallows it, and the composer behind the
                // modal never takes it.
                self.paste_text_with(&text, clipboard);
                true
            }
            InputAction::PasteClipboard => {
                let text = clipboard.text().unwrap_or_default();
                // With no text the same sink tries the image and, if there
                // is none, says once where an image can come from.
                self.paste_text_with(&text, clipboard);
                true
            }
            InputAction::PasteImage => {
                // An image belongs to the composer: a modal is not a place
                // to attach one, and it must not be attached behind it.
                if self.modal.is_some() {
                    return false;
                }
                match self.paste_clipboard_image(clipboard) {
                    Ok(_) => true,
                    Err(error) => {
                        // Alt+V failed: say why, always. The notice about a
                        // terminal that keeps Ctrl+V belongs to the empty
                        // paste such a terminal leaves behind (see
                        // `paste_text_with`); here it answered "use Alt+V" to
                        // somebody who had just pressed it and hid the
                        // actionable error — an empty clipboard, a Wayland
                        // session without `wl-clipboard`, an image too big.
                        //
                        // Over SSH the one thing worth adding is why no
                        // shortcut can reach the picture: Alt+V reads the
                        // remote machine's clipboard.
                        if self.terminal_profile.ssh {
                            self.note_image_paste_unavailable();
                        }
                        self.toasts.push(
                            crate::tui::toast::ToastKind::Warning,
                            "Blazer",
                            error,
                        );
                        true
                    }
                }
            }
            InputAction::Newline => {
                if self.modal.is_some() || !self.startup_complete {
                    return false;
                }
                let Some(session) = self.active_session_mut() else {
                    return false;
                };
                session.input.insert(session.input_cursor, '\n');
                session.input_cursor += 1;
                true
            }
            // The keys and the two actions that are keys in the end are
            // handed to the dispatcher by `as_key`.
            InputAction::Key(_) | InputAction::Submit | InputAction::Cancel => false,
        }
    }

    /// Say once that this terminal keeps Ctrl+V for itself, and name what
    /// still works. Returns whether a notice was raised.
    ///
    /// `paste_text_with` calls this when a paste brought nothing, so an empty
    /// bracketed paste and a Ctrl+V with no text share one notice.
    pub(super) fn note_image_paste_unavailable(&mut self) -> bool {
        if self.image_paste_hint_shown {
            return false;
        }
        let keys = self.terminal_profile.keys();
        let key = if keys.image_paste == crate::tui::terminal::ImagePaste::RemoteClipboard {
            // Over SSH Alt+V reads the remote machine's clipboard, which is
            // the one that has no picture; only a file can cross.
            "image-paste-ssh-hint"
        } else if keys.ctrl_v == crate::tui::terminal::Delivery::Paste {
            "image-paste-terminal-hint"
        } else {
            // Ctrl+V reaches the app: an empty clipboard is just empty, and
            // the generic hint already says so.
            return false;
        };
        let body = crate::tui::i18n::t(
            &self.lang,
            key,
            &[("terminal", &self.terminal_profile.family.display_name())],
        )
        .to_string();
        self.toasts.push(
            crate::tui::toast::ToastKind::Warning,
            "Blazer",
            body,
        );
        self.image_paste_hint_shown = true;
        true
    }
}

#[cfg(test)]
mod translate_tests {
    use super::*;

    fn translated(code: KeyCode, modifiers: KeyModifiers) -> InputAction {
        translate_key(KeyEvent::new(code, modifiers))
    }

    #[test]
    fn plain_enter_is_send_and_escape_is_cancel() {
        assert_eq!(
            translated(KeyCode::Enter, KeyModifiers::NONE),
            InputAction::Submit
        );
        assert_eq!(translated(KeyCode::Esc, KeyModifiers::NONE), InputAction::Cancel);
    }

    #[test]
    fn shift_enter_is_a_newline() {
        assert_eq!(
            translated(KeyCode::Enter, KeyModifiers::SHIFT),
            InputAction::Newline
        );
    }

    #[test]
    fn ctrl_j_is_a_newline_in_every_terminal() {
        assert_eq!(
            translated(KeyCode::Char('j'), KeyModifiers::CONTROL),
            InputAction::Newline
        );
        assert_eq!(
            translated(KeyCode::Char('J'), KeyModifiers::CONTROL | KeyModifiers::SHIFT),
            InputAction::Key(KeyEvent::new(
                KeyCode::Char('J'),
                KeyModifiers::CONTROL | KeyModifiers::SHIFT
            )),
            "a modified J is somebody else's chord"
        );
    }

    #[test]
    fn ctrl_v_and_ctrl_shift_v_paste_the_clipboard() {
        for modifiers in [
            KeyModifiers::CONTROL,
            KeyModifiers::CONTROL | KeyModifiers::SHIFT,
        ] {
            assert_eq!(
                translated(KeyCode::Char('v'), modifiers),
                InputAction::PasteClipboard,
                "{modifiers:?}"
            );
        }
    }

    #[test]
    fn alt_v_is_the_image() {
        assert_eq!(
            translated(KeyCode::Char('v'), KeyModifiers::ALT),
            InputAction::PasteImage
        );
        assert_eq!(
            translated(KeyCode::Char('V'), KeyModifiers::ALT | KeyModifiers::SHIFT),
            InputAction::PasteImage
        );
    }

    #[test]
    fn a_modified_enter_is_left_to_the_dispatcher() {
        for modifiers in [
            KeyModifiers::CONTROL,
            KeyModifiers::CONTROL | KeyModifiers::SHIFT,
            KeyModifiers::ALT,
        ] {
            assert_eq!(
                translated(KeyCode::Enter, modifiers),
                InputAction::Key(KeyEvent::new(KeyCode::Enter, modifiers)),
                "{modifiers:?}: Ctrl+Enter sends a reminder, Alt+Enter is free"
            );
        }
    }

    #[test]
    fn a_plain_letter_is_still_a_key() {
        assert_eq!(
            translated(KeyCode::Char('a'), KeyModifiers::NONE),
            InputAction::Key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE))
        );
    }

    /// What a paste asks the clipboard for (lote 138): a text paste that
    /// arrived with its text asks for nothing, and Ctrl+V asks for the text
    /// first so an image costs nothing when there is text to paste.
    #[test]
    fn a_paste_asks_the_clipboard_only_for_what_it_is_going_to_use() {
        assert_eq!(InputAction::PasteText("hola".into()).paste_read(), None);
        assert_eq!(
            InputAction::PasteClipboard.paste_read(),
            Some(PasteRead::TextThenImage)
        );
        assert_eq!(InputAction::PasteImage.paste_read(), Some(PasteRead::Image));
        assert_eq!(
            InputAction::PasteText(String::new()).paste_read(),
            Some(PasteRead::Image),
            "an empty terminal paste is a paste that found no text"
        );
        assert_eq!(InputAction::Newline.paste_read(), None);
        assert_eq!(InputAction::Cancel.paste_read(), None);
    }

    #[test]
    fn submit_and_cancel_become_the_keys_the_dispatcher_already_knows() {
        assert_eq!(
            InputAction::Submit.as_key(),
            Some(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
        );
        assert_eq!(
            InputAction::Cancel.as_key(),
            Some(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE))
        );
        assert_eq!(
            InputAction::Newline.as_key(),
            None,
            "a newline is applied, not handed to a modal"
        );
        assert_eq!(InputAction::PasteClipboard.as_key(), None);
    }
}

#[cfg(test)]
mod apply_tests {
    use super::*;

    /// A clipboard that never touches the machine's: the suite cannot depend
    /// on what somebody left copied.
    struct FakeClipboard {
        text: Option<String>,
        image: Option<String>,
        image_reads: usize,
    }

    impl FakeClipboard {
        fn empty() -> Self {
            Self {
                text: None,
                image: None,
                image_reads: 0,
            }
        }

        fn with_text(text: &str) -> Self {
            Self {
                text: Some(text.to_string()),
                ..Self::empty()
            }
        }

        fn with_image(path: &str) -> Self {
            Self {
                image: Some(path.to_string()),
                ..Self::empty()
            }
        }
    }

    impl Clipboard for FakeClipboard {
        fn text(&mut self) -> Option<String> {
            self.text.clone()
        }

        fn image(&mut self) -> Result<String, String> {
            self.image_reads += 1;
            self.image.clone().ok_or_else(|| "no image".to_string())
        }
    }

    fn app_ready() -> super::super::App {
        let mut app = super::super::App::default();
        app.startup_complete = true;
        app
    }

    #[test]
    fn pasted_text_lands_in_the_composer() {
        let mut app = app_ready();
        let mut clipboard = FakeClipboard::empty();

        assert!(app.apply_input_action(
            InputAction::PasteText("hola que tal".into()),
            &mut clipboard
        ));

        assert_eq!(app.active_session().unwrap().input, "hola que tal");
        assert_eq!(clipboard.image_reads, 0, "text never looks at the image");
    }

    #[test]
    fn ctrl_v_types_the_clipboard_text_and_does_not_ask_for_an_image() {
        let mut app = app_ready();
        let mut clipboard = FakeClipboard::with_text("desde el portapapeles");

        assert!(app.apply_input_action(InputAction::PasteClipboard, &mut clipboard));

        assert_eq!(
            app.active_session().unwrap().input,
            "desde el portapapeles"
        );
        assert_eq!(clipboard.image_reads, 0, "text wins, always");
    }

    #[test]
    fn ctrl_v_with_no_text_attaches_the_image() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("captura.png");
        std::fs::write(&path, b"\x89PNG\r\n\x1a\n").unwrap();
        let mut app = app_ready();
        let mut clipboard = FakeClipboard::with_image(&path.to_string_lossy());

        assert!(app.apply_input_action(InputAction::PasteClipboard, &mut clipboard));

        assert_eq!(clipboard.image_reads, 1);
        assert_eq!(app.active_session().unwrap().input, "[Image 1]");
    }

    #[test]
    fn alt_v_attaches_the_image_even_when_the_terminal_sent_no_paste() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("captura.png");
        std::fs::write(&path, b"\x89PNG\r\n\x1a\n").unwrap();
        let mut app = app_ready();
        let mut clipboard = FakeClipboard::with_image(&path.to_string_lossy());

        assert!(app.apply_input_action(InputAction::PasteImage, &mut clipboard));

        assert_eq!(app.active_session().unwrap().input, "[Image 1]");
    }

    #[test]
    fn a_newline_goes_where_the_cursor_is_and_nowhere_with_a_modal_open() {
        let mut app = app_ready();
        let mut clipboard = FakeClipboard::empty();
        {
            let session = app.active_session_mut().unwrap();
            session.input = "uno".into();
            session.input_cursor = 3;
        }

        assert!(app.apply_input_action(InputAction::Newline, &mut clipboard));
        assert_eq!(app.active_session().unwrap().input, "uno\n");

        app.modal = Some(super::super::AppModal::ImagePreview("shot.png".into()));
        assert!(
            !app.apply_input_action(InputAction::Newline, &mut clipboard),
            "a modal owns the keyboard; the composer behind it must not change"
        );
        assert_eq!(app.active_session().unwrap().input, "uno\n");
    }

    #[test]
    fn an_empty_paste_says_so_and_only_in_the_composer() {
        let mut app = app_ready();
        let mut clipboard = FakeClipboard::empty();

        assert!(app.apply_input_action(InputAction::PasteText(String::new()), &mut clipboard));
        assert_eq!(
            app.toasts.iter().count(),
            1,
            "the person pressed paste and nothing came"
        );

        app.modal = Some(super::super::AppModal::ImagePreview("shot.png".into()));
        app.apply_input_action(InputAction::PasteText(String::new()), &mut clipboard);
        assert_eq!(
            app.toasts.iter().count(),
            1,
            "a modal owns the paste: it must not report a composer failure"
        );
    }

    #[test]
    fn a_paste_never_lands_behind_a_modal_that_has_no_field() {
        let mut app = app_ready();
        app.modal = Some(super::super::AppModal::ImagePreview("shot.png".into()));
        let mut clipboard = FakeClipboard::empty();

        app.apply_input_action(InputAction::PasteText("no".into()), &mut clipboard);

        assert_eq!(
            app.active_session().unwrap().input,
            "",
            "the composer of the session behind the modal keeps its draft"
        );
    }

    fn app_in(family: crate::tui::terminal::TerminalFamily) -> super::super::App {
        let mut app = app_ready();
        app.lang = crate::tui::i18n::lang_en();
        app.terminal_profile = crate::tui::terminal::TerminalProfile {
            family,
            ..Default::default()
        };
        app
    }

    fn hint_bodies(app: &super::super::App) -> Vec<String> {
        app.toasts
            .iter()
            .filter(|toast| toast.body.contains("/attach"))
            .map(|toast| toast.body.clone())
            .collect()
    }

    /// Review of lot 61 (A2): Alt+V used to answer with the notice about a
    /// terminal that keeps Ctrl+V — "usa Alt+V para la imagen" — to somebody
    /// who had just pressed Alt+V, and the clipboard's own error (no image,
    /// Wayland without `wl-clipboard`, an image too big) was hidden.
    #[test]
    fn alt_v_with_no_image_says_the_error_and_never_the_way_out() {
        let mut app = app_in(crate::tui::terminal::TerminalFamily::VsCode);
        let mut clipboard = FakeClipboard::empty();

        app.apply_input_action(InputAction::PasteImage, &mut clipboard);

        let bodies: Vec<String> = app.toasts.iter().map(|toast| toast.body.clone()).collect();
        assert_eq!(
            bodies,
            vec!["no image".to_string()],
            "the clipboard's error is the whole story: {bodies:?}"
        );

        // An error is not a notice said once: the next try says it again.
        app.apply_input_action(InputAction::PasteImage, &mut clipboard);
        assert_eq!(app.toasts.iter().count(), 2, "the error is not swallowed");
    }

    #[test]
    fn an_empty_paste_is_what_names_the_terminal_and_the_way_out_once() {
        // A terminal that really keeps Ctrl+V: Windows Terminal (and VS Code
        // on Windows, which the per-OS table below covers — on Linux Ctrl+V
        // reaches the application, so there is nothing to explain).
        let mut app = app_in(crate::tui::terminal::TerminalFamily::WindowsTerminal);
        let mut clipboard = FakeClipboard::empty();

        // An empty paste from the terminal (a Ctrl+V it kept for itself, an
        // image-only clipboard) is the one case where the notice is true.
        app.apply_input_action(InputAction::PasteText(String::new()), &mut clipboard);
        app.apply_input_action(InputAction::PasteText(String::new()), &mut clipboard);

        let hints = hint_bodies(&app);
        assert_eq!(hints.len(), 1, "the notice is said once, not on every try");
        assert!(
            hints[0].contains("Alt+V"),
            "the shortcut that always arrives must be named: {}",
            hints[0]
        );
        assert!(
            hints[0].contains("Windows Terminal"),
            "the notice names the terminal that keeps the chord: {}",
            hints[0]
        );
        assert!(
            hints[0].contains("drag"),
            "dragging the file is the other way in: {}",
            hints[0]
        );
    }

    #[test]
    fn a_terminal_that_sends_ctrl_v_keeps_the_plain_empty_paste_hint() {
        let mut app = app_in(crate::tui::terminal::TerminalFamily::Kitty);
        let mut clipboard = FakeClipboard::empty();

        app.apply_input_action(InputAction::PasteClipboard, &mut clipboard);

        assert!(
            hint_bodies(&app).is_empty(),
            "Ctrl+V reaches the app here: the clipboard is just empty, the terminal is not in the way"
        );
        assert_eq!(app.toasts.iter().count(), 1, "the generic hint is enough");
    }

    #[test]
    fn an_empty_paste_in_a_terminal_that_keeps_ctrl_v_names_alt_v_and_attach() {
        let mut app = app_in(crate::tui::terminal::TerminalFamily::WindowsTerminal);
        let mut clipboard = FakeClipboard::empty();

        app.apply_input_action(InputAction::PasteText(String::new()), &mut clipboard);

        let hints = hint_bodies(&app);
        assert_eq!(hints.len(), 1);
        assert!(hints[0].contains("Windows Terminal"));
        assert!(hints[0].contains("Alt+V"));
    }

    #[test]
    fn over_ssh_the_hint_names_the_remote_clipboard_and_does_not_promise_alt_v() {
        let mut app = app_in(crate::tui::terminal::TerminalFamily::Vte);
        app.terminal_profile.ssh = true;
        let mut clipboard = FakeClipboard::empty();

        app.apply_input_action(InputAction::PasteImage, &mut clipboard);

        let hints = hint_bodies(&app);
        assert_eq!(hints.len(), 1);
        assert!(
            hints[0].to_lowercase().contains("ssh"),
            "the notice says why the clipboard has nothing: {}",
            hints[0]
        );
        assert!(
            !hints[0].contains("Alt+V"),
            "Alt+V reads the remote clipboard too; promising it would be a lie: {}",
            hints[0]
        );
        assert!(
            app.toasts
                .iter()
                .any(|toast| toast.body == "no image"),
            "the hint explains the SSH case, the error still says what failed"
        );
    }

    #[test]
    fn the_two_paste_hints_are_written_in_both_languages() {
        use crate::tui::i18n::{lang_en, lang_es, t};

        for lang in [lang_es(), lang_en()] {
            let terminal = t(
                &lang,
                "image-paste-terminal-hint",
                &[("terminal", &"VS Code")],
            );
            assert!(
                !terminal.contains("{missing"),
                "the terminal hint exists in {lang}: {terminal}"
            );
            assert!(terminal.contains("VS Code"));
            assert!(terminal.contains("/attach"));

            let ssh = t(&lang, "image-paste-ssh-hint", &[]);
            assert!(
                !ssh.contains("{missing"),
                "the SSH hint exists in {lang}: {ssh}"
            );
            assert!(ssh.contains("/attach"));
        }
    }

    /// Review of lot 61 (A1): a paste is a keystroke. It used to leave the
    /// guard's clock at the last typed character, so a permission born right
    /// after the paste was armed and the next Enter approved a tool.
    #[test]
    fn a_paste_right_before_a_permission_does_not_arm_it() {
        use std::time::{Duration, Instant};

        let mut app = app_ready();
        let mut clipboard = FakeClipboard::empty();
        // The person typed this line five seconds ago and has been reading
        // it since; the paste is the only thing that happened now.
        app.prompt_guard
            .take_key(Instant::now() - Duration::from_secs(5));

        app.apply_input_action(InputAction::PasteText("dos\nlineas".into()), &mut clipboard);

        app.active_session_mut().unwrap().pending_approvals =
            vec![crate::tui::models::PendingApproval {
                id: "tool-1".into(),
                tool_name: "run_command".into(),
                args: serde_json::json!({ "command": "cargo test" }),
                risk_warning: None,
                preview: None,
                review_note: None,
            }];
        let prompt = app.pending_prompt_id();
        app.prompt_guard
            .observe(prompt.as_deref(), Instant::now() + Duration::from_millis(300));

        assert!(
            !app.prompt_has_keyboard(),
            "the paste was 300 ms ago: Enter was meant for the message, not the permission"
        );
        assert_eq!(
            app.active_session().unwrap().input,
            "dos\nlineas",
            "the paste landed in the composer like any other paste"
        );
    }
}

#[cfg(test)]
mod terminal_table_tests {
    use super::*;
    use crate::tui::terminal::{Delivery, HostOs, TerminalFamily};

    /// One test per terminal, for the two halves of the table.
    ///
    /// These tests do not parse bytes. crossterm's byte parser is private, so
    /// the `KeyEvent` a sequence becomes is built directly here; what is
    /// pinned is the meaning the layer gives that event, and the six answers
    /// `terminal.rs` gives for the family. The byte column lives in
    /// `docs/terminal-keyboard-support.md`, where it records each terminal's
    /// own contract (review of lot 61, A4: the module used to be called
    /// `terminal_sequences_tests` and claimed to feed the real sequences).
    fn key(code: KeyCode, modifiers: KeyModifiers) -> InputAction {
        translate_key(KeyEvent::new(code, modifiers))
    }

    fn caps(family: TerminalFamily, os: HostOs) -> crate::tui::terminal::TerminalKeys {
        family.keys(os)
    }

    /// ESC is 0x1b everywhere, Enter is 0x0d everywhere: send and cancel are
    /// the same two actions in every terminal, and that is why the layer can
    /// promise it.
    #[test]
    fn enter_sends_and_escape_cancels_in_every_terminal() {
        assert_eq!(key(KeyCode::Enter, KeyModifiers::NONE), InputAction::Submit);
        assert_eq!(key(KeyCode::Esc, KeyModifiers::NONE), InputAction::Cancel);
    }

    /// 0x0a, which raw mode keeps for the application and crossterm reports
    /// as Ctrl+J. No protocol negotiates it, so GNOME Terminal and conhost
    /// have a line break even when they cannot tell Shift+Enter apart.
    #[test]
    fn ctrl_j_is_the_line_break_that_needs_no_protocol() {
        assert_eq!(
            key(KeyCode::Char('j'), KeyModifiers::CONTROL),
            InputAction::Newline
        );
    }

    #[test]
    fn kitty_sends_csi_u_for_shift_enter_ctrl_v_and_alt_v() {
        // Shift+Enter: ESC [ 13 ; 2 u
        assert_eq!(
            key(KeyCode::Enter, KeyModifiers::SHIFT),
            InputAction::Newline
        );
        // Ctrl+V: ESC [ 118 ; 5 u (or 0x16 with REPORT_ALL_KEYS off)
        assert_eq!(
            key(KeyCode::Char('v'), KeyModifiers::CONTROL),
            InputAction::PasteClipboard
        );
        // Ctrl+Shift+V belongs to kitty: it pastes and sends ESC[200~ ... ESC[201~
        assert_eq!(caps(TerminalFamily::Kitty, HostOs::Linux).ctrl_shift_v, Delivery::Paste);
        // Alt+V: ESC [ 118 ; 3 u, or ESC v when the protocol is off
        assert_eq!(
            key(KeyCode::Char('v'), KeyModifiers::ALT),
            InputAction::PasteImage
        );
    }

    #[test]
    fn wezterm_uses_the_same_csi_u_shapes_once_enable_kitty_keyboard_is_on() {
        // Shift+Enter: ESC [ 13 ; 2 u (0x0d while the option is off)
        assert_eq!(
            key(KeyCode::Enter, KeyModifiers::SHIFT),
            InputAction::Newline
        );
        // Ctrl+V: ESC [ 118 ; 5 u (0x16 while the option is off)
        assert_eq!(
            key(KeyCode::Char('v'), KeyModifiers::CONTROL),
            InputAction::PasteClipboard
        );
        // Ctrl+Shift+V: the default Paste key binding, ESC[200~ ... ESC[201~
        assert_eq!(
            caps(TerminalFamily::WezTerm, HostOs::Linux).ctrl_shift_v,
            Delivery::Paste
        );
        // Alt+V: ESC v
        assert_eq!(
            key(KeyCode::Char('v'), KeyModifiers::ALT),
            InputAction::PasteImage
        );
    }

    #[test]
    fn windows_terminal_keeps_ctrl_v_for_paste_and_alt_v_reaches_the_app() {
        let keys = caps(TerminalFamily::WindowsTerminal, HostOs::Windows);
        // Shift+Enter: a console KEY_EVENT_RECORD with SHIFT_PRESSED (ESC [ 13 ; 2 u from 1.25)
        assert_eq!(keys.shift_enter, Delivery::Key);
        assert_eq!(
            key(KeyCode::Enter, KeyModifiers::SHIFT),
            InputAction::Newline
        );
        // Ctrl+V and Ctrl+Shift+V: Windows Terminal's paste, never a key
        assert_eq!(keys.ctrl_v, Delivery::Paste);
        assert_eq!(keys.ctrl_shift_v, Delivery::Paste);
        // Alt+V: ESC v, or CSI 86;47;118;1;2;1_ under win32 input mode
        assert_eq!(
            key(KeyCode::Char('v'), KeyModifiers::ALT),
            InputAction::PasteImage
        );
    }

    #[test]
    fn conhost_pastes_ctrl_v_and_reports_shift_enter_as_a_console_record() {
        let keys = caps(TerminalFamily::ConHost, HostOs::Windows);
        // Shift+Enter: Shift_PRESSED in the key record, so 0x0d keeps its SHIFT
        assert_eq!(keys.shift_enter, Delivery::Key);
        assert_eq!(
            key(KeyCode::Enter, KeyModifiers::SHIFT),
            InputAction::Newline
        );
        // Ctrl+V: the console's own paste
        assert_eq!(keys.ctrl_v, Delivery::Paste);
        // Alt+V: ESC v
        assert_eq!(
            key(KeyCode::Char('v'), KeyModifiers::ALT),
            InputAction::PasteImage
        );
    }

    #[test]
    fn vs_code_keeps_ctrl_shift_v_and_needs_ctrl_j_for_a_newline() {
        let keys = caps(TerminalFamily::VsCode, HostOs::Linux);
        // Shift+Enter: 0x0d, indistinguishable from a plain send unless the
        // kitty setting is on; the layer still understands the CSI-u shape.
        assert_eq!(keys.shift_enter, Delivery::SameAsEnter);
        assert_eq!(key(KeyCode::Enter, KeyModifiers::NONE), InputAction::Submit);
        assert_eq!(
            key(KeyCode::Enter, KeyModifiers::SHIFT),
            InputAction::Newline
        );
        // Ctrl+V: 0x16 on Linux; the workbench's paste is Ctrl+Shift+V there
        // and Ctrl+V only on Windows (review of lot 61, A3).
        assert_eq!(keys.ctrl_v, Delivery::Key);
        // Ctrl+Shift+V: the workbench pastes, ESC[200~ ... ESC[201~
        assert_eq!(keys.ctrl_shift_v, Delivery::Paste);
        assert_eq!(
            caps(TerminalFamily::VsCode, HostOs::Windows).ctrl_v,
            Delivery::Paste,
            "on Windows Ctrl+V is the workbench's paste"
        );
        // Alt+V: ESC v (macOS needs Option as Meta)
        assert_eq!(
            key(KeyCode::Char('v'), KeyModifiers::ALT),
            InputAction::PasteImage
        );
    }

    #[test]
    fn warp_sends_csi_u_since_early_2026_and_pastes_on_ctrl_shift_v() {
        let keys = caps(TerminalFamily::Warp, HostOs::Linux);
        // Shift+Enter: ESC [ 13 ; 2 u
        assert_eq!(keys.shift_enter, Delivery::Key);
        assert_eq!(
            key(KeyCode::Enter, KeyModifiers::SHIFT),
            InputAction::Newline
        );
        // Ctrl+V: 0x16, Warp does not bind it
        assert_eq!(keys.ctrl_v, Delivery::Key);
        assert_eq!(
            key(KeyCode::Char('v'), KeyModifiers::CONTROL),
            InputAction::PasteClipboard
        );
        // Ctrl+Shift+V: Warp's paste on Linux and Windows, not on macOS
        assert_eq!(keys.ctrl_shift_v, Delivery::Paste);
        // Alt+V: ESC v
        assert_eq!(
            key(KeyCode::Char('v'), KeyModifiers::ALT),
            InputAction::PasteImage
        );
    }

    #[test]
    fn gnome_terminal_vte_has_no_protocol_so_shift_enter_is_a_plain_send() {
        let keys = caps(TerminalFamily::Vte, HostOs::Linux);
        // Shift+Enter: 0x0d, VTE ignores SHIFT on Return
        assert_eq!(keys.shift_enter, Delivery::SameAsEnter);
        assert_eq!(key(KeyCode::Enter, KeyModifiers::NONE), InputAction::Submit);
        // Ctrl+V: 0x16, the application gets it
        assert_eq!(keys.ctrl_v, Delivery::Key);
        assert_eq!(
            key(KeyCode::Char('v'), KeyModifiers::CONTROL),
            InputAction::PasteClipboard
        );
        // Ctrl+Shift+V: the documented paste shortcut
        assert_eq!(keys.ctrl_shift_v, Delivery::Paste);
        // Alt+V: ESC v
        assert_eq!(
            key(KeyCode::Char('v'), KeyModifiers::ALT),
            InputAction::PasteImage
        );
    }

    #[test]
    fn alacritty_speaks_csi_u_since_0_13_and_keeps_ctrl_v_for_the_app() {
        let keys = caps(TerminalFamily::Alacritty, HostOs::Linux);
        // Shift+Enter: ESC [ 13 ; 2 u (0x0d before 0.13)
        assert_eq!(keys.shift_enter, Delivery::Key);
        assert_eq!(
            key(KeyCode::Enter, KeyModifiers::SHIFT),
            InputAction::Newline
        );
        // Ctrl+V: 0x16, or ESC [ 118 ; 5 u with the protocol
        assert_eq!(keys.ctrl_v, Delivery::Key);
        assert_eq!(
            key(KeyCode::Char('v'), KeyModifiers::CONTROL),
            InputAction::PasteClipboard
        );
        // Ctrl+Shift+V: the default paste binding
        assert_eq!(keys.ctrl_shift_v, Delivery::Paste);
        // Alt+V: ESC v
        assert_eq!(
            key(KeyCode::Char('v'), KeyModifiers::ALT),
            InputAction::PasteImage
        );
    }

    #[test]
    fn iterm2_reports_shift_enter_and_leaves_ctrl_v_to_the_application() {
        let keys = caps(TerminalFamily::Iterm2, HostOs::MacOs);
        // Shift+Enter: ESC [ 13 ; 2 u
        assert_eq!(keys.shift_enter, Delivery::Key);
        assert_eq!(
            key(KeyCode::Enter, KeyModifiers::SHIFT),
            InputAction::Newline
        );
        // Ctrl+V: 0x16 (paste is Cmd+V)
        assert_eq!(keys.ctrl_v, Delivery::Key);
        assert_eq!(
            key(KeyCode::Char('v'), KeyModifiers::CONTROL),
            InputAction::PasteClipboard
        );
        // Ctrl+Shift+V: ESC [ 118 ; 6 u with the protocol, else 0x16
        assert_eq!(keys.ctrl_shift_v, Delivery::Key);
        assert_eq!(
            key(KeyCode::Char('v'), KeyModifiers::CONTROL | KeyModifiers::SHIFT),
            InputAction::PasteClipboard
        );
        // Option+V composes a character on macOS unless Option is Meta; the
        // ESC v shape is what the layer understands when it arrives.
        assert_eq!(
            key(KeyCode::Char('v'), KeyModifiers::ALT),
            InputAction::PasteImage
        );
    }

    #[test]
    fn ghostty_sends_csi_u_and_pastes_on_ctrl_shift_v() {
        let keys = caps(TerminalFamily::Ghostty, HostOs::Linux);
        // Shift+Enter: ESC [ 13 ; 2 u
        assert_eq!(keys.shift_enter, Delivery::Key);
        assert_eq!(
            key(KeyCode::Enter, KeyModifiers::SHIFT),
            InputAction::Newline
        );
        // Ctrl+V: 0x16 or ESC [ 118 ; 5 u
        assert_eq!(keys.ctrl_v, Delivery::Key);
        assert_eq!(
            key(KeyCode::Char('v'), KeyModifiers::CONTROL),
            InputAction::PasteClipboard
        );
        // Ctrl+Shift+V: Ghostty's paste
        assert_eq!(keys.ctrl_shift_v, Delivery::Paste);
    }

    #[test]
    fn an_unknown_terminal_gets_the_classic_shapes() {
        let keys = caps(TerminalFamily::Unknown, HostOs::Linux);
        // No protocol: Shift+Enter is 0x0d, Ctrl+V is 0x16, Alt+V is ESC v.
        assert_eq!(keys.shift_enter, Delivery::SameAsEnter);
        assert_eq!(keys.ctrl_v, Delivery::Key);
        assert_eq!(
            key(KeyCode::Char('v'), KeyModifiers::CONTROL),
            InputAction::PasteClipboard
        );
        assert_eq!(
            key(KeyCode::Char('v'), KeyModifiers::ALT),
            InputAction::PasteImage
        );
    }

    /// The prose table and the typed one are the same table: a family that
    /// gains a row here without a row in the document fails the suite.
    ///
    /// Review of lot 61 (A4): this used to look for the family's name anywhere
    /// in the page, so any paragraph mentioning "kitty" passed, and it passed
    /// red only against an empty stub. It now reads the Markdown table: the
    /// header row must name the six inputs, and every family needs a row of
    /// its own whose first cell ends with its label in parentheses.
    #[test]
    fn the_documentation_table_has_the_header_and_a_row_per_terminal() {
        const DOC: &str = include_str!("../../../../docs/terminal-keyboard-support.md");
        let rows: Vec<&str> = DOC
            .lines()
            .filter(|line| line.trim_start().starts_with('|'))
            .collect();
        let header = "| Terminal (`label`) | Keyboard protocol | Shift+Enter | Ctrl+V \
                      | Ctrl+Shift+V | Alt+V | Text paste | Image paste |";
        assert!(
            rows.iter().any(|row| row.trim() == header),
            "the table must declare its six inputs; rows found: {rows:#?}"
        );
        for family in TerminalFamily::ALL {
            let marker = format!("(`{}`)", family.label());
            let has_row = rows.iter().any(|row| {
                row.split('|')
                    .nth(1)
                    .is_some_and(|cell| cell.trim().ends_with(&marker))
            });
            assert!(
                has_row,
                "{} has no row of its own in docs/terminal-keyboard-support.md",
                family.label()
            );
        }
    }
}
