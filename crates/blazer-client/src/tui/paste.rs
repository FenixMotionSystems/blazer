//! What one paste does to the composer.
//!
//! Three things were wrong, all of them from the same shortcut doing too much
//! guessing on its own:
//!
//! 1. A paste with text AND an image on the clipboard attached the image and
//!    dropped the text (reported 11-11). Text wins; the image is only attached
//!    when the paste brought no text at all, or when Alt+V is pressed alone.
//! 2. On Windows, a copied image FILE arrives as its path in the paste text,
//!    and the path was typed into the message instead of being attached.
//! 3. `attach_image(None)` shelled out to PowerShell on every paste, text
//!    included, which cost hundreds of milliseconds per keystroke's worth of
//!    paste. It now reads the clipboard through `arboard` (see `attach_image`
//!    in `tui::mod`).
//!
//! The clipboard is behind `ClipboardImage` so the tests never read the
//! machine's clipboard: a screenshot left there used to turn a text paste into
//! "[Image 1]" and made the suite depend on what the person had last copied.

use super::*;

/// Where an image for the composer comes from: the real platform clipboard,
/// or a fake in a test.
pub(super) trait ClipboardImage {
    /// Put the clipboard's image somewhere and return its path.
    fn image(&mut self) -> Result<String, String>;
}

/// The machine's clipboard, as the rest of the TUI sees it.
pub(super) struct SystemClipboard;

impl ClipboardImage for SystemClipboard {
    fn image(&mut self) -> Result<String, String> {
        attach_image(None)
    }
}

/// What one paste produced, so the caller can say something when it produced
/// nothing: an empty paste on Windows is what a terminal that keeps Ctrl+V
/// leaves behind, and the way out is Alt+V.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PasteOutcome {
    /// Text went into the composer.
    Text,
    /// This many images were attached.
    Images(usize),
    /// No text and no image: the paste brought nothing.
    Empty,
}

/// A paste with more lines than this is folded into a chip.
///
/// Ten lines is Vibe's bar rather than opencode's three: this is a coding
/// agent, and a three-line snippet or a 150-character stack frame pasted into a
/// sentence is an ordinary thing to do. What hurts is the page-long log.
pub(super) const MAX_INLINE_LINES: usize = 10;
/// A paste with more characters than this is folded too, however few lines it
/// has: one endless minified line also fills the box.
pub(super) const MAX_INLINE_CHARS: usize = 1000;

/// Too long to keep in the composer.
pub(super) fn is_long_paste(text: &str) -> bool {
    text.chars().count() > MAX_INLINE_CHARS || text.lines().count() > MAX_INLINE_LINES
}

