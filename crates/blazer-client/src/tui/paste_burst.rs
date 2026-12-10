//! Pastes that arrive as a stream of key presses instead of one paste event.
//!
//! On Windows crossterm reads the console API, which never reports bracketed
//! paste: what the person pasted — and the path a file dropped on the window
//! becomes — arrives as very fast key presses. Typed that way, a paste shows up
//! letter by letter, and a dropped video stays a path in the message instead of
//! becoming `[Video 1]`, because the path detection lives in the paste door
//! (`paste::pasted_image_paths`, called from `App::paste_text_with`).
//!
//! This is Codex's paste-burst detection, written for Blazer. Characters that
//! arrive under [`CHAR_INTERVAL`] apart are a paste: the first ones are taken
//! back out of the composer ("retro grab"), the rest are held, and the short
//! pause after the last key lands everything through
//! [`InputAction::PasteText`] — the same door as `Event::Paste` — so a burst
//! inherits everything a paste already does: an image or video path becomes an
//! attachment, a long paste folds into a chip, a modal gets what it is owed,
//! and the permission-notice guard sees it.
//!
//! A hand does not type under 8 ms apart, so ordinary typing is never held
//! back. A shortcut (Ctrl or Alt, an arrow, Backspace) cuts the burst and is
//! applied after the text it interrupted, in the order the person typed it, and
//! Enter inside a burst is the line break it is in a paste — never "send".
//!
//! Nothing here is Windows-only: a terminal on Linux or macOS that does not do
//! bracketed paste sends its pastes exactly the same way. The pause that says
//! "the burst is over" is the same on every platform, and long enough for the
//! dumps one Windows paste arrives in: a dump landing on its own would be a
//! second chip for a paste that is still going.

use std::time::Duration;
use std::time::Instant;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::keymap::InputAction;
use super::paste::SystemClipboard;
use super::App;

/// Longest gap between two characters of one burst.
///
/// Deliberately strict: an interval of exactly 8 ms is already "slow", so a
/// hand that types 8 ms apart or slower is never mistaken for a paste.
pub(super) const CHAR_INTERVAL: Duration = Duration::from_millis(8);
/// How many characters under that gap make a burst. Nobody types three in a
/// row that fast.
const MIN_FAST_CHARS: u16 = 3;
/// How long Enter keeps meaning "line break" after a burst: it outlives the
/// text it belongs to, so a slightly late Enter still does not send.
pub(super) const ENTER_WINDOW: Duration = Duration::from_millis(120);
/// How long a burst waits for one more key before it lands.
///
/// Longer than any gap inside one paste, on purpose. Windows pays for the
/// console API here: a single paste arrives in dumps whose gaps have been seen
/// reaching tens of milliseconds, and landing the first dump because its sender
/// paused gives a person two chips for one paste — or, when each dump is short,
/// twenty lines of text nobody offered to fold. The wait is the same on every
/// platform: a terminal that does not do bracketed paste delivers its pastes
/// exactly this way.
const IDLE_TIMEOUT: Duration = Duration::from_millis(250);

/// What the burst decided about one key.
pub(super) enum BurstKey {
    /// The key belongs to the burst: nothing reaches the composer yet.
    Absorbed,
    /// The key goes to the dispatcher, after whatever the burst released.
    Apply {
        /// Text the burst was holding when this key cut it, for the paste door.
        flush: Option<String>,
        /// The key to apply, possibly reshaped (an Enter inside the window
        /// becomes the line break it would be in a paste).
        key: KeyEvent,
    },
}

/// The state of the burst in flight: what was taken back, what is held, and
/// when Enter stops meaning "line break".
#[derive(Default)]
pub(super) struct PasteBurst {
    /// When the last character arrived, and how many came in this run.
    last_char_at: Option<Instant>,
    fast_chars: u16,
    /// The first characters of the run that reached the composer as typing:
    /// what a retro grab takes back. Bounded — the grab only ever needs the
    /// first [`MIN_FAST_CHARS`] of them.
    recent: String,
    /// This run was already refused a grab (a modal took those keys, a question
    /// is on screen, a denied call is being explained): type it out as before.
    refused: bool,
    /// The paste being held back, waiting for its last key.
    buffer: String,
    /// Until when an Enter means "line break" instead of "send".
    newline_until: Option<Instant>,
}

