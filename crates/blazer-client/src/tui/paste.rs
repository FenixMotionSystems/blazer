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
//! The clipboard is behind `Clipboard` so the tests never read the machine's
//! clipboard: a screenshot left there used to turn a text paste into
//! "[Image 1]" and made the suite depend on what the person had last copied.

use super::*;

/// What a paste can take from the machine's clipboard: the text, the image,
/// or both. One trait, so a test proves the text was read without ever
/// touching the real clipboard.
pub(super) trait Clipboard {
    /// The clipboard's text, if it has any.
    fn text(&mut self) -> Option<String>;
    /// Put the clipboard's image somewhere and return its path.
    fn image(&mut self) -> Result<String, String>;
}

/// The machine's clipboard, as the rest of the TUI sees it.
pub(super) struct SystemClipboard;

impl Clipboard for SystemClipboard {
    fn text(&mut self) -> Option<String> {
        try_paste_from_clipboard()
    }

    fn image(&mut self) -> Result<String, String> {
        attach_image(None)
    }
}

/// What a paste has to ask the clipboard for.
///
/// The read is the slow half of a paste — a `wl-paste` process on Linux, an OS
/// round trip on Windows — so the run loop asks for it once, on a worker, and
/// applies the answer through the same door as before. This says what to ask
/// for, so a read never fetches an image nobody is going to look at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PasteRead {
    /// Ctrl+V: the text, and the image only when the text came back empty.
    TextThenImage,
    /// Alt+V, and a paste the terminal sent empty: the image alone.
    Image,
}

/// The clipboard's answer to one paste, read before the loop applies it.
///
/// It is a [`Clipboard`] so the answer goes through `apply_input_action`
/// untouched: text still wins, an empty text still tries the image, and a
/// failure still says why. Nothing about where a paste lands changed (lote 138).
pub(super) struct ClipboardRead {
    text: Option<String>,
    /// `None` when this paste never asked for an image (it found text), so the
    /// worker did not spend a process on it.
    image: Option<Result<String, String>>,
}

impl ClipboardRead {
    /// Ask the machine's clipboard what this paste needs.
    pub(super) fn read(kind: PasteRead) -> Self {
        Self::read_with(kind, &mut SystemClipboard)
    }

    /// [`Self::read`] with the clipboard handed in, so a test never reads what
    /// the person has copied.
    pub(super) fn read_with(kind: PasteRead, clipboard: &mut dyn Clipboard) -> Self {
        let text = match kind {
            PasteRead::TextThenImage => clipboard.text(),
            PasteRead::Image => None,
        };
        let image = if text.is_some() {
            None
        } else {
            Some(clipboard.image())
        };
        Self { text, image }
    }
}

impl Clipboard for ClipboardRead {
    fn text(&mut self) -> Option<String> {
        self.text.take()
    }

    fn image(&mut self) -> Result<String, String> {
        // Never reached in a normal paste: the loop asks for exactly what the
        // action needs, and the image is read whenever the text is empty.
        self.image
            .take()
            .unwrap_or_else(|| Err("the clipboard was not asked for an image".to_string()))
    }
}

/// How long a clipboard read may take before the composer says what it is doing.
///
/// The paste lands in a frame or two on a healthy machine; a big screenshot, a
/// `wl-paste` that has to be started, or an X server busy with something else
/// go past this, and silence then looks like a key that did nothing (lote 138).
pub(super) const PASTE_NOTICE_AFTER: std::time::Duration = std::time::Duration::from_millis(300);

/// How long the loop waits for a read before it stops holding the keyboard.
///
/// A selection whose owner never answers would sit there for ever: the loop
/// keeps drawing, but every key would be queued behind a paste that is not
/// coming. Ten seconds is far past any real read and short enough to be a
/// hiccup rather than a hang.
pub(super) const PASTE_GIVE_UP_AFTER: std::time::Duration = std::time::Duration::from_secs(10);