/// Split pasted text into path candidates.
///
/// Explorer's "Copy as path" quotes the path (`"C:\Users\me\shot.png"`), which
/// is what makes paths with spaces one token; unquoted tokens are separated by
/// whitespace, and one per line is just that. Quotes may open mid-token, as in
/// `--file="a b.png"`.
fn split_pasted_paths(text: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    for ch in text.chars() {
        match quote {
            Some(open) if ch == open => quote = None,
            Some(_) => current.push(ch),
            None if ch == '"' || ch == '\'' => quote = Some(ch),
            None if ch.is_whitespace() => {
                if !current.is_empty() {
                    tokens.push(std::mem::take(&mut current));
                }
            }
            None => current.push(ch),
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

impl App {
    /// A paste that arrived as text, routed to wherever the keyboard is: the
    /// provider API-key field, the custom-provider form, or the composer.
    pub(super) fn paste_text_key(&mut self, text: &str) {
        if let Some(AppModal::ProviderPicker(modal)) = self.modal.as_mut() {
            if let Some(step) = modal.api_key_step.as_mut() {
                step.input.insert_str(step.cursor, text);
                step.cursor += text.len();
                return;
            }
        }
        if matches!(self.modal, Some(AppModal::ProviderCustom(_))) {
            self.provider_custom_paste_text(text);
            return;
        }
        if self.modal.is_none() && self.paste_into_input_box(text) == PasteOutcome::Empty {
            self.raise_paste_hint();
        }
    }

    /// The paste brought nothing at all. On Windows that is what a terminal
    /// that keeps Ctrl+V leaves behind when the clipboard holds only an image,
    /// so the notice names the shortcut that reaches the app.
    fn raise_paste_hint(&mut self) {
        self.toasts.push(
            crate::tui::toast::ToastKind::Warning,
            "Blazer",
            crate::tui::i18n::t_simple(&self.lang, "paste-empty-hint"),
        );
    }

    /// A paste from the terminal (bracketed paste or Ctrl+V).
    pub(super) fn paste_into_input_box(&mut self, text: &str) -> PasteOutcome {
        let mut clipboard = SystemClipboard;
        self.paste_with(text, &mut clipboard)
    }

    /// The paste itself, with the clipboard handed in.
    ///
    /// Text wins, always: a paste that carries text never looks at the image.
    /// A paste whose every token is an image path that exists is attached
    /// whole (never half text, half images); anything else is typed as text.
    pub(super) fn paste_with(
        &mut self,
        text: &str,
        clipboard: &mut dyn ClipboardImage,
    ) -> PasteOutcome {
        if !text.is_empty() {
            if let Some(paths) = pasted_image_paths(text) {
                let count = paths.len();
                self.push_undo();
                for path in paths {
                    self.attach_image_at_cursor(path);
                }
                return PasteOutcome::Images(count);
            }
            // The same text again, right after the chip it became: it wanted
            // to see it, not to paste it twice.
            if self.expand_chip_at_cursor(text) {
                return PasteOutcome::Text;
            }
            self.push_undo();
            if is_long_paste(text) {
                self.insert_long_paste_chip(text);
            } else {
                self.insert_text_at_cursor(text);
            }
            return PasteOutcome::Text;
        }

        match clipboard.image() {
            Ok(path) => {
                self.push_undo();
                self.attach_image_at_cursor(path);
                PasteOutcome::Images(1)
            }
            Err(_) => PasteOutcome::Empty,
        }
    }

    /// Alt+V: the clipboard's image, whatever the clipboard also carries.
    ///
    /// The shortcut exists because Windows Terminal and VS Code's terminal keep
    /// Ctrl+V for themselves: with an image and no text on the clipboard they
    /// send nothing at all, so no paste event ever reaches the TUI.
    pub(super) fn paste_clipboard_image(
        &mut self,
        clipboard: &mut dyn ClipboardImage,
    ) -> Result<PasteOutcome, String> {
        match clipboard.image() {
            Ok(path) => {
                self.push_undo();
                self.attach_image_at_cursor(path);
                Ok(PasteOutcome::Images(1))
            }
            Err(error) => Err(error),
        }
    }

    /// What the chip for a long paste reads, in the session's language.
    fn long_paste_label(&self, text: &str) -> String {
        let lines = text.lines().count();
        if lines > MAX_INLINE_LINES {
            crate::tui::i18n::t(&self.lang, "paste-chip-lines", &[("lines", &lines)]).to_string()
        } else {
            let chars = text.chars().count();
            crate::tui::i18n::t(&self.lang, "paste-chip-chars", &[("chars", &chars)]).to_string()
        }
    }

    /// Put the chip in the box and keep the text beside it.
    fn insert_long_paste_chip(&mut self, text: &str) {
        let label = self.long_paste_label(text);
        self.insert_text_at_cursor(&label);
        if let Some(session) = self.active_session_mut() {
            session.collapsed_pastes.push(super::session_state::CollapsedPaste {
                label,
                text: text.to_string(),
            });
        }
        // Said once, where the person is looking: a chip nobody can unfold is
        // a lost message.
        self.toasts.push(
            crate::tui::toast::ToastKind::Info,
            "Blazer",
            crate::tui::i18n::t_simple(&self.lang, "paste-chip-hint"),
        );
    }

    /// The same text pasted again with the cursor right after its chip: the
    /// chip turns back into the text, which is how a paste is read in full.
    fn expand_chip_at_cursor(&mut self, text: &str) -> bool {
        let Some(session) = self.active_session_mut() else {
            return false;
        };
        let cursor = session.input_cursor.min(session.input.len());
        if !session.input.is_char_boundary(cursor) {
            return false;
        }
        let found = session.collapsed_pastes.iter().position(|paste| {
            paste.text == text
                && cursor >= paste.label.len()
                && session.input[..cursor].ends_with(paste.label.as_str())
        });
        let Some(index) = found else {
            return false;
        };
        let paste = session.collapsed_pastes.remove(index);
        let start = cursor - paste.label.len();
        session.input.replace_range(start..cursor, &paste.text);
        session.input_cursor = start + paste.text.len();
        self.refresh_command_menu();
        true
    }

    /// Every chip still in the box becomes the text it stands for.
    ///
    /// Called where the composer's text becomes a message: the model reads the
    /// paste, never the chip. Two chips with the same label (two pastes of the
    /// same size) are expanded left to right, in the order they were pasted,
    /// and a record whose chip is no longer in the box — deleted, or undone —
    /// is dropped with it.
    pub(super) fn expand_collapsed_pastes(&mut self) {
        let Some(session) = self.active_session_mut() else {
            return;
        };
        if session.collapsed_pastes.is_empty() {
            return;
        }
        let records = std::mem::take(&mut session.collapsed_pastes);
        let mut input = std::mem::take(&mut session.input);
        let mut cursor = session.input_cursor.min(input.len());
        // Newest first, keeping no more records per label than the box shows.
        let mut kept: Vec<super::session_state::CollapsedPaste> =
            Vec::with_capacity(records.len());
        for record in records.into_iter().rev() {
            let occurrences = input.matches(record.label.as_str()).count();
            let already = kept
                .iter()
                .filter(|paste| paste.label == record.label)
                .count();
            if already < occurrences {
                kept.push(record);
            }
        }
        kept.reverse();
        for record in kept {
            let Some(at) = input.find(record.label.as_str()) else {
                continue;
            };
            let end = at + record.label.len();
            input.replace_range(at..end, &record.text);
            if end <= cursor {
                cursor = cursor - record.label.len() + record.text.len();
            } else if at < cursor {
                // The cursor was inside the chip: it ends up at the end of the
                // text the chip stood for, never in the middle of a byte.
                cursor = at + record.text.len();
            }
        }
        session.input_cursor = cursor.min(input.len());
        session.input = input;
        self.refresh_command_menu();
    }
}

/// The paths in `text` when EVERY token is an image (or an audio/video file)
/// that exists and fits — all or nothing, so a mistyped path in a list of five
/// never attaches the other four.
fn pasted_image_paths(text: &str) -> Option<Vec<String>> {
    let tokens = split_pasted_paths(text);
    if tokens.is_empty() {
        return None;
    }
    let mut paths = Vec::with_capacity(tokens.len());
    for token in tokens {
        // The same validation `/attach path` uses: exists, is an image, fits.
        match attach_image(Some(&token)) {
            Ok(path) => paths.push(path),
            Err(_) => return None,
        }
    }
    Some(paths)
}

#[cfg(test)]
mod paste_tests {
    use super::*;

    /// A clipboard that hands over `path` (or nothing) and counts reads, so a
    /// test can prove the image was never asked for when text came.
    pub(super) struct FakeClipboard {
        path: Option<String>,
        reads: usize,
    }

    impl FakeClipboard {
        pub(super) fn with(path: &str) -> Self {
            Self {
                path: Some(path.to_string()),
                reads: 0,
            }
        }

        pub(super) fn empty() -> Self {
            Self {
                path: None,
                reads: 0,
            }
        }
    }

    impl ClipboardImage for FakeClipboard {
        fn image(&mut self) -> Result<String, String> {
            self.reads += 1;
            self.path.clone().ok_or_else(|| "no image".to_string())
        }
    }

    fn png(dir: &tempfile::TempDir, name: &str) -> String {
        let path = dir.path().join(name);
        std::fs::write(&path, b"\x89PNG\r\n\x1a\n").unwrap();
        path.to_string_lossy().into_owned()
    }

    #[test]
    fn plain_text_is_typed_and_the_clipboard_is_never_read() {
        let mut app = App::default();
        let mut clipboard = FakeClipboard::with("/tmp/shot.png");

        let outcome = app.paste_with("hola que tal", &mut clipboard);

        assert_eq!(outcome, PasteOutcome::Text);
        assert_eq!(app.active_session().unwrap().input, "hola que tal");
        assert_eq!(
            clipboard.reads, 0,
            "text wins: the image on the clipboard must not even be looked at"
        );
        assert!(
            app.active_session().unwrap().pending_images.is_empty(),
            "11-11: pasting text with an image on the clipboard lost the text"
        );
    }

    /// A Windows path has to survive the paste with its backslashes.
    ///
    /// Pasted text is inserted as-is (`insert_text_at_cursor`), so nothing here
    /// reads `\` as an escape: `E:\fenix\Deck` stays `E:\fenix\Deck`. The
    /// 2026-11-29 report ("`E:\fenix\Deck` queda `E:fenixDeck`") could not be
    /// reproduced on this path, and this test is what keeps it that way.
    #[test]
    fn a_windows_path_is_typed_with_its_backslashes() {
        let mut app = App::default();
        let mut clipboard = FakeClipboard::empty();

        let outcome = app.paste_with("E:\\fenix\\Deck", &mut clipboard);

        assert_eq!(outcome, PasteOutcome::Text);
        assert_eq!(
            app.active_session().unwrap().input,
            "E:\\fenix\\Deck",
            "a pasted path is text, not an escape sequence"
        );
    }

    #[test]
    fn one_image_path_is_attached_instead_of_typed() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = png(&dir, "captura.png");
        let mut app = App::default();
        let mut clipboard = FakeClipboard::empty();

        let outcome = app.paste_with(&path, &mut clipboard);

        assert_eq!(outcome, PasteOutcome::Images(1));
        let session = app.active_session().unwrap();
        assert_eq!(session.input, "[Image 1]");
        assert_eq!(session.pending_images.len(), 1);
    }

    #[test]
    fn quoted_and_multi_line_paths_all_attach() {
        let dir = tempfile::TempDir::new().unwrap();
        let one = png(&dir, "una.png");
        let two = png(&dir, "con espacio.png");
        let mut app = App::default();
        let mut clipboard = FakeClipboard::empty();

        let pasted = format!("\"{two}\"\n{one}");
        let outcome = app.paste_with(&pasted, &mut clipboard);

        assert_eq!(outcome, PasteOutcome::Images(2));
        let session = app.active_session().unwrap();
        assert_eq!(session.pending_images.len(), 2);
        assert_eq!(session.input, "[Image 1][Image 2]");
    }

    #[test]
    fn one_path_that_does_not_exist_types_the_whole_paste() {
        let dir = tempfile::TempDir::new().unwrap();
        let real = png(&dir, "esta.png");
        let missing = dir.path().join("no-esta.png").to_string_lossy().into_owned();
        let mut app = App::default();
        let mut clipboard = FakeClipboard::empty();

        let pasted = format!("{real} {missing}");
        let outcome = app.paste_with(&pasted, &mut clipboard);

        assert_eq!(outcome, PasteOutcome::Text, "all or nothing");
        let session = app.active_session().unwrap();
        assert!(session.pending_images.is_empty(), "nothing half-attached");
        assert_eq!(session.input, pasted);
    }

    #[test]
    fn a_file_that_is_not_an_image_types_the_path() {
        let dir = tempfile::TempDir::new().unwrap();
        let notes = dir.path().join("notas.txt");
        std::fs::write(&notes, b"hola").unwrap();
        let mut app = App::default();
        let mut clipboard = FakeClipboard::empty();

        let outcome = app.paste_with(&notes.to_string_lossy(), &mut clipboard);

        assert_eq!(outcome, PasteOutcome::Text);
        assert!(app.active_session().unwrap().pending_images.is_empty());
        assert_eq!(
            app.active_session().unwrap().input,
            notes.to_string_lossy()
        );
    }

    #[test]
    fn an_empty_paste_attaches_the_clipboard_image() {
        let mut app = App::default();
        let mut clipboard = FakeClipboard::with("/tmp/captura.png");

        let outcome = app.paste_with("", &mut clipboard);

        assert_eq!(outcome, PasteOutcome::Images(1));
        assert_eq!(app.active_session().unwrap().input, "[Image 1]");
    }

    #[test]
    fn an_empty_paste_with_no_image_reports_nothing_came() {
        let mut app = App::default();
        let mut clipboard = FakeClipboard::empty();

        assert_eq!(app.paste_with("", &mut clipboard), PasteOutcome::Empty);
        assert_eq!(app.active_session().unwrap().input, "");
    }

    #[test]
    fn alt_v_takes_the_image_even_when_the_clipboard_also_has_text() {
        let mut app = App::default();
        let mut clipboard = FakeClipboard::with("/tmp/captura.png");

        let outcome = app.paste_clipboard_image(&mut clipboard).unwrap();

        assert_eq!(outcome, PasteOutcome::Images(1));
        assert_eq!(app.active_session().unwrap().input, "[Image 1]");
    }

    #[test]
    fn alt_v_with_no_image_answers_with_a_reason() {
        let mut app = App::default();
        let mut clipboard = FakeClipboard::empty();

        let error = app.paste_clipboard_image(&mut clipboard).unwrap_err();

        assert!(!error.is_empty());
        assert_eq!(app.active_session().unwrap().input, "");
    }

    #[test]
    fn splitting_handles_quotes_lines_and_spaces() {
        assert_eq!(
            split_pasted_paths("\"a b.png\"\nc.png d.png"),
            vec!["a b.png", "c.png", "d.png"]
        );
        assert_eq!(split_pasted_paths("  'x y.png'  "), vec!["x y.png"]);
        assert_eq!(split_pasted_paths("--file=\"a b.png\""), vec!["--file=a b.png"]);
        assert!(split_pasted_paths("   \n\t ").is_empty());
    }
}

/// A paste too long to sit in the composer becomes one chip, and the text it
/// stands for waits beside it (audit 03-12, #15: a long paste filled the box
/// with lines and there was no way to fold it away).
#[cfg(test)]
mod long_paste_tests {
    use super::paste_tests::FakeClipboard;
    use super::*;
    use crate::tui::i18n;

    fn twenty_lines() -> String {
        (1..=20)
            .map(|n| format!("línea {n}"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn chip(app: &App, lines: isize) -> String {
        i18n::t(&app.lang, "paste-chip-lines", &[("lines", &lines)]).to_string()
    }

    #[test]
    fn a_paste_of_more_than_ten_lines_becomes_a_chip() {
        let text = twenty_lines();
        let mut app = App::default();
        let mut clipboard = FakeClipboard::empty();

        let outcome = app.paste_with(&text, &mut clipboard);

        assert_eq!(outcome, PasteOutcome::Text);
        let expected = chip(&app, 20);
        let session = app.active_session().unwrap();
        assert_eq!(session.input, expected);
        assert_eq!(session.collapsed_pastes.len(), 1);
        assert_eq!(
            session.collapsed_pastes[0].text, text,
            "the text the chip stands for is kept whole"
        );
    }

    #[test]
    fn a_paste_of_more_than_a_thousand_characters_becomes_a_chip() {
        let text = "x".repeat(1001);
        let mut app = App::default();
        let mut clipboard = FakeClipboard::empty();

        app.paste_with(&text, &mut clipboard);

        let expected = i18n::t(&app.lang, "paste-chip-chars", &[("chars", &1001isize)]).to_string();
        let session = app.active_session().unwrap();
        assert_eq!(session.input, expected);
        assert_eq!(session.collapsed_pastes.len(), 1);
    }

    #[test]
    fn a_short_paste_keeps_every_line_in_the_box() {
        let text = (1..=10)
            .map(|n| format!("línea {n}"))
            .collect::<Vec<_>>()
            .join("\n");
        let mut app = App::default();
        let mut clipboard = FakeClipboard::empty();

        app.paste_with(&text, &mut clipboard);

        let session = app.active_session().unwrap();
        assert_eq!(session.input, text, "ten lines still fit in the box");
        assert!(session.collapsed_pastes.is_empty());
    }

    #[test]
    fn pasting_the_same_text_again_right_after_the_chip_shows_it_in_full() {
        let text = twenty_lines();
        let mut app = App::default();
        let mut clipboard = FakeClipboard::empty();
        app.paste_with(&text, &mut clipboard);

        // The cursor sits right after the chip the first paste left.
        app.paste_with(&text, &mut clipboard);

        let session = app.active_session().unwrap();
        assert_eq!(session.input, text, "the chip became the text it stood for");
        assert!(
            session.collapsed_pastes.is_empty(),
            "and the text is no longer waiting beside it"
        );
    }
}

/// What happens to the chip after the box: the model must never read a chip,
/// and re-pasting must be able to unfold one.
#[cfg(test)]
mod long_paste_flow_tests {
    use super::paste_tests::FakeClipboard;
    use super::*;

    fn lines(prefix: &str, count: usize) -> String {
        (1..=count)
            .map(|n| format!("{prefix} {n}"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// A session that is mid-turn, so a submit queues instead of running a
    /// turn: the queued text is what the model would have been given.
    fn busy_app() -> App {
        let mut app = App::default();
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        app.active_session_mut().unwrap().agent_host_tx = Some(tx);
        std::mem::forget(rx);
        app
    }

    #[tokio::test]
    async fn the_message_that_leaves_the_box_carries_the_text_and_not_the_chip() {
        let text = lines("línea", 20);
        let mut app = busy_app();
        let mut clipboard = FakeClipboard::empty();
        app.paste_with(&text, &mut clipboard);

        app.handle_submit().await;

        let queued: Vec<String> = app
            .command_queue()
            .peek_up_to(8)
            .iter()
            .filter_map(|command| match command {
                blazer_core::command_queue::QueuedCommand::UserTurn { text, .. } => {
                    Some(text.clone())
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            queued,
            vec![text],
            "the model gets the paste, never the chip that stood for it"
        );
    }

    #[test]
    fn two_chips_are_expanded_in_the_order_they_were_pasted() {
        let first = lines("una", 20);
        let second = lines("otra", 20);
        let mut app = App::default();
        let mut clipboard = FakeClipboard::empty();
        app.paste_with(&first, &mut clipboard);
        app.paste_with(" y además ", &mut clipboard);
        app.paste_with(&second, &mut clipboard);

        app.expand_collapsed_pastes();

        assert_eq!(
            app.active_session().unwrap().input,
            format!("{first} y además {second}"),
            "left to right, each chip by the text it stood for"
        );
    }

    #[test]
    fn a_chip_that_was_undone_does_not_haunt_the_next_one() {
        let first = lines("vieja", 20);
        let second = lines("nueva", 20);
        let mut app = App::default();
        let mut clipboard = FakeClipboard::empty();
        app.paste_with(&first, &mut clipboard);
        app.undo_input();
        app.paste_with(&second, &mut clipboard);

        app.expand_collapsed_pastes();

        assert_eq!(
            app.active_session().unwrap().input,
            second,
            "the chip that was undone took its text with it"
        );
    }

    #[test]
    fn the_cursor_ends_after_the_text_a_chip_stood_for() {
        let text = lines("línea", 20);
        let mut app = App::default();
        let mut clipboard = FakeClipboard::empty();
        app.paste_with(&text, &mut clipboard);
        app.paste_with(" delante", &mut clipboard);

        app.expand_collapsed_pastes();

        let session = app.active_session().unwrap();
        assert_eq!(session.input, format!("{text} delante"));
        assert_eq!(session.input_cursor, session.input.len());
    }
}