impl PasteBurst {
    /// A burst is being held back right now.
    fn holding(&self) -> bool {
        !self.buffer.is_empty()
    }

    /// How long the loop may rest before it has to land the burst.
    ///
    /// `None` when there is nothing held: the Enter window needs no timer of
    /// its own, because nothing has to happen when it runs out.
    pub(super) fn flush_deadline(&self) -> Option<Instant> {
        if !self.holding() {
            return None;
        }
        self.last_char_at.map(|last| last + IDLE_TIMEOUT)
    }

    /// Feed one key the terminal delivered `now`.
    ///
    /// `now` is when the key was *read* (see `EventPump`), never when the loop
    /// got round to it: under load those are tens of milliseconds apart, and
    /// every interval here is about the person and the paste, not the machine.
    pub(super) fn on_key(&mut self, key: KeyEvent, now: Instant, app: &mut App) -> BurstKey {
        // A line break or a tab inside a burst is a character of the paste: a
        // paste of twenty lines must not send twenty messages. Held true only
        // inside the Enter window, which every character of the paste keeps
        // open: past it, an Enter is the person's own and it sends.
        if self.holding() && is_paste_control(&key) && self.in_window(now) {
            let as_text = if key.code == KeyCode::Enter { '\n' } else { '\t' };
            self.buffer.push(as_text);
            self.last_char_at = Some(now);
            self.extend_window(now);
            return BurstKey::Absorbed;
        }
        let Some(ch) = typed_char(&key) else {
            // Anything that types no character — a chord, an arrow, Backspace —
            // cuts the burst. Its text goes out first, so a Ctrl+C half way
            // through a paste still finds the text it interrupted and the order
            // the person typed is kept.
            let enter = key.code == KeyCode::Enter
                && key.modifiers == KeyModifiers::NONE
                && self.in_window(now);
            let flush = self.cut();
            if enter {
                // Just after a burst, Enter is the line break that belongs with
                // it: a paste followed by Enter must not send the message.
                self.extend_window(now);
                return BurstKey::Apply {
                    flush,
                    key: KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT),
                };
            }
            return BurstKey::Apply { flush, key };
        };

        let fast = self
            .last_char_at
            .is_some_and(|last| now.saturating_duration_since(last) < CHAR_INTERVAL);
        self.last_char_at = Some(now);
        if self.holding() {
            // Mid-burst: the character joins the paste instead of the composer.
            self.buffer.push(ch);
            self.extend_window(now);
            return BurstKey::Absorbed;
        }

        self.fast_chars = if fast { self.fast_chars.saturating_add(1) } else { 1 };
        if !fast {
            // A new run: nothing of the old one is ours to take back.
            self.recent.clear();
            self.refused = false;
        }
        if self.fast_chars >= MIN_FAST_CHARS && !self.refused {
            // Three characters under 8 ms apart is a paste arriving as keys.
            // Take back the ones that already reached the composer and hold the
            // rest, so the whole thing can land through the paste door as one
            // piece instead of being typed out and shown doing it.
            if app.retract_typed_prefix(&self.recent) {
                self.buffer.push_str(&std::mem::take(&mut self.recent));
                self.buffer.push(ch);
                self.extend_window(now);
                return BurstKey::Absorbed;
            }
            // Whatever those keys did, they did not land in the composer as
            // text. The run is typed out key by key, exactly as before.
            self.refused = true;
            self.recent.clear();
        }
        if !self.refused && self.recent.chars().count() < MIN_FAST_CHARS as usize {
            // This one reached the composer as typing; if the run turns out to
            // be a paste it is one of the characters taken back.
            self.recent.push(ch);
        }
        if self.fast_chars >= MIN_FAST_CHARS || self.in_window(now) {
            self.extend_window(now);
        }
        BurstKey::Apply { flush: None, key }
    }

    /// Land the burst once no more keys are coming.
    ///
    /// The Enter window is deliberately left alone: it outlives the text, so an
    /// Enter that arrives a few milliseconds after this still breaks the line
    /// instead of sending.
    pub(super) fn take_flush_if_due(&mut self, now: Instant) -> Option<String> {
        if !self.holding() {
            return None;
        }
        if let Some(last) = self.last_char_at {
            if now.saturating_duration_since(last) <= IDLE_TIMEOUT {
                return None;
            }
        }
        self.reset_run();
        self.take_buffer()
    }

    /// Give up the held text now, without waiting for the timeout.
    pub(super) fn take_flush_now(&mut self) -> Option<String> {
        self.reset_run();
        self.take_buffer()
    }

    fn take_buffer(&mut self) -> Option<String> {
        if self.buffer.is_empty() {
            None
        } else {
            Some(std::mem::take(&mut self.buffer))
        }
    }

    /// A key that is not part of a burst ends the run and its Enter window.
    fn cut(&mut self) -> Option<String> {
        let flush = self.take_flush_now();
        self.newline_until = None;
        flush
    }

    fn reset_run(&mut self) {
        self.last_char_at = None;
        self.fast_chars = 0;
        self.recent.clear();
        self.refused = false;
    }

    fn extend_window(&mut self, now: Instant) {
        self.newline_until = Some(now + ENTER_WINDOW);
    }

    fn in_window(&self, now: Instant) -> bool {
        self.newline_until.is_some_and(|until| now <= until)
    }
}