/// The clipboard read that is happening, if any.
///
/// What an Enter waits behind, and what the «pegando…» notice is about.
#[derive(Debug, Default)]
pub(super) struct PasteClock {
    started_at: Option<std::time::Instant>,
    notice: Option<u64>,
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

/// One line out of a paste, for a field that is one line.
///
/// Tabs and line breaks become a single space — a pasted table still reads as
/// its words — and control characters go, because a field cannot show them and
/// they would still travel with the message. Empty when nothing printable is
/// left, which is what tells a field there is nothing to take.
pub(super) fn paste_line(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        let ch = if ch.is_control() { ' ' } else { ch };
        if ch == ' ' && (out.is_empty() || out.ends_with(' ')) {
            continue;
        }
        out.push(ch);
    }
    while out.ends_with(' ') {
        out.pop();
    }
    out
}


/// What a `v` chord means, or `None` when it is not a paste at all.
///
/// Which chord arrives is up to the terminal, and almost every one of them
/// keeps some form of it: Windows Terminal and VS Code keep Ctrl+V for
/// themselves, so Ctrl+Alt+V and Alt+V exist for them; nearly every Linux
/// terminal pastes on Ctrl+Shift+V. Two arms of the key match used to decide
/// this, and the Ctrl+Shift+V one simply was not there — the key vanished. One
/// table instead.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PasteShortcut {
    /// The clipboard's text, and its image only when there is no text.
    Text,
    /// The clipboard's image, whatever else the clipboard carries.
    Image,
}

/// Which paste `modifiers` asks for, if any. Ctrl anywhere means text (Ctrl+V,
/// Ctrl+Shift+V, Ctrl+Alt+V — the last two are what the terminals that keep
/// Ctrl+V leave us); Alt without Ctrl means the image alone.
pub(super) fn paste_shortcut(modifiers: KeyModifiers) -> Option<PasteShortcut> {
    if modifiers.contains(KeyModifiers::CONTROL) {
        return Some(PasteShortcut::Text);
    }
    if modifiers.contains(KeyModifiers::ALT) {
        return Some(PasteShortcut::Image);
    }
    None
}

impl App {
    /// One paste, routed by one table.
    ///
    /// The keyboard has a single owner at a time: whatever modal is open owns
    /// it, and the composer gets the paste only when no modal is. This used to
    /// be a chain of two special cases — the provider API-key field and the
    /// custom-provider form — and the composer, so a paste aimed at any other
    /// modal (a filter, the profile form, the sync slug) was dropped without a
    /// word (audit 03-12, #14).
    ///
    /// The empty-paste notice belongs to the composer alone: a paste a modal
    /// took is not a paste that failed, and one a modal with no field swallowed
    /// has nowhere else to go.
    pub(super) fn paste_text(&mut self, text: &str) {
        let mut clipboard = SystemClipboard;
        self.paste_text_with(text, &mut clipboard);
    }

    /// [`App::paste_text`] with the clipboard handed in, so a test can deliver
    /// an empty paste without reading — or attaching — what the machine has
    /// copied.
    pub(super) fn paste_text_with(&mut self, text: &str, clipboard: &mut dyn Clipboard) {
        if self.modal_paste_text(text) || self.modal.is_some() {
            return;
        }
        if self.paste_with(text, clipboard) == PasteOutcome::Empty {
            // A terminal that keeps Ctrl+V sends an empty paste for an
            // image-only clipboard: say once where the image can come from.
            if !self.note_image_paste_unavailable() {
                self.raise_paste_hint();
            }
        }
    }

    /// Every modal with a text field, and where its paste goes. Each one
    /// answers for its own field and returns false when it is not the open
    /// modal; `AppModal`'s order is kept only so the table reads like the enum.
    fn modal_paste_text(&mut self, text: &str) -> bool {
        self.model_picker_paste_text(text)
            || self.effort_picker_paste_text(text)
            || self.provider_picker_paste_text(text)
            || self.provider_custom_paste_text(text)
            || self.session_picker_paste_text(text)
            || self.mcp_picker_paste_text(text)
            || self.agents_list_paste_text(text)
            || self.agent_new_paste_text(text)
            || self.sync_modal_paste_text(text)
            || self.help_paste_text(text)
            || self.theme_picker_paste_text(text)
            || self.key_entry_paste(text)
            || self.generation_approval_paste(text)
            || self.modal_text_paste(text)
    }

