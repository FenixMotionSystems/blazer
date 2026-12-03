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

use super::paste::Clipboard;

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
        // Ctrl+V, Ctrl+Shift+V and Ctrl+Alt+V are the paste shortcut in the
        // terminals that forward it. Windows Terminal, VS Code and Warp keep
        // it for their own paste; those never get here and send a paste event.
        KeyCode::Char('v' | 'V') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            InputAction::PasteClipboard
        }
        // Alt+V is ESC v in every terminal, so the image shortcut always
        // arrives even where Ctrl+V cannot.
        KeyCode::Char('v' | 'V') if key.modifiers.contains(KeyModifiers::ALT) => {
            InputAction::PasteImage
        }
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
                if self.generation_approval_paste(&text)
                    || self.key_entry_paste(&text)
                    || self.modal_text_paste(&text)
                {
                    return true;
                }
                self.paste_text_key(&text);
                true
            }
            InputAction::PasteClipboard => {
                let text = clipboard.text().unwrap_or_default();
                // A modal with a field takes the text and never an image.
                // With no modal, no text means the clipboard may still hold
                // a picture: the same path a terminal's empty paste takes.
                if !text.is_empty() || self.modal.is_some() {
                    self.paste_text_key(&text);
                    return true;
                }
                match self.paste_clipboard_image(clipboard) {
                    Ok(_) => true,
                    Err(_) => {
                        self.raise_paste_hint();
                        true
                    }
                }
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