/// The character a key types, when it types one.
///
/// Shift is a character (`A`, `?`); Ctrl and Alt make a chord, and AltGr has
/// already been turned into the character it types by `normalize_altgr`.
fn typed_char(key: &KeyEvent) -> Option<char> {
    match key.code {
        KeyCode::Char(c)
            if !key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
        {
            Some(c)
        }
        _ => None,
    }
}

/// A key that is a character of a paste and a shortcut of its own.
fn is_paste_control(key: &KeyEvent) -> bool {
    matches!(key.code, KeyCode::Enter | KeyCode::Tab)
        && !key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
}

impl App {
    /// Feed one key through the burst and apply whatever it released.
    ///
    /// Returns the key the dispatcher still has to apply, if any: a burst holds
    /// its characters back until it knows they are a paste, and a key that cuts
    /// one is applied after the text it interrupted. This is the only hook the
    /// run loop needs for keys.
    pub(super) fn apply_burst_key(
        &mut self,
        burst: &mut PasteBurst,
        key: KeyEvent,
        now: Instant,
    ) -> Option<KeyEvent> {
        let (flush, key) = match burst.on_key(key, now, self) {
            BurstKey::Absorbed => return None,
            BurstKey::Apply { flush, key } => (flush, key),
        };
        if let Some(text) = flush {
            self.land_burst(&text);
        }
        Some(key)
    }

    /// The loop's idle tick: land the burst if it has timed out.
    ///
    /// Returns whether something changed, so the frame knows to be drawn.
    pub(super) fn flush_burst_if_due(&mut self, burst: &mut PasteBurst, now: Instant) -> bool {
        match burst.take_flush_if_due(now) {
            Some(text) => {
                self.land_burst(&text);
                true
            }
            None => false,
        }
    }

    /// Land a held burst now, whatever its clock says.
    pub(super) fn flush_burst_now(&mut self, burst: &mut PasteBurst) -> bool {
        match burst.take_flush_now() {
            Some(text) => {
                self.land_burst(&text);
                true
            }
            None => false,
        }
    }

    /// Give a burst the door a paste gets.
    ///
    /// One call, so everything a paste does happens once for the whole burst:
    /// paths become attachments, a long paste a chip, a modal gets its text, and
    /// nothing is typed character by character.
    fn land_burst(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        tracing::debug!(
            target: "blazer::keys",
            chars = text.chars().count(),
            "paste burst landed as one paste"
        );
        let action = InputAction::PasteText(text.to_string());
        let mut clipboard = SystemClipboard;
        self.apply_input_action(action, &mut clipboard);
    }