    /// The paste brought nothing at all. On Windows that is what a terminal
    /// that keeps Ctrl+V leaves behind when the clipboard holds only an image,
    /// so the notice names the shortcut that reaches the app.
    pub(super) fn raise_paste_hint(&mut self) {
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
        clipboard: &mut dyn Clipboard,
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
        clipboard: &mut dyn Clipboard,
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

/// The clock of the clipboard read the loop has in flight.
///
/// A paste that needs the clipboard reads it off the loop (see `PasteRead`), and
/// the frame keeps being drawn meanwhile. Two things are said about that wait:
/// the keys go behind the paste instead of ahead of it, and past
/// [`PASTE_NOTICE_AFTER`] the composer says «pegando…» so silence is not
/// mistaken for a key that did nothing.
impl App {
    /// A read has started: from here until `paste_landed` (or `paste_gave_up`)
    /// the composer knows a paste is on its way.
    pub(super) fn paste_started(&mut self, now: std::time::Instant) {
        self.paste_clock = PasteClock {
            started_at: Some(now),
            notice: None,
        };
    }

    /// Whether a clipboard read is in flight.
    pub(super) fn paste_in_flight(&self) -> bool {
        self.paste_clock.started_at.is_some()
    }

    /// Say «pegando…» once the read is over the bar. Returns whether it was
    /// said now, so the loop knows it has a frame to draw.
    pub(super) fn announce_slow_paste(&mut self, now: std::time::Instant) -> bool {
        let Some(started) = self.paste_clock.started_at else {
            return false;
        };
        if self.paste_clock.notice.is_some() {
            return false;
        }
        if now.saturating_duration_since(started) < PASTE_NOTICE_AFTER {
            return false;
        }
        // A short life of its own: if the paste lands in a second, the notice
        // is taken back with it, and if the frame after it is late the notice
        // still does not outlive the wait by much.
        let id = self.toasts.push_with_ttl(
            crate::tui::toast::ToastKind::Info,
            "Blazer",
            crate::tui::i18n::t_simple(&self.lang, "paste-in-progress"),
            std::time::Duration::from_secs(3),
        );
        self.paste_clock.notice = Some(id);
        true
    }

    /// The read landed: the notice goes with it.
    pub(super) fn paste_landed(&mut self) {
        if let Some(id) = self.paste_clock.notice.take() {
            self.toasts.dismiss(id);
        }
        self.paste_clock.started_at = None;
    }

    /// The read did not come back. Say so — a paste that never arrives is worse
    /// than one that fails, because the keyboard waited behind it — and stop
    /// waiting so the composer works again.
    pub(super) fn paste_gave_up(&mut self) {
        self.paste_landed();
        self.toasts.push(
            crate::tui::toast::ToastKind::Warning,
            "Blazer",
            crate::tui::i18n::t_simple(&self.lang, "paste-gave-up"),
        );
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

    impl Clipboard for FakeClipboard {
        fn text(&mut self) -> Option<String> {
            // This fake is about the image: `paste_with` is handed its text
            // directly, so the text clipboard is never the question here.
            None
        }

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

/// Where one paste goes, modal by modal.
///
/// The chain this replaced knew exactly two modals — the provider API-key step
/// and the custom-provider form — and the composer. A paste aimed at anything
/// else (a filter, the profile form) was dropped in silence: the person saw the
/// clipboard do nothing at all (audit 03-12, #14).
#[cfg(test)]
mod paste_routing_tests {
    use super::*;
    use crate::tui::app_tools::ToolsModal;

    fn model_picker(models: &[&str]) -> AppModal {
        AppModal::ModelPicker(ModelPickerModal {
            title: String::new(),
            subtitle: String::new(),
            all_models: models.iter().map(|m| m.to_string()).collect(),
            model_labels: vec![None; models.len()],
            model_capabilities: vec![Vec::new(); models.len()],
            kind: blazer_common::llm::ModelKind::Chat,
            model_kinds: vec![None; models.len()],
            show_all: false,
            filtered_indices: (0..models.len()).collect(),
            filter: String::new(),
            regex_error: None,
            selected: 0,
            scroll: 0,
            target: PickerTarget::Active,
        })
    }

    #[test]
    fn a_paste_with_the_model_picker_open_narrows_its_filter() {
        let mut app = App::default();
        app.modal = Some(model_picker(&["claude-sonnet-4", "gpt-5.1"]));

        app.paste_text("gpt");

        let Some(AppModal::ModelPicker(modal)) = app.modal.as_ref() else {
            panic!("the paste closed the picker");
        };
        assert_eq!(modal.filter, "gpt");
        assert_eq!(
            modal.filtered_indices,
            vec![1],
            "the filter is re-run after the paste, not after the next key"
        );
        assert_eq!(
            app.active_session().unwrap().input,
            "",
            "the composer behind the modal took the paste"
        );
    }

    #[test]
    fn a_paste_with_the_profile_form_open_lands_in_the_focused_field() {
        let mut app = App::default();
        let mut form = AgentNewModal::new(Vec::new(), Vec::new(), Vec::new());
        form.focused_field = AgentFormField::Description;
        form.name = "sin tocar".into();
        app.modal = Some(AppModal::AgentNew(form));

        app.paste_text("revisa\nlos parches");

        let Some(AppModal::AgentNew(form)) = app.modal.as_ref() else {
            panic!("the paste closed the form");
        };
        assert_eq!(
            form.description, "revisa los parches",
            "a one-line field takes one line, and not the line break"
        );
        assert_eq!(form.name, "sin tocar", "the paste went to the wrong field");
        assert_eq!(app.active_session().unwrap().input, "");
    }

    #[test]
    fn a_paste_with_help_open_narrows_its_filter() {
        let mut app = App::default();
        app.modal = Some(AppModal::Help(HelpModal {
            all: Vec::new(),
            filtered_indices: Vec::new(),
            filter: String::new(),
            regex_error: None,
            selected: 0,
            scroll: 0,
            detail_open: false,
            pending_run: None,
        }));

        app.paste_text("copiar");

        let Some(AppModal::Help(modal)) = app.modal.as_ref() else {
            panic!("the paste closed help");
        };
        assert_eq!(modal.filter, "copiar");
        assert_eq!(app.active_session().unwrap().input, "");
    }

    #[test]
    fn a_paste_with_a_modal_that_has_no_field_never_reaches_the_composer() {
        let mut app = App::default();
        app.modal = Some(AppModal::Tools(ToolsModal { selected: 0 }));

        app.paste_text("texto que nadie pidio");

        assert_eq!(
            app.active_session().unwrap().input,
            "",
            "a modal without a field must swallow the paste, not leak it behind itself"
        );
        assert!(
            app.toasts.is_empty(),
            "the empty-paste notice is the composer's, not a modal's"
        );
    }

    #[test]
    fn a_paste_that_a_modal_takes_raises_no_empty_paste_notice() {
        let mut app = App::default();
        app.modal = Some(model_picker(&["gpt-5.1"]));

        // An empty paste is what a terminal that keeps Ctrl+V leaves behind
        // when the clipboard holds only an image.
        app.paste_text("");

        assert!(
            app.toasts.is_empty(),
            "the paste went to a modal: there is nothing to tell the composer about"
        );
    }
}

/// The chords that paste, and what each one pastes.
///
/// Reported from a Linux terminal: Ctrl+Shift+V — the paste chord of most
/// terminals — did nothing, because the key match took Ctrl+V only without
/// Shift (audit 03-12, #14 and the lot's `paste-shortcuts`).
#[cfg(test)]
mod paste_shortcut_tests {
    use super::*;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    fn key(modifiers: KeyModifiers) -> KeyEvent {
        KeyEvent::new(KeyCode::Char('v'), modifiers)
    }

    #[test]
    fn ctrl_shift_v_pastes_text() {
        let v = key(KeyModifiers::CONTROL | KeyModifiers::SHIFT);
        assert_eq!(
            paste_shortcut(v.modifiers),
            Some(PasteShortcut::Text),
            "Ctrl+Shift+V is how most Linux terminals paste"
        );
    }

    #[test]
    fn the_chords_the_terminals_leave_us_keep_their_meaning() {
        for modifiers in [
            KeyModifiers::CONTROL,
            KeyModifiers::CONTROL | KeyModifiers::ALT,
        ] {
            assert_eq!(
                paste_shortcut(modifiers),
                Some(PasteShortcut::Text),
                "{modifiers:?}: a Ctrl chord pastes text"
            );
        }
        for modifiers in [KeyModifiers::ALT, KeyModifiers::ALT | KeyModifiers::SHIFT] {
            assert_eq!(
                paste_shortcut(modifiers),
                Some(PasteShortcut::Image),
                "{modifiers:?}: Alt+V is the image one"
            );
        }
    }

    #[test]
    fn a_plain_v_is_not_a_paste() {
        assert_eq!(paste_shortcut(KeyModifiers::NONE), None);
        assert_eq!(paste_shortcut(KeyModifiers::SHIFT), None);
    }

    #[test]
    fn the_help_names_every_chord_that_pastes() {
        for lang_tag in ["es", "en"] {
            let lang: unic_langid::LanguageIdentifier = lang_tag.parse().expect("valid tag");
            let entries = crate::tui::modals::help_entries();
            let ctrl_v = entries
                .iter()
                .find(|entry| {
                    crate::tui::i18n::t_simple(&lang, entry.title_key).to_string() == "Ctrl+V"
                })
                .unwrap_or_else(|| panic!("{lang_tag}: no Ctrl+V help entry"));
            let detail = crate::tui::i18n::t_simple(&lang, ctrl_v.detail_key).to_string();
            assert!(detail.contains("Ctrl+Shift+V"), "{lang_tag}: {detail}");
            assert!(detail.contains("Ctrl+Alt+V"), "{lang_tag}: {detail}");
            let alt_v = entries
                .iter()
                .find(|entry| {
                    crate::tui::i18n::t_simple(&lang, entry.title_key).to_string() == "Alt+V"
                })
                .unwrap_or_else(|| panic!("{lang_tag}: no Alt+V help entry"));
            let detail = crate::tui::i18n::t_simple(&lang, alt_v.detail_key).to_string();
            assert!(detail.contains("Alt+V"), "{lang_tag}: {detail}");
        }
    }
}

/// The clipboard read happens off the loop (lote 138).
///
/// It used to happen inside the loop — one `wl-paste` process, 45 ms p50 and
/// 69 ms p95 on this machine — so an Enter pressed meanwhile waited in the
/// terminal's own queue and could never get ahead of the paste. Now the read is
/// asked for on a worker and the answer is applied through the same door, so
/// these tests pin what that door does with an answer that was read earlier:
/// the paste lands the same, and nothing reads the clipboard twice.
#[cfg(test)]
mod clipboard_read_tests {
    use super::*;
    use crate::tui::keymap::InputAction;
    use crossterm::event::KeyEvent;

    /// A clipboard that says what a test wants and counts what was asked.
    struct Fake {
        text: Option<String>,
        image: Option<String>,
        text_reads: usize,
        image_reads: usize,
    }

    impl Fake {
        fn with_text(text: &str) -> Self {
            Self {
                text: Some(text.to_string()),
                image: None,
                text_reads: 0,
                image_reads: 0,
            }
        }

        fn with_nothing() -> Self {
            Self {
                text: None,
                image: None,
                text_reads: 0,
                image_reads: 0,
            }
        }
    }

    impl Clipboard for Fake {
        fn text(&mut self) -> Option<String> {
            self.text_reads += 1;
            self.text.clone()
        }

        fn image(&mut self) -> Result<String, String> {
            self.image_reads += 1;
            self.image.clone().ok_or_else(|| "no image".to_string())
        }
    }

    fn app_ready() -> App {
        let mut app = App::default();
        app.startup_complete = true;
        app
    }

    #[test]
    fn ctrl_v_reads_the_text_and_never_asks_the_image_for_it() {
        let mut fake = Fake::with_text("desde el portapapeles");

        let read = ClipboardRead::read_with(PasteRead::TextThenImage, &mut fake);

        assert_eq!(fake.text_reads, 1, "the text is what Ctrl+V is for");
        assert_eq!(
            fake.image_reads, 0,
            "an image nobody is going to look at must not cost a process"
        );
        drop(read);
    }

    #[test]
    fn the_answer_that_was_read_earlier_lands_exactly_like_the_live_one() {
        let mut fake = Fake::with_text("una línea pegada");
        let read = ClipboardRead::read_with(PasteRead::TextThenImage, &mut fake);

        let mut app = app_ready();
        let mut clipboard = read;
        app.apply_input_action(InputAction::PasteClipboard, &mut clipboard);

        assert_eq!(app.active_session().unwrap().input, "una línea pegada");
        assert!(
            app.active_session().unwrap().pending_images.is_empty(),
            "text wins, still"
        );
        assert_eq!(
            fake.text_reads, 1,
            "applying the answer must not read the clipboard again"
        );
    }

    #[test]
    fn a_read_that_finds_no_text_brings_the_image_in_the_same_trip() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("captura.png");
        std::fs::write(&path, b"\x89PNG\r\n\x1a\n").unwrap();
        let mut fake = Fake::with_nothing();
        fake.image = Some(path.to_string_lossy().into_owned());

        let read = ClipboardRead::read_with(PasteRead::TextThenImage, &mut fake);

        assert_eq!(fake.text_reads, 1);
        assert_eq!(fake.image_reads, 1, "the image is read in the same trip");

        let mut app = app_ready();
        let mut clipboard = read;
        app.apply_input_action(InputAction::PasteClipboard, &mut clipboard);
        assert_eq!(app.active_session().unwrap().input, "[Image 1]");
    }

    #[test]
    fn alt_v_reads_the_image_alone() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("captura.png");
        std::fs::write(&path, b"\x89PNG\r\n\x1a\n").unwrap();
        let mut fake = Fake::with_text("texto que Alt+V ignora");
        fake.image = Some(path.to_string_lossy().into_owned());

        let read = ClipboardRead::read_with(PasteRead::Image, &mut fake);

        assert_eq!(fake.text_reads, 0, "Alt+V never asks for the text");
        assert_eq!(fake.image_reads, 1);

        let mut app = app_ready();
        let mut clipboard = read;
        app.apply_input_action(InputAction::PasteImage, &mut clipboard);
        assert_eq!(app.active_session().unwrap().input, "[Image 1]");
    }

    /// A paste whose read failed says what the live one said: the failure is
    /// carried through, not turned into silence.
    #[test]
    fn a_read_with_no_image_still_answers_with_the_reason() {
        let mut fake = Fake::with_nothing();
        let read = ClipboardRead::read_with(PasteRead::Image, &mut fake);

        let mut app = app_ready();
        let mut clipboard = read;
        app.apply_input_action(InputAction::PasteImage, &mut clipboard);

        let bodies: Vec<String> = app.toasts.iter().map(|toast| toast.body.clone()).collect();
        assert_eq!(bodies, vec!["no image".to_string()]);
    }

    /// The other half of the guard: the door a paste goes through is not a
    /// future. If it became one, an Enter could be dispatched between the two —
    /// the bug Claude Code has — and this stops compiling.
    #[test]
    fn the_door_a_paste_goes_through_is_applied_before_it_returns() {
        let mut app = app_ready();
        let mut clipboard =
            ClipboardRead::read_with(PasteRead::TextThenImage, &mut Fake::with_text("ya está"));
        let applied: bool = app.apply_input_action(InputAction::PasteClipboard, &mut clipboard);
        assert!(applied, "the paste is applied by the time the call returns");
        assert_eq!(app.active_session().unwrap().input, "ya está");
        let _ = KeyEvent::new(
            crossterm::event::KeyCode::Enter,
            crossterm::event::KeyModifiers::NONE,
        );
    }
}

/// What the composer says while a clipboard read is in flight.
#[cfg(test)]
mod paste_clock_tests {
    use super::*;
    use crate::tui::i18n::{lang_en, lang_es, t_simple};
    use std::time::{Duration, Instant};

    fn app_ready() -> App {
        let mut app = App::default();
        app.startup_complete = true;
        app
    }

    fn bodies(app: &App) -> Vec<String> {
        app.toasts.iter().map(|toast| toast.body.clone()).collect()
    }

    #[test]
    fn a_read_in_flight_is_what_an_enter_waits_behind() {
        let mut app = app_ready();
        let t0 = Instant::now();
        assert!(!app.paste_in_flight(), "nothing is being read yet");

        app.paste_started(t0);
        assert!(app.paste_in_flight(), "the Enter waits from here");

        app.paste_landed();
        assert!(
            !app.paste_in_flight(),
            "and it is free again once the paste lands"
        );
    }

    #[test]
    fn nothing_is_said_before_the_bar() {
        let mut app = app_ready();
        let t0 = Instant::now();
        app.paste_started(t0);

        assert!(
            !app.announce_slow_paste(t0 + Duration::from_millis(299)),
            "a paste that is about to land needs no notice"
        );
        assert!(app.toasts.is_empty());
    }

    #[test]
    fn past_the_bar_the_composer_says_pegando_once_and_only_once() {
        let mut app = app_ready();
        let t0 = Instant::now();
        app.paste_started(t0);

        assert!(app.announce_slow_paste(t0 + Duration::from_millis(301)));
        assert_eq!(
            bodies(&app),
            vec![t_simple(&app.lang, "paste-in-progress").to_string()]
        );

        assert!(
            !app.announce_slow_paste(t0 + Duration::from_millis(900)),
            "the same wait is said once"
        );
        assert_eq!(bodies(&app).len(), 1);
    }

    #[test]
    fn the_notice_goes_with_the_paste_it_was_about() {
        let mut app = app_ready();
        let t0 = Instant::now();
        app.paste_started(t0);
        app.announce_slow_paste(t0 + Duration::from_millis(400));

        app.paste_landed();

        assert!(
            app.toasts.is_empty(),
            "«pegando…» must not outlive the paste: {:?}",
            bodies(&app)
        );
    }

    #[test]
    fn a_paste_that_never_comes_back_says_so_and_frees_the_keyboard() {
        let mut app = app_ready();
        let t0 = Instant::now();
        app.paste_started(t0);
        app.announce_slow_paste(t0 + Duration::from_millis(400));

        app.paste_gave_up();

        assert!(!app.paste_in_flight(), "the loop stops holding the keys");
        let said = bodies(&app);
        assert_eq!(
            said,
            vec![t_simple(&app.lang, "paste-gave-up").to_string()],
            "the notice about the wait is replaced by the one about the failure"
        );
    }

    /// Both notices reach the person in the language of the session.
    #[test]
    fn the_two_notices_speak_the_language_of_the_session() {
        for (lang, pasting, lost) in [
            (lang_es(), "Pegando…", "no llegó"),
            (lang_en(), "Pasting…", "never arrived"),
        ] {
            let mut app = app_ready();
            app.lang = lang.clone();
            let t0 = Instant::now();
            app.paste_started(t0);
            app.announce_slow_paste(t0 + Duration::from_millis(400));
            let said = bodies(&app);
            assert_eq!(said, vec![pasting.to_string()], "{lang}: {said:?}");

            app.paste_landed();
            app.paste_gave_up();
            let said = bodies(&app);
            assert_eq!(said.len(), 1, "{lang}: {said:?}");
            assert!(said[0].contains(lost), "{lang}: {said:?}");
            assert!(
                !said[0].contains("{missing"),
                "{lang}: the key exists in the locale file: {said:?}"
            );
        }
    }
}