    /// Take back the characters a burst already typed into the composer.
    ///
    /// The grab is exact — the characters have to be right before the cursor,
    /// untouched — so a burst can never eat text it did not write. A modal that
    /// took the keys, a question on screen, a denied call being explained: the
    /// prefix is not there, the grab is refused, and the run is typed out key by
    /// key like it was before.
    fn retract_typed_prefix(&mut self, chars: &str) -> bool {
        if chars.is_empty() || self.modal.is_some() || self.deny_input.is_some() {
            return false;
        }
        let Some(start) = self.active_session().and_then(|session| {
            let before = session.input.get(..session.input_cursor)?;
            before.ends_with(chars).then(|| session.input_cursor - chars.len())
        }) else {
            return false;
        };
        if let Some(session) = self.active_session_mut() {
            session.input.replace_range(start..session.input_cursor, "");
            session.input_cursor = start;
        }
        self.refresh_command_menu();
        // The same characters arrive again in a moment, as a paste, and a paste
        // never opens the mention menu: one the typing opened goes with them.
        if chars.contains('@') {
            self.mention_popup_selected = None;
        }
        true
    }
}

#[cfg(test)]
mod paste_burst_tests {
    use super::*;
    use std::time::{Duration, Instant};

    /// One millisecond apart: a paste, the way Windows delivers it.
    const PASTE: Duration = Duration::from_millis(1);
    /// Sixty milliseconds apart: a hand, not a paste.
    const HAND: Duration = Duration::from_millis(60);
    /// Long enough for a burst to land and for any Enter window to close.
    const IDLE: Duration = Duration::from_millis(400);

    fn ch(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)
    }

    fn enter() -> KeyEvent {
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)
    }

    fn tab() -> KeyEvent {
        KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE)
    }

    fn ctrl(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
    }

    /// The run loop, minus the terminal: keys go to the burst exactly as the
    /// loop hands them, and what comes back is applied the way the dispatcher
    /// applies it.
    struct Typing {
        app: App,
        burst: PasteBurst,
        at: Instant,
        /// How many messages the dispatcher would have sent.
        sent: usize,
    }

    impl Typing {
        fn new() -> Self {
            let mut app = App::default();
            app.startup_complete = true;
            Self {
                app,
                burst: PasteBurst::default(),
                at: Instant::now(),
                sent: 0,
            }
        }

        /// One key, `gap` after the previous one.
        fn key(&mut self, key: KeyEvent, gap: Duration) -> Option<KeyEvent> {
            self.at += gap;
            let key = self.app.apply_burst_key(&mut self.burst, key, self.at)?;
            match (key.code, key.modifiers) {
                (KeyCode::Char(c), KeyModifiers::NONE | KeyModifiers::SHIFT) => {
                    if let Some(session) = self.app.active_session_mut() {
                        session.input.insert(session.input_cursor, c);
                        session.input_cursor += c.len_utf8();
                    }
                }
                (KeyCode::Enter, KeyModifiers::SHIFT) => {
                    let mut clipboard = SystemClipboard;
                    self.app
                        .apply_input_action(InputAction::Newline, &mut clipboard);
                }
                (KeyCode::Enter, KeyModifiers::NONE) => self.sent += 1,
                _ => {}
            }
            Some(key)
        }

        fn text(&mut self, text: &str, gap: Duration) {
            for c in text.chars() {
                self.key(ch(c), gap);
            }
        }

        /// The loop's idle tick: nothing happened, so nothing may be waiting.
        fn idle(&mut self, gap: Duration) -> bool {
            self.at += gap;
            self.app.flush_burst_if_due(&mut self.burst, self.at)
        }

        fn input(&self) -> String {
            self.app.active_session().unwrap().input.clone()
        }

        /// How many edits came in through the paste door: typing pushes no undo
        /// entry, a paste pushes exactly one.
        fn pastes(&self) -> usize {
            self.app.active_session().unwrap().undo_stack.len()
        }
    }

    #[test]
    fn a_burst_of_keys_lands_as_one_paste_with_its_text_exact() {
        // What Windows Terminal sends for Explorer's "Copy as path" of a
        // dropped video: quotes and all.
        let pasted = "\"C:\\Users\\x\\clip.mp4\"";
        let mut typing = Typing::new();

        typing.text(pasted, PASTE);
        assert!(typing.idle(IDLE), "the burst had something to land");

        assert_eq!(typing.input(), pasted, "not one character lost or doubled");
        assert_eq!(
            typing.pastes(),
            1,
            "one paste, not twenty-five keystrokes"
        );
        assert_eq!(typing.sent, 0);
    }

    #[test]
    fn a_dropped_image_path_is_attached_instead_of_typed() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("captura.png");
        std::fs::write(&path, b"\x89PNG\r\n\x1a\n").unwrap();
        let dropped = format!("\"{}\"", path.to_string_lossy());
        let mut typing = Typing::new();

        typing.text(&dropped, PASTE);
        typing.idle(IDLE);

        assert_eq!(
            typing.input(),
            "[Image 1]",
            "a dropped image is an attachment, not a path in the message"
        );
        assert_eq!(typing.app.active_session().unwrap().pending_images.len(), 1);
    }

    #[test]
    fn a_long_burst_folds_into_one_chip() {
        // Only the paste door folds a long paste into a chip: this is the proof
        // that a burst is one `PasteText`, not twenty typed lines.
        let text = (1..=20)
            .map(|n| format!("línea {n}"))
            .collect::<Vec<_>>()
            .join("\n");
        let mut typing = Typing::new();
        for c in text.chars() {
            let key = if c == '\n' { enter() } else { ch(c) };
            typing.key(key, PASTE);
        }
        typing.idle(IDLE);

        let expected =
            crate::tui::i18n::t(&typing.app.lang, "paste-chip-lines", &[("lines", &20isize)])
                .to_string();
        let session = typing.app.active_session().unwrap();
        assert_eq!(session.input, expected);
        assert_eq!(session.collapsed_pastes.len(), 1);
        assert_eq!(session.collapsed_pastes[0].text, text);
        assert_eq!(typing.sent, 0, "twenty lines are one paste, not twenty messages");
    }

    #[test]
    fn the_two_dumps_of_one_paste_are_one_chip() {
        // Windows delivers one paste as dumps tens of milliseconds apart. The
        // loop's idle tick used to land the first dump as a paste of its own,
        // so one paste came out as two chips (or, when each dump was short, as
        // twenty lines of text nobody could fold).
        let lines = (1..=30)
            .map(|n| format!("línea {n}"))
            .collect::<Vec<_>>();
        // One paste, delivered as two dumps: the first fifteen lines, then the
        // line break that joins them and the other fifteen.
        let first = lines[..15].join("\n");
        let second = format!("\n{}", lines[15..].join("\n"));
        let whole = format!("{first}{second}");
        let mut typing = Typing::new();

        typing.text(&first, PASTE);
        assert!(
            !typing.idle(Duration::from_millis(80)),
            "the paste may still be coming: the first dump must not land yet"
        );
        typing.text(&second, PASTE);
        assert!(typing.idle(IDLE), "the paste ended, so it lands");

        let expected =
            crate::tui::i18n::t(&typing.app.lang, "paste-chip-lines", &[("lines", &30isize)])
                .to_string();
        let session = typing.app.active_session().unwrap();
        assert_eq!(session.input, expected, "one chip for the whole paste");
        assert_eq!(session.collapsed_pastes.len(), 1, "one paste, one chip");
        assert_eq!(session.collapsed_pastes[0].text, whole);
        assert_eq!(typing.sent, 0);
    }

    #[test]
    fn enter_long_after_a_paste_still_sends_while_its_text_waits() {
        // The wait for a paste's next dump must not eat an Enter the person
        // pressed later to send: past the enter window, the burst lands and the
        // Enter is the one it always was.
        let mut typing = Typing::new();

        typing.text("hola", PASTE);
        let key = typing.key(enter(), Duration::from_millis(200));

        assert_eq!(key, Some(enter()), "the Enter reaches the dispatcher");
        assert_eq!(typing.sent, 1, "and it sends");
        assert_eq!(typing.input(), "hola", "the text it interrupted landed first");
        assert_eq!(typing.pastes(), 1);
    }

    #[test]
    fn typing_by_hand_is_never_held_back() {
        let typed = "hola que tal";
        let mut typing = Typing::new();

        for c in typed.chars() {
            assert!(
                typing.key(ch(c), HAND).is_some(),
                "a key typed by hand goes straight to the composer"
            );
            assert!(
                !typing.burst.holding(),
                "nothing is kept back while a hand types"
            );
        }
        typing.idle(IDLE);

        assert_eq!(typing.input(), typed);
        assert_eq!(typing.pastes(), 0, "typing is not a paste");
    }

    #[test]
    fn even_the_fastest_hand_is_typing_and_not_a_paste() {
        let mut typing = Typing::new();

        typing.text("tres", CHAR_INTERVAL);

        assert!(
            !typing.idle(IDLE),
            "8 ms apart is the fastest a hand goes: there is no burst to land"
        );
        assert_eq!(typing.input(), "tres");
        assert_eq!(typing.pastes(), 0);
    }

    #[test]
    fn a_line_break_inside_a_burst_stays_a_line_break() {
        let mut typing = Typing::new();

        typing.text("uno", PASTE);
        typing.key(enter(), PASTE);
        typing.text("dos", PASTE);
        typing.idle(IDLE);

        assert_eq!(typing.input(), "uno\ndos");
        assert_eq!(typing.sent, 0, "a line break inside a paste never sends");
        assert_eq!(typing.pastes(), 1);
    }

    #[test]
    fn a_tab_inside_a_burst_is_a_character_of_the_paste() {
        let mut typing = Typing::new();

        typing.text("uno", PASTE);
        typing.key(tab(), PASTE);
        typing.text("dos", PASTE);
        typing.idle(IDLE);

        assert_eq!(typing.input(), "uno\tdos", "a tab pasted must not complete");
        assert_eq!(typing.pastes(), 1);
    }

    #[test]
    fn ctrl_c_half_way_through_a_burst_is_still_ctrl_c() {
        let mut typing = Typing::new();
        typing.text("C:\\Users", PASTE);
        assert!(typing.burst.holding(), "the burst was being held");

        let key = typing.key(ctrl('c'), PASTE);

        assert_eq!(key, Some(ctrl('c')), "the chord reaches the dispatcher");
        assert_eq!(
            typing.input(),
            "C:\\Users",
            "the text it interrupted landed first, whole"
        );
        assert_eq!(typing.pastes(), 1);
        assert!(!typing.burst.holding(), "the burst is over");
    }

    #[test]
    fn enter_after_normal_typing_still_sends() {
        let mut typing = Typing::new();

        typing.text("hola", HAND);
        typing.key(enter(), HAND);

        assert_eq!(typing.sent, 1, "typing then Enter sends, as always");
    }

    #[test]
    fn enter_well_after_a_paste_sends() {
        let mut typing = Typing::new();

        typing.text("hola", PASTE);
        typing.idle(IDLE);
        typing.key(enter(), IDLE);

        assert_eq!(typing.sent, 1);
    }

    #[test]
    fn two_quick_chars_are_not_a_paste() {
        let mut typing = Typing::new();

        typing.key(ch('o'), PASTE);
        typing.key(ch('k'), PASTE);
        assert!(!typing.burst.holding(), "two characters are not a burst");

        typing.key(enter(), PASTE);
        assert_eq!(typing.sent, 1);
    }

    #[test]
    fn the_grab_never_takes_text_the_composer_did_not_write() {
        let mut app = App::default();
        app.startup_complete = true;
        app.insert_text_at_cursor("hola");

        assert!(
            !app.retract_typed_prefix("adios"),
            "what is not right before the cursor is not taken"
        );
        assert_eq!(app.active_session().unwrap().input, "hola");

        app.deny_input = Some(String::new());
        assert!(
            !app.retract_typed_prefix("la"),
            "a denied call being explained owns the keys"
        );
        app.deny_input = None;

        assert!(app.retract_typed_prefix("la"), "exactly what was typed");
        assert_eq!(app.active_session().unwrap().input, "ho");
        assert_eq!(app.active_session().unwrap().input_cursor, 2);
    }
}
