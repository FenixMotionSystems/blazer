use super::input_trace::InputTrace;
use super::keymap::InputAction;
use super::paste_burst::PasteBurst;
use super::*;
use crate::tr;
use crossterm::event::KeyEvent;
use std::collections::VecDeque;

/// Bound redraws caused by terminals that encode a paste as hundreds of
/// ordinary key presses. At 60 Hz typing still feels immediate, while the
/// event loop can drain a pasted block between frames instead of making the
/// terminal wait for one full render per character.
const INPUT_REDRAW_MIN: Duration = Duration::from_millis(16);
#[cfg(windows)]
const WINDOWS_RAW_MODE_CHECK_INTERVAL: Duration = Duration::from_millis(100);

/// Terminals do not agree on the exact Ctrl+C event shape. Kitty commonly
/// reports lowercase `c` + CONTROL, while Windows/WezTerm may preserve Shift,
/// uppercase the character, or surface the ASCII ETX control character.
fn is_ctrl_c_key(key: &KeyEvent) -> bool {
    match key.code {
        KeyCode::Char('\u{3}') => true,
        KeyCode::Char('c' | 'C') => key.modifiers.contains(KeyModifiers::CONTROL),
        _ => false,
    }
}

/// Ctrl+L, the chord every terminal program shares for "repaint".
///
/// Kept next to [`is_ctrl_c_key`] because it answers the same question: does
/// this event mean the shortcut, or is it a character for the prompt? A miss
/// here is not harmless — whatever the terminal sent falls through to the text
/// arm and is typed into the message.
///
/// The modals that own every other key (the cost screen, the key field, the
/// generation card) ask this one first and decline it, so the chord reaches
/// the screen no matter what is drawn on it.
pub(crate) fn is_repaint_shortcut(key: &KeyEvent) -> bool {
    match key.code {
        // Some terminals surface the ASCII form feed instead of naming the
        // chord, the way Ctrl+C arrives as ETX, and others keep the Shift that
        // came with the uppercase letter. Both are the chord.
        KeyCode::Char('\u{c}') => true,
        KeyCode::Char('l' | 'L') => key.modifiers.contains(KeyModifiers::CONTROL),
        _ => false,
    }
}

/// A key event that is only a modifier going down (Ctrl, Shift, Alt, AltGr…).
/// With REPORT_ALL_KEYS_AS_ESCAPE_CODES the terminal sends these as keys of
/// their own, and treating them as "some other key" cleared the chat selection
/// the instant Ctrl went down — so the C of Ctrl+C found nothing to copy.
fn is_modifier_only(key: &KeyEvent) -> bool {
    matches!(key.code, KeyCode::Modifier(_))
}

/// Whether this iteration draws a frame.
///
/// The animation budget decides how often the screen moves on its own; it must
/// never decide when something the person did shows up. A keystroke asks for a
/// frame and gets one at the input cap (60 fps) even at the waiting rate, or a
/// quarter of a second would pass between the letter and the letter.
///
/// Idle draws what was asked for and nothing else. It used to draw one frame a
/// second "to keep the status bar's clock current" — but that clock changes
/// once a minute, so fifty-nine frames a minute repainted an identical screen
/// (the loop asks the clock itself now, see `run_app`). It also drew ten a
/// second while a response object existed, whether or not anything was
/// arriving on it: a placeholder that outlived its stream (a turn parked on an
/// approval, a stream that ended without being cleared) held the interface at
/// three times its resting cost for ever. Arriving text is an
/// `Animation` need and needs no second decider here.
pub(crate) fn should_draw_now(
    need: animation::FrameNeed,
    needs_redraw: bool,
    hover_dirty: bool,
    since_last_frame: Duration,
) -> bool {
    match need {
        // Text arriving, an easing scroll, a flash: the fast rate, as before.
        animation::FrameNeed::Animation => {
            since_last_frame >= Duration::from_millis(animation::ANIM_FRAME_MS)
        }
        // Waiting: the slow budget, except for whatever asked for a frame.
        animation::FrameNeed::Waiting => {
            (needs_redraw && since_last_frame >= INPUT_REDRAW_MIN)
                // The pointer still moves while a tool runs: the hover
                // highlight keeps its own pace instead of the slow one.
                || (hover_dirty
                    && since_last_frame >= Duration::from_millis(animation::ANIM_FRAME_MS))
                || since_last_frame >= Duration::from_millis(animation::WAITING_FRAME_MS)
        }
        animation::FrameNeed::Idle => {
            (needs_redraw && since_last_frame >= INPUT_REDRAW_MIN)
                || (hover_dirty
                    && since_last_frame >= Duration::from_millis(animation::ANIM_FRAME_MS))
        }
    }
}

/// Whether a key held down keeps acting. With the kitty keyboard protocol
/// (REPORT_EVENT_TYPES) a held key arrives as `Repeat`, and only ↑/↓ were let
/// through: holding Backspace, Delete, ←/→ or a letter did nothing after the
/// first press, in every input and modal (2026-10-02). Enter, Esc and Tab stay
/// single: repeating them would send, close or jump on their own. Ctrl/Alt
/// letter chords stay single too; Ctrl+Backspace/Delete repeat (word by word).
fn repeat_keeps_acting(key: &KeyEvent) -> bool {
    match key.code {
        KeyCode::Backspace
        | KeyCode::Delete
        | KeyCode::Left
        | KeyCode::Right
        | KeyCode::Up
        | KeyCode::Down
        | KeyCode::PageUp
        | KeyCode::PageDown => true,
        KeyCode::Char(_) => !key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT),
        _ => false,
    }
}

/// Whether the «Ctrl+C again to exit» warning is on screen and counting down.
///
/// The status bar paints «(Esc para cancelar)» next to it, so Esc has to be
/// what cancels it: the warning used to clear only with the clock, and the
/// parenthesis promised something the key did not do.
fn exit_warning_is_armed(armed_until: Option<Instant>, now: Instant) -> bool {
    armed_until.is_some_and(|until| now < until)
}

#[cfg(test)]
mod key_repeat_tests {
    use super::{catching_a_broken_frame, exit_warning_is_armed, repeat_keeps_acting};
    use std::time::{Duration, Instant};
    use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

    fn held(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
        let mut key = KeyEvent::new(code, modifiers);
        key.kind = KeyEventKind::Repeat;
        key
    }

    /// A frame that panics is a frame lost, not a session lost: `run_app` draws
    /// it inside this, and the terminal is left one `End` short of a hang if the
    /// unwinding got past it (duda 5 of lote 55).
    #[test]
    fn a_panicking_frame_is_dropped_and_the_loop_lives() {
        let drawn = catching_a_broken_frame(|| -> u8 { panic!("the frame blew up") });
        assert!(drawn.is_none(), "the frame did not happen");
        // And it did not take the caller with it: this line runs.
        assert_eq!(catching_a_broken_frame(|| 7u8), Some(7));
    }

    /// The warning promises «(Esc para cancelar)» while it counts down. Esc has
    /// nine other meanings here, but for those two seconds this is the one the
    /// screen is reading out loud.
    #[test]
    fn esc_cancels_the_warning_the_status_bar_promises() {
        let now = Instant::now();
        assert!(
            exit_warning_is_armed(Some(now + Duration::from_secs(1)), now),
            "armed a second ago: Esc cancels it"
        );
        assert!(
            !exit_warning_is_armed(Some(now - Duration::from_millis(1)), now),
            "the countdown is over: Esc is free for its other meanings"
        );
        assert!(
            !exit_warning_is_armed(None, now),
            "no warning on screen, nothing to cancel"
        );
    }

    #[test]
    fn editing_keys_repeat_when_held() {
        for code in [
            KeyCode::Backspace,
            KeyCode::Delete,
            KeyCode::Left,
            KeyCode::Right,
            KeyCode::Up,
            KeyCode::Down,
        ] {
            assert!(
                repeat_keeps_acting(&held(code, KeyModifiers::NONE)),
                "{code:?}"
            );
        }
        assert!(repeat_keeps_acting(&held(
            KeyCode::Backspace,
            KeyModifiers::CONTROL
        )));
        assert!(repeat_keeps_acting(&held(
            KeyCode::Char('a'),
            KeyModifiers::NONE
        )));
        assert!(repeat_keeps_acting(&held(
            KeyCode::Char('A'),
            KeyModifiers::SHIFT
        )));
    }

    #[test]
    fn keys_that_send_close_or_chord_do_not_repeat() {
        for code in [KeyCode::Enter, KeyCode::Esc, KeyCode::Tab] {
            assert!(
                !repeat_keeps_acting(&held(code, KeyModifiers::NONE)),
                "{code:?}"
            );
        }
        assert!(!repeat_keeps_acting(&held(
            KeyCode::Char('c'),
            KeyModifiers::CONTROL
        )));
        assert!(!repeat_keeps_acting(&held(
            KeyCode::Char('x'),
            KeyModifiers::ALT
        )));
    }
}

#[cfg(test)]
mod ctrl_c_event_tests {
    use super::*;

    #[test]
    fn pressing_ctrl_alone_is_not_a_key_that_acts() {
        use crossterm::event::ModifierKeyCode;
        for m in [
            ModifierKeyCode::LeftControl,
            ModifierKeyCode::RightControl,
            ModifierKeyCode::LeftShift,
            ModifierKeyCode::LeftAlt,
            ModifierKeyCode::IsoLevel3Shift,
        ] {
            let key = KeyEvent::new(KeyCode::Modifier(m), KeyModifiers::CONTROL);
            assert!(is_modifier_only(&key), "{m:?}");
            assert!(!is_ctrl_c_key(&key));
        }
        assert!(!is_modifier_only(&KeyEvent::new(
            KeyCode::Char('c'),
            KeyModifiers::CONTROL
        )));
    }

    #[test]
    fn accepts_terminal_variants_of_ctrl_c() {
        assert!(is_ctrl_c_key(&KeyEvent::new(
            KeyCode::Char('c'),
            KeyModifiers::CONTROL,
        )));
        assert!(is_ctrl_c_key(&KeyEvent::new(
            KeyCode::Char('C'),
            KeyModifiers::CONTROL | KeyModifiers::SHIFT,
        )));
        assert!(is_ctrl_c_key(&KeyEvent::new(
            KeyCode::Char('\u{3}'),
            KeyModifiers::NONE,
        )));
    }

    #[test]
    fn plain_or_alt_c_is_not_ctrl_c() {
        assert!(!is_ctrl_c_key(&KeyEvent::new(
            KeyCode::Char('c'),
            KeyModifiers::NONE,
        )));
        assert!(!is_ctrl_c_key(&KeyEvent::new(
            KeyCode::Char('c'),
            KeyModifiers::ALT,
        )));
    }
}

#[cfg(test)]
mod repaint_shortcut_tests {
    use super::*;

    #[test]
    fn ctrl_l_is_the_repaint_chord() {
        assert!(is_repaint_shortcut(&KeyEvent::new(
            KeyCode::Char('l'),
            KeyModifiers::CONTROL,
        )));
        assert!(is_repaint_shortcut(&KeyEvent::new(
            KeyCode::Char('L'),
            KeyModifiers::CONTROL,
        )));
    }

    /// The letter itself belongs to the message: only the chord repaints.
    #[test]
    fn a_typed_l_is_not_the_repaint_chord() {
        assert!(!is_repaint_shortcut(&KeyEvent::new(
            KeyCode::Char('l'),
            KeyModifiers::NONE,
        )));
        assert!(!is_repaint_shortcut(&KeyEvent::new(
            KeyCode::Char('l'),
            KeyModifiers::SHIFT,
        )));
        assert!(!is_repaint_shortcut(&KeyEvent::new(
            KeyCode::Char('l'),
            KeyModifiers::ALT,
        )));
    }

    /// Terminals do not agree on the shape of Ctrl+L any more than they do on
    /// Ctrl+C, and everything this misses is typed into the prompt: a form feed
    /// in the middle of a message, or a chord that does nothing at all.
    #[test]
    fn accepts_the_terminal_variants_of_ctrl_l() {
        assert!(is_repaint_shortcut(&KeyEvent::new(
            KeyCode::Char('\u{c}'),
            KeyModifiers::NONE,
        )));
        assert!(is_repaint_shortcut(&KeyEvent::new(
            KeyCode::Char('L'),
            KeyModifiers::CONTROL | KeyModifiers::SHIFT,
        )));
    }
}

#[cfg(test)]
mod altgr_tests {
    use super::*;

    #[test]
    fn altgr_punctuation_becomes_a_plain_typed_char() {
        let altgr = KeyModifiers::CONTROL | KeyModifiers::ALT;
        let key = normalize_altgr(KeyEvent::new(KeyCode::Char('\\'), altgr));
        assert_eq!(key.code, KeyCode::Char('\\'));
        assert_eq!(key.modifiers, KeyModifiers::NONE);
    }

    #[test]
    fn altgr_with_shift_becomes_a_plain_typed_char() {
        let modifiers = KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SHIFT;
        let key = normalize_altgr(KeyEvent::new(KeyCode::Char('@'), modifiers));
        assert_eq!(key.code, KeyCode::Char('@'));
        assert_eq!(key.modifiers, KeyModifiers::NONE);
    }

    #[test]
    fn ctrl_alt_letter_is_still_a_chord() {
        let modifiers = KeyModifiers::CONTROL | KeyModifiers::ALT;
        let key = normalize_altgr(KeyEvent::new(KeyCode::Char('a'), modifiers));
        assert_eq!(key.code, KeyCode::Char('a'));
        assert_eq!(key.modifiers, modifiers);
    }

    #[test]
    fn ctrl_alone_and_alt_alone_are_unchanged() {
        let ctrl_c = normalize_altgr(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
        assert_eq!(ctrl_c.modifiers, KeyModifiers::CONTROL);
        let alt_1 = normalize_altgr(KeyEvent::new(KeyCode::Char('1'), KeyModifiers::ALT));
        assert_eq!(alt_1.modifiers, KeyModifiers::ALT);
        let alt_dot = normalize_altgr(KeyEvent::new(KeyCode::Char('.'), KeyModifiers::ALT));
        assert_eq!(alt_dot.modifiers, KeyModifiers::ALT);
    }
}

/// A terminal event together with the instant it was read.
///
/// [`PasteBurst`] must judge a paste by when its keys *arrived*, and that is not
/// when this loop looks at them: a frame, a submit, another branch of the
/// `select!` — anything can push the next iteration tens of milliseconds away.
/// With every core busy (reported on Windows while compiling) a paste then
/// looks like slow typing and gets sent one phrase at a time.
struct StampedEvent {
    event: Event,
    arrived_at: Instant,
}

/// Reads terminal events and stamps them where the clock is still about arrival.
///
/// The instant is per *look*, not per event: whatever the terminal already had
/// waiting when this pump looked arrived together, so it is one batch sharing
/// one instant. Reading the clock when a key is classified instead would say
/// "these two keys are 30 ms apart" about two halves of the same paste, because
/// between them the loop drew a frame or finished a submit.
struct EventPump<S> {
    stream: S,
    queued: VecDeque<StampedEvent>,
}

impl<S> EventPump<S>
where
    S: futures::Stream<Item = std::io::Result<Event>> + Unpin,
{
    fn new(stream: S) -> Self {
        Self {
            stream,
            queued: VecDeque::new(),
        }
    }

    async fn next(&mut self) -> Option<StampedEvent> {
        if let Some(stamped) = self.queued.pop_front() {
            return Some(stamped);
        }
        let event = self.stream.next().await?.ok()?;
        let arrived_at = Instant::now();
        self.queued.push_back(StampedEvent { event, arrived_at });
        // Drain what else is already waiting, giving it the same instant: it
        // was in the terminal queue before this look. The drain never awaits,
        // which is what keeps the burst decision independent of how long the
        // loop takes to walk the batch; it also lets the `select!` drop this
        // future at any wake-up without a key being taken and lost.
        loop {
            let event = tokio::select! {
                biased;
                maybe = self.stream.next() => match maybe {
                    Some(Ok(event)) => event,
                    _ => break,
                },
                // Ready immediately: reaching it means the stream was not.
                _ = std::future::ready(()) => break,
            };
            self.queued.push_back(StampedEvent { event, arrived_at });
        }
        self.queued.pop_front()
    }

    /// Put events back in front of everything, keeping their arrival instant.
    ///
    /// What the loop holds behind a clipboard read comes back here (lote 138):
    /// the keys were read, they just were not applied, and putting them in
    /// front of the queue means the order the person typed is the order the
    /// composer gets — the paste first, then the Enter that came behind it.
    fn requeue_front(&mut self, events: impl Iterator<Item = StampedEvent>) {
        for (at, event) in events.enumerate() {
            self.queued.insert(at, event);
        }
    }

    /// Whether keys are already waiting to be applied.
    ///
    /// A burst that is still being read must not be landed between two of its
    /// own keys: the whole paste was in the terminal queue before the first one
    /// was applied, and one slow frame must not cut it in two.
    fn has_queued(&self) -> bool {
        !self.queued.is_empty()
    }
}

/// What of the keys held behind a clipboard read survives giving up on it.
///
/// The read of lote 138 has two endings. When the paste lands, every key comes
/// back behind it, the Enter included. When it never lands — the clipboard
/// stopped answering — the Enter is the one key that must not: it was typed to
/// send a message the paste was part of, and sending it without the paste would
/// be worse than sending nothing, because the message leaves half-written and
/// nobody sees which half (decision of 11-12, 2.1). What was written stays in
/// the box, with the notice of the failed paste, until the person sends it
/// again.
///
/// Alt+Enter is a line break, not a send, so it still lands.
fn survives_a_lost_paste(event: &Event) -> bool {
    !matches!(
        event,
        Event::Key(key)
            if key.code == KeyCode::Enter && key.modifiers != KeyModifiers::ALT
    )
}

#[cfg(test)]
mod event_pump_tests {
    use super::{survives_a_lost_paste, App, EventPump, PasteBurst, StampedEvent};
    use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
    use futures::stream;
    use std::time::{Duration, Instant};

    fn ch(c: char) -> Event {
        Event::Key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE))
    }

    fn enter() -> Event {
        Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
    }

    /// A terminal that has all of `events` waiting and then closes.
    fn waiting(events: Vec<Event>) -> impl futures::Stream<Item = std::io::Result<Event>> + Unpin {
        stream::iter(events.into_iter().map(std::io::Result::Ok))
    }

    fn as_key(event: Event) -> KeyEvent {
        match event {
            Event::Key(key) => key,
            other => panic!("expected a key event, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn a_paste_read_in_one_look_is_one_block_however_slow_the_loop_is() {
        // A Windows paste arrives as key presses. Here the whole paste is
        // already waiting when the loop looks, but every core is busy (the
        // report came from a machine compiling), so walking those keys still
        // takes 20 ms each — far past the 8 ms burst interval.
        //
        // The 20 ms gaps are *processing* gaps. The keys arrived together, so
        // the paste has to stay one block and neither line break may send.
        let events: Vec<Event> = "hola\nadios\n"
            .chars()
            .map(|c| if c == '\n' { enter() } else { ch(c) })
            .collect();
        let mut pump = EventPump::new(waiting(events));
        let mut app = App::default();
        app.startup_complete = true;
        let mut burst = PasteBurst::default();
        while let Some(stamped) = pump.next().await {
            std::thread::sleep(Duration::from_millis(20));
            let Some(key) = app.apply_burst_key(&mut burst, as_key(stamped.event), stamped.arrived_at)
            else {
                continue;
            };
            // What the dispatcher does with the keys the burst lets through: a
            // plain Enter would send the message here, which is the failure.
            match key.code {
                KeyCode::Char(c) => app.insert_text_at_cursor(&c.to_string()),
                KeyCode::Enter if key.modifiers == KeyModifiers::SHIFT => {
                    app.insert_text_at_cursor("\n")
                }
                other => panic!("the burst let a {other:?} through: a line break would send"),
            }
        }
        assert!(
            app.flush_burst_if_due(&mut burst, Instant::now() + Duration::from_secs(1)),
            "the paste is still held"
        );
        assert_eq!(
            app.active_session().unwrap().input,
            "hola\nadios\n",
            "one block, both line breaks, nothing sent"
        );
    }

    #[tokio::test]
    async fn one_look_is_one_instant_and_the_next_look_is_another() {
        let mut pump = EventPump::new(waiting(vec![ch('a'), ch('b')]));
        let first = pump.next().await.expect("the first key");
        let second = pump.next().await.expect("the second key");
        assert_eq!(first.arrived_at, second.arrived_at);
        assert!(pump.next().await.is_none(), "the look is drained");

        // A later look is a later arrival, so typing can still be told apart
        // from a paste.
        std::thread::sleep(Duration::from_millis(20));
        let mut later = EventPump::new(waiting(vec![ch('c')]));
        let third = later.next().await.expect("a key from another look");
        assert!(third.arrived_at > second.arrived_at);
    }

    /// The other half of the guard for lote 138: the keys the loop held behind
    /// a clipboard read go back in front, in their own order, before anything
    /// that arrives later — the paste lands first and the Enter behind it is
    /// the one that sends.
    #[tokio::test]
    async fn held_keys_come_back_in_order_and_ahead_of_what_arrived_later() {
        // One look saw three events: the paste's own key, the Enter pressed
        // while the clipboard was being read, and a letter typed after it.
        let mut pump = EventPump::new(waiting(vec![ch('a'), enter(), ch('c')]));
        let held: Vec<_> = vec![pump.next().await.unwrap(), pump.next().await.unwrap()];

        pump.requeue_front(held.into_iter());

        let first = pump.next().await.expect("the first held key");
        let second = pump.next().await.expect("the Enter behind the paste");
        let third = pump.next().await.expect("the letter typed after it");
        assert_eq!(as_key(first.event).code, KeyCode::Char('a'));
        assert_eq!(as_key(second.event).code, KeyCode::Enter);
        assert_eq!(
            as_key(third.event).code,
            KeyCode::Char('c'),
            "what arrived later keeps its place, behind the two that were held"
        );
        assert!(
            first.arrived_at <= second.arrived_at,
            "their own instants travel with them"
        );
        assert!(pump.next().await.is_none(), "nothing was duplicated");
    }

    /// The other ending of the wait of lote 138 (decision of 11-12, 2.1): the
    /// clipboard never answers, so the paste never lands. The Enter that was
    /// waiting behind it must not send the message on its own — it was typed to
    /// send a message the paste was part of, and that message does not exist —
    /// while everything else the person pressed comes back, in order.
    #[tokio::test]
    async fn the_enter_held_behind_a_lost_paste_never_sends() {
        let mut pump = EventPump::new(waiting(vec![ch('a'), enter(), ch('c')]));
        let held: Vec<_> = vec![pump.next().await.unwrap(), pump.next().await.unwrap()];

        // The read was given up on: what goes back is what survives it.
        let back: Vec<_> = held
            .iter()
            .filter(|held| survives_a_lost_paste(&held.event))
            .map(|held| StampedEvent {
                event: held.event.clone(),
                arrived_at: held.arrived_at,
            })
            .collect();
        assert_eq!(back.len(), 1, "the Enter is the one that does not come back");
        pump.requeue_front(back.into_iter());

        let first = pump.next().await.expect("the letter typed before it");
        assert_eq!(as_key(first.event).code, KeyCode::Char('a'));
        let next = pump.next().await.expect("the letter typed after it");
        assert_eq!(
            as_key(next.event).code,
            KeyCode::Char('c'),
            "no Enter between them: nothing was sent"
        );
        assert!(pump.next().await.is_none());
    }

    /// Only the Enter goes: a bracketed paste or a letter held behind the read
    /// still lands, and so does an Alt+Enter, which is a line break, not a send.
    #[test]
    fn only_the_enter_of_a_lost_paste_is_dropped() {
        let enter = Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        let alt_enter = Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::ALT));
        let letter = ch('x');
        let bracketed = Event::Paste("hola".to_string());
        assert!(!survives_a_lost_paste(&enter));
        assert!(survives_a_lost_paste(&alt_enter));
        assert!(survives_a_lost_paste(&letter));
        assert!(survives_a_lost_paste(&bracketed));
    }

    #[tokio::test]
    async fn without_load_enter_still_sends() {
        // Nothing changes on an idle machine: keys read one look apart keep
        // their own instant, the burst window closes as it always did, and
        // Enter sends.
        let mut app = App::default();
        app.startup_complete = true;
        let mut burst = PasteBurst::default();
        let mut typing = EventPump::new(waiting(vec![ch('h'), ch('o'), ch('l'), ch('a')]));
        while let Some(stamped) = typing.next().await {
            app.apply_burst_key(&mut burst, as_key(stamped.event), stamped.arrived_at);
        }
        std::thread::sleep(super::paste_burst::ENTER_WINDOW + Duration::from_millis(20));
        let mut pressed = EventPump::new(waiting(vec![enter()]));
        let stamped = pressed.next().await.expect("the enter key");
        let key = app
            .apply_burst_key(&mut burst, as_key(stamped.event), stamped.arrived_at)
            .expect("Enter goes to the dispatcher, which sends");
        assert_eq!(key.modifiers, KeyModifiers::NONE);
    }
}

/// The clipboard reads the loop has asked for.
///
/// A paste that has to read the clipboard (Ctrl+V, Alt+V, an empty terminal
/// paste) reads it on a blocking worker: the same read is 45 ms p50 and 69 ms
/// p95 as a `wl-paste` process on this machine and 7 ms through `arboard`, and
/// while it happens the frame keeps being drawn. What did not move is the
/// meaning of a paste — the answer goes through `apply_input_action`, the same
/// door as before — nor the order: the keyboard waits the read out (see the
/// `held_events` queue in `run_app`), so an Enter pressed while the clipboard is
/// being read is applied *after* the paste, never before it (lote 138).
///
/// One read at a time, in the order the person pasted: a second paste waits its
/// turn rather than starting while the first is answering.
struct PasteDesk {
    tx: tokio::sync::mpsc::UnboundedSender<(u64, paste::ClipboardRead)>,
    next_id: u64,
    current: Option<PasteJob>,
    queued: VecDeque<InputAction>,
}

/// The read in flight: which paste it is for, and when it started.
struct PasteJob {
    id: u64,
    action: InputAction,
    started_at: Instant,
}

impl PasteDesk {
    fn new() -> (
        Self,
        tokio::sync::mpsc::UnboundedReceiver<(u64, paste::ClipboardRead)>,
    ) {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        (
            Self {
                tx,
                next_id: 0,
                current: None,
                queued: VecDeque::new(),
            },
            rx,
        )
    }

    /// Take this paste off the loop. Returns whether the loop must stop handling
    /// it here: a paste that brought its own text has nothing to read and is
    /// applied at once, and the second paste waits in line.
    fn ask(&mut self, action: &InputAction, now: Instant) -> bool {
        if action.paste_read().is_none() {
            return false;
        }
        if self.current.is_some() {
            self.queued.push_back(action.clone());
            return true;
        }
        self.start(action.clone(), now);
        true
    }

    fn start(&mut self, action: InputAction, now: Instant) {
        let Some(read) = action.paste_read() else {
            return;
        };
        let id = self.next_id;
        self.next_id += 1;
        let tx = self.tx.clone();
        tokio::task::spawn_blocking(move || {
            // A closed channel means the loop moved on: nobody to tell.
            let _ = tx.send((id, paste::ClipboardRead::read(read)));
        });
        self.current = Some(PasteJob {
            id,
            action,
            started_at: now,
        });
    }

    fn in_flight(&self) -> bool {
        self.current.is_some()
    }

    /// How long the read in flight has been going.
    fn waited(&self, now: Instant) -> Duration {
        self.current.as_ref().map_or(Duration::ZERO, |job| {
            now.saturating_duration_since(job.started_at)
        })
    }

    /// The paste an answer belongs to, when it is the one being waited for.
    ///
    /// An answer with another id belongs to a read the loop gave up on; applying
    /// it would paste something the person already saw fail.
    fn land(&mut self, id: u64) -> Option<InputAction> {
        match self.current.as_ref() {
            Some(job) if job.id == id => self.current.take().map(|job| job.action),
            _ => None,
        }
    }

    /// Start the next paste in line, if any. Returns whether one started.
    fn start_next(&mut self, now: Instant) -> bool {
        let Some(action) = self.queued.pop_front() else {
            return false;
        };
        self.start(action, now);
        self.current.is_some()
    }

    /// Stop waiting: the read never came back (see `PASTE_GIVE_UP_AFTER`). What
    /// still waits in line starts on the next turn.
    fn give_up(&mut self) {
        self.current = None;
    }
}

#[cfg(test)]
mod paste_desk_tests {
    use super::{InputAction, PasteDesk};
    use crate::tui::paste::{PASTE_GIVE_UP_AFTER, PASTE_NOTICE_AFTER};
    use std::time::{Duration, Instant};

    fn image() -> InputAction {
        InputAction::PasteImage
    }

    fn text(text: &str) -> InputAction {
        InputAction::PasteText(text.to_string())
    }

    /// A paste that brought its text reads nothing: it stays on the loop, where
    /// it is applied at once.
    #[tokio::test]
    async fn a_paste_with_its_own_text_takes_no_worker() {
        let (mut desk, _answers) = PasteDesk::new();
        assert!(!desk.ask(&text("hola"), Instant::now()));
        assert!(!desk.in_flight());
    }

    /// Two pastes keep the order they were made in: the second starts when the
    /// first answers.
    #[tokio::test]
    async fn a_second_paste_waits_for_the_first() {
        let (mut desk, _answers) = PasteDesk::new();
        let t0 = Instant::now();
        assert!(desk.ask(&image(), t0));
        assert!(
            desk.ask(&image(), t0),
            "the second one is taken off the loop too"
        );
        let first = desk.current.as_ref().expect("a read in flight").id;

        assert_eq!(desk.land(first), Some(image()));
        assert!(!desk.in_flight(), "nothing starts until the loop asks");
        assert!(desk.start_next(t0), "the paste that was waiting starts");
        let second = desk.current.as_ref().expect("the second read").id;
        assert_ne!(first, second);
        assert_eq!(desk.land(second), Some(image()));
    }

    /// An answer to a read the loop gave up on is dropped: it is not the paste
    /// the person is looking at.
    #[tokio::test]
    async fn an_answer_from_a_read_that_was_given_up_on_is_ignored() {
        let (mut desk, _answers) = PasteDesk::new();
        let t0 = Instant::now();
        desk.ask(&image(), t0);
        let abandoned = desk.current.as_ref().unwrap().id;
        desk.give_up();
        assert!(!desk.in_flight());

        desk.ask(&image(), t0);
        let current = desk.current.as_ref().unwrap().id;
        assert_eq!(desk.land(abandoned), None, "the late answer is not a paste");
        assert_eq!(desk.land(current), Some(image()));
    }

    #[tokio::test]
    async fn the_wait_is_measured_from_the_moment_the_read_started() {
        let (mut desk, _answers) = PasteDesk::new();
        let t0 = Instant::now();
        desk.ask(&image(), t0);

        assert!(desk.waited(t0 + Duration::from_millis(10)) < PASTE_NOTICE_AFTER);
        assert!(
            desk.waited(t0 + PASTE_NOTICE_AFTER + Duration::from_millis(1)) >= PASTE_NOTICE_AFTER
        );
        assert!(
            desk.waited(t0 + PASTE_GIVE_UP_AFTER + Duration::from_millis(1)) > PASTE_GIVE_UP_AFTER
        );
    }
}

/// `\` right before the cursor + Enter: the `\` becomes a line break and
/// nothing is sent. `cursor` is a byte index, as everywhere in the input.
fn backslash_enter_to_newline(input: &mut String, cursor: &mut usize) -> bool {
    if *cursor == 0 || *cursor > input.len() || input.as_bytes()[*cursor - 1] != b'\\' {
        return false;
    }
    input.replace_range(*cursor - 1..*cursor, "\n");
    true
}

#[cfg(test)]
mod backslash_enter_tests {
    use super::backslash_enter_to_newline;

    #[test]
    fn a_trailing_backslash_becomes_a_line_break() {
        let mut input = String::from("hola\\");
        let mut cursor = input.len();
        assert!(backslash_enter_to_newline(&mut input, &mut cursor));
        assert_eq!(input, "hola\n");
        assert_eq!(cursor, 5);
    }

    #[test]
    fn a_backslash_in_the_middle_breaks_where_the_cursor_is() {
        let mut input = String::from("ab\\cd");
        let mut cursor = 3;
        assert!(backslash_enter_to_newline(&mut input, &mut cursor));
        assert_eq!(input, "ab\ncd");
    }

    #[test]
    fn without_a_backslash_enter_still_sends() {
        let mut input = String::from("E:\\fenix");
        let mut cursor = input.len();
        assert!(!backslash_enter_to_newline(&mut input, &mut cursor));
        let mut empty = String::new();
        let mut zero = 0;
        assert!(!backslash_enter_to_newline(&mut empty, &mut zero));
    }
}

/// Windows reports AltGr as CONTROL+ALT (sometimes with SHIFT). On a Spanish
/// layout `\ @ # [ ] { } | €` are typed that way, and the text-input arms only
/// accept plain or Shift-only characters, so they were silently dropped. A
/// non-alphanumeric character with CONTROL+ALT can only be a typed character,
/// never a chord, so it is turned into the plain key the terminal meant.
/// Letters and digits keep their modifiers (Ctrl+Alt+a stays a chord).
fn normalize_altgr(mut key: KeyEvent) -> KeyEvent {
    if let KeyCode::Char(c) = key.code {
        if key.modifiers.contains(KeyModifiers::CONTROL | KeyModifiers::ALT)
            && !c.is_ascii_alphanumeric()
        {
            key.modifiers
                .remove(KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SHIFT);
        }
    }
    key
}

fn is_recover_queue_shortcut(code: KeyCode, modifiers: KeyModifiers) -> bool {
    matches!(code, KeyCode::Char('t' | 'T'))
        && modifiers.contains(KeyModifiers::CONTROL)
        && modifiers.contains(KeyModifiers::SHIFT)
}

#[cfg(test)]
mod key_chord_tests {
    use super::*;

    #[test]
    fn recover_queue_shortcut_accepts_kitty_lowercase_and_uppercase_codes() {
        let modifiers = KeyModifiers::CONTROL | KeyModifiers::SHIFT;
        assert!(is_recover_queue_shortcut(KeyCode::Char('t'), modifiers));
        assert!(is_recover_queue_shortcut(KeyCode::Char('T'), modifiers));
    }

    #[test]
    fn recover_queue_shortcut_requires_both_modifiers() {
        assert!(!is_recover_queue_shortcut(
            KeyCode::Char('t'),
            KeyModifiers::CONTROL
        ));
        assert!(!is_recover_queue_shortcut(
            KeyCode::Char('T'),
            KeyModifiers::SHIFT
        ));
        assert!(!is_recover_queue_shortcut(
            KeyCode::Char('x'),
            KeyModifiers::CONTROL | KeyModifiers::SHIFT
        ));
    }
}

/// The one thing Alt+digit does: jump to that live sub-agent (P9). The old
/// «switch to session N» arm carried the identical guard and came later in the
/// same match, so no key could ever reach it. Keeping the decision here makes
/// the routing testable and leaves the chord a single meaning.
fn alt_digit_jump_index(
    code: KeyCode,
    modifiers: KeyModifiers,
    modal_open: bool,
) -> Option<usize> {
    if modal_open || !modifiers.contains(KeyModifiers::ALT) {
        return None;
    }
    match code {
        KeyCode::Char(c) if c.is_ascii_digit() => c.to_digit(10).map(|n| n as usize),
        _ => None,
    }
}

#[cfg(test)]
mod alt_digit_tests {
    use super::*;

    /// Alt+digit is the sub-agent jump (P9). The old «switch to session N» arm
    /// had this exact guard and sat later in the same match, so no key could
    /// ever reach it: it was dead code. This pins the only action the chord has.
    #[test]
    fn alt_digit_routes_to_the_subagent_jump() {
        assert_eq!(
            alt_digit_jump_index(KeyCode::Char('1'), KeyModifiers::ALT, false),
            Some(1)
        );
        assert_eq!(
            alt_digit_jump_index(KeyCode::Char('0'), KeyModifiers::ALT, false),
            Some(0)
        );
    }

    #[test]
    fn the_chord_is_ignored_with_a_modal_open_or_without_alt() {
        assert_eq!(
            alt_digit_jump_index(KeyCode::Char('1'), KeyModifiers::ALT, true),
            None
        );
        assert_eq!(
            alt_digit_jump_index(KeyCode::Char('1'), KeyModifiers::NONE, false),
            None
        );
        assert_eq!(
            alt_digit_jump_index(KeyCode::Char('a'), KeyModifiers::ALT, false),
            None
        );
    }
}

impl App {

/// The run loop's Enter arm for an open modal, as a method: the guards in
/// `command_modal_guards` drive this exact chain per modal. Returns true when
/// the key was consumed; false when nothing claimed it — the loop then drops
/// the key, and the text typed before the modal opened stays in its composer
/// (the «/new» sighting, 24-11).
pub(super) async fn handle_modal_enter(&mut self, key: crossterm::event::KeyEvent) -> bool {
        if self.handle_chatgpt_key(key) {
            return true;
        }
        if self.handle_task_models_key(key) {
            return true;
        }
        if self.confirm_remote_prompt() {
            return true;
        }
        if self.confirm_peer_held() {
            return true;
        }
        if let Some(AppModal::ImagePreview(ref path)) = self.modal.clone() {
            open_image_externally(path);
            return true;
        }
        if self.confirm_model_picker().await {
            return true;
        }
        if self.confirm_effort_picker() {
            return true;
        }
        if matches!(
            self.modal.as_ref(),
            Some(AppModal::ProviderCustom(_))
        ) {
            self.provider_custom_save();
            return true;
        }
        if self.confirm_provider_picker().await {
            return true;
        }
        // A title being typed ends here: Enter
        // saves it instead of opening the row.
        if let Some((kind, message)) =
            self.session_picker_confirm_rename()
        {
            self.raise_session_picker_toast(kind, message);
            return true;
        }
        if self.confirm_session_picker().await {
            return true;
        }
        if self.confirm_mcp_action_picker().await {
            return true;
        }
        if self.confirm_mcp_registry_picker().await {
            return true;
        }
        if self.confirm_theme_picker() {
            return true;
        }
        if self.confirm_rewind_picker() {
            return true;
        }
        if matches!(self.modal.as_ref(), Some(AppModal::Tools(_))) {
            let message = self.toggle_tools_switch();
            if !message.trim().is_empty() {
                self.push_system_message(message);
            }
            return true;
        }
        if matches!(self.modal.as_ref(), Some(AppModal::AgentDeleteConfirm { .. })) {
            self.agent_delete_confirm();
            return true;
        }
        if matches!(self.modal.as_ref(), Some(AppModal::AgentNew(_))) {
            // Enter takes what the selectors are showing when there is
            // something to take (a filter typed, or the arrows moved the
            // highlight); otherwise it saves, as it always did.
            if self.agent_new_commit_highlight() {
                return true;
            }
            self.agent_new_save();
            return true;
        }
        if matches!(self.modal.as_ref(), Some(AppModal::Sync(_))) {
            self.sync_modal_advance_or_confirm().await;
            return true;
        }
        if matches!(self.modal.as_ref(), Some(AppModal::AgentsList(_))) {
            // Enter on a selected profile opens the in-TUI editor
            // (V4) — same as pressing [e].
            self.open_agent_edit_from_list_selected();
            return true;
        }
        if let Some(AppModal::SwarmSpawnApproval(_)) = self.modal {
            self.approve_swarm_spawn_modal();
            return true;
        }
        false
    }
}

/// Draw one frame with the frame's own panics contained.
///
/// A panic while drawing used to end the session: the hook keeps its text off
/// the screen (lote 55, `panic_guard`) but the unwinding took the loop with it,
/// leaving the terminal mid-frame. A frame is droppable — the next one is drawn
/// from the same state — so the panic is caught, logged with the rest of them,
/// and the loop goes on to draw again. `None` means "this frame did not happen".
fn catching_a_broken_frame<T>(draw: impl FnOnce() -> T) -> Option<T> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(draw)).ok()
}

pub async fn run_app<B: Backend + std::io::Write>(
    terminal: &mut Terminal<B>,
    resume_session_id: Option<String>,
    // Whether the kitty keyboard enhancement protocol was actually pushed.
    // The input dump header records it: a key that never arrives as CSI-u is
    // usually explained by this being false.
    keyboard_enhancement_enabled: bool,
    // The doors `blazer --browser` and `--computer-use` asked for (lote 222):
    // the sessions this process starts open with them.
    startup_tools: blazer_core::tools::SessionTools,
) -> Result<Option<String>>
where
    B::Error: Send + Sync + 'static,
{
    // Before anything can panic: the terminal is the one place a panic's
    // message must never land. From here on a panic goes to `tui.log` and its
    // one line in the conversation (2026-12-03: a panic's message and backtrace
    // were printed over the TUI and left the screen shifted).
    panic_guard::install();

    // One-time, idempotent: move legacy ~/.blazer/memory/skills → ~/.blazer/skills.
    migrate_legacy_global_skills();

    // Which terminal this is decides what its chords can deliver and what
    // the TUI should say when one of them cannot arrive. Detected once, from
    // the environment, before any key is read.
    let terminal_profile = terminal::TerminalProfile::detect();
    tracing::info!(
        target: "blazer::keys",
        terminal = terminal_profile.family.label(),
        protocol = ?terminal_profile.keyboard_protocol(),
        multiplexer = ?terminal_profile.multiplexer,
        wsl = terminal_profile.wsl,
        ssh = terminal_profile.ssh,
        "terminal profile"
    );

    let mut app = App::new();
    app.terminal_profile = terminal_profile;
    // The box explains Ctrl+Enter only where that chord can arrive.
    app.keyboard_enhanced = keyboard_enhancement_enabled;
    // The doors the command line asked for (lote 222): applied to the session
    // that starts, remembered for the ones this process opens later.
    app.open_startup_tools(startup_tools);
    // The other Blazer windows of this computer see this one's sessions, and
    // this one sees theirs, until the window closes. A door that cannot be
    // opened costs that and nothing else.
    let _door = crate::host::peers_local_from_config(std::env::current_dir().ok().as_deref())
        .then(|| {
            crate::neighbours::Door::open(
                crate::neighbours::Places::of_this_user(),
                std::sync::Arc::clone(&app.session_peers),
                crate::neighbours::Shows::Everything,
            )
            .inspect_err(|error| {
                tracing::warn!("the other windows of this computer will not be seen: {error:#}")
            })
            .ok()
        })
        .flatten();
    let mut paste_burst = PasteBurst::default();
    // The clipboard reads this loop has asked for, the keys that arrived while
    // one was in flight, and the ones due back at the front of the queue (lote
    // 138). The read is a process on Linux: it used to freeze the frame, and an
    // Enter pressed meanwhile could only wait in the terminal's own buffer.
    let (mut paste_desk, mut paste_answers) = PasteDesk::new();
    let mut held_events: VecDeque<StampedEvent> = VecDeque::new();
    let mut give_back: Vec<StampedEvent> = Vec::new();

    // Resume a previous session if requested via --resume <id>
    if let Some(ref id) = resume_session_id {
        for sessions_dir in App::all_known_session_dirs() {
            if let Ok(entries) = blazer_core::load_session_index_in_dir(&sessions_dir) {
                if let Some(entry) = entries.into_iter().find(|e| &e.id == id) {
                    match app.load_session_from_picker_entry_in_dir(&entry, &sessions_dir) {
                        Ok(message) => app.push_system_message(message),
                        Err(error) => app.push_system_message(
                            i18n::t(
                                &app.lang,
                                "session-resume-failed",
                                &[("id", &id), ("error", &error)],
                            )
                            .to_string(),
                        ),
                    }
                    break;
                }
            }
        }
    }

    // One subscription for the whole local host. Hints are deliberately kept
    // outside individual Agent objects; a fresh per-turn Agent may disappear,
    // while the TUI remains responsible for every session it hosts.
    let mut mailbox_wakes = blazer_core::MailboxHub::shared().ok().map(|hub| {
        let subscription = hub.subscribe();
        app.attach_mailbox_hub(hub);
        subscription
    });

    let start_time = Instant::now();
    let mut last_draw_time = Instant::now();
    let mut last_attach_refresh = Instant::now();
    // `client.toml` edited by hand — this window's or another's: the theme and
    // the language follow the file without a restart. One `stat` a second, the
    // same pace as the attach refresh above and for the same reason.
    let mut last_settings_watch = Instant::now();
    let mut last_modal_was_image_preview = false;
    let mut last_terminal_title: Option<String> = None;
    // The clock the top bar is showing, and whether a countdown was running on
    // the previous tick: both are things that change on screen without anyone
    // touching the keyboard, so the loop asks them instead of drawing to see.
    let mut last_clock: Option<String> = None;
    let mut last_clock_check = Instant::now();
    let mut last_countdown_live = false;
    // Opt-in frame timings for reproducing transcript-length regressions.
    // Only aggregate timings are logged: no chat text, tool output or input.
    let trace_render = matches!(
        std::env::var("BLAZER_RENDER_TRACE").as_deref(),
        Ok("1" | "true")
    );
    let mut trace_window_started = Instant::now();
    if trace_render {
        // The aggregate alone said "71 ms" with nothing to attribute it to.
        // This says which section of the frame it went in.
        crate::tui::render::enable_section_timing();
    }
    // Opt-in raw input dump for the terminal bugs that cannot be diagnosed by
    // guessing. Opened once: with the variable unset this is `None` and no
    // per-event environment lookup happens.
    let mut input_trace = InputTrace::from_env(keyboard_enhancement_enabled);
    let mut trace_frame_ms: Vec<u64> = Vec::new();
    let mut trace_hover_frames = 0usize;
    // Why the frames of the window were drawn: how many iterations the loop
    // ran (`ticks`), how many frames each `FrameNeed` bought, and how many of
    // them were drawn with nothing asking for one — no input, no state change,
    // no hover, no staged turn. That last number is the whole question of this
    // task: a resting interface should be drawing the caret blink and nothing
    // else, and a resting interface with a long transcript should cost the same
    // as a resting interface with a short one.
    let mut trace_ticks = 0u64;
    let mut trace_needs = [0u64; 3];
    let mut trace_nothing_changed_frames = 0u64;
    // Persists across iterations: set by events/state changes, cleared after draw.
    let mut needs_redraw = true; // draw on first frame
                                 // Hover moved the highlight and nothing else did.
                                 //
                                 // Kept apart from `needs_redraw` because the two deserve different
                                 // urgency. A keystroke has to appear instantly. A hover highlight only has
                                 // to keep up with a hand, and it arrives once per terminal CELL the
                                 // pointer crosses — so sweeping the mouse over an 80-column window asked
                                 // for eighty full redraws as fast as the events landed. On Windows, where
                                 // ConPTY makes every redraw expensive (the reason this loop buffers a whole
                                 // frame into one write), that is the "always been slow" complaint.
    let mut hover_dirty = false;
    let (backend_refresh_tx, mut backend_refresh_rx) = tokio::sync::mpsc::unbounded_channel::<
        std::result::Result<ServerBackendStateView, String>,
    >();
    app.backend_refresh_tx = Some(backend_refresh_tx);

    let mut reader = EventPump::new(crossterm::event::EventStream::new());

    let mut session_events_rx: tokio::sync::mpsc::UnboundedReceiver<(
        String,
        blazer_core::protocol::AgentMessage,
    )> = std::mem::replace(
        &mut app.session_events_rx,
        tokio::sync::mpsc::unbounded_channel().1,
    );
    let mut supershell_event_rx = std::mem::replace(
        &mut app.supershell_event_rx,
        blazer_core::tools::global_shell_registry().subscribe(),
    );
    // The dictation's own channel (lote 143): a phrase closed, a level, the
    // reason it stopped. Its own arm, so a keystroke is never waiting behind a
    // millisecond of audio.
    let mut dictation_events_rx = std::mem::replace(
        &mut app.dictation_events_rx,
        tokio::sync::mpsc::unbounded_channel().1,
    );

    #[cfg(windows)]
    let mut last_windows_raw_check = Instant::now();
    let mut last_backend_retry = Instant::now();
    let mut last_slot_queue_refresh = Instant::now();
    // The server's pieces, on the clock its own probe runs on (07-12, step 2).
    let mut last_pieces_refresh = Instant::now();
    // When the server's notices switch was last read (decision 6.4).
    let mut last_notify_settings_refresh = Instant::now() - Duration::from_secs(3600);

    loop {
        if trace_render {
            trace_ticks += 1;
        }
        // The keys held behind a paste go back in front of the queue, in their
        // own order, now that the paste has landed: the order the person typed
        // is the order the composer gets (lote 138).
        if !give_back.is_empty() {
            reader.requeue_front(give_back.drain(..));
        }
        // A paste that arrived as keys lands here, one piece, once the short
        // pause after its last key says it is over (`paste_burst`, lote 159).
        // Before the frame below, so the text appears complete instead of being
        // painted one letter at a time. Never while keys are still queued: the
        // rest of that same paste would then land as a second one.
        if !reader.has_queued() && app.flush_burst_if_due(&mut paste_burst, Instant::now()) {
            needs_redraw = true;
        }
        // The dictation belongs to the session that opened it (lote 185): with
        // another one in front the microphone stops, before the next phrase
        // lands in a box the person is not reading.
        if app.stop_dictation_if_the_session_changed() {
            needs_redraw = true;
        }
        // A screen that covers the conversation stops it too (decision of
        // 13-12, tanda A9): the same rule as another session in front, and it
        // is read here rather than at every place a modal opens, so the click
        // and the remote paths are covered with the rest.
        if app.stop_dictation_if_a_big_modal_is_open() {
            needs_redraw = true;
        }
        if paste_desk.in_flight() {
            let now = Instant::now();
            // Past 300 ms silence reads as a key that did nothing.
            if app.announce_slow_paste(now) {
                needs_redraw = true;
            }
            // A selection whose owner never answers must not swallow the
            // keyboard for ever: stop waiting, say so, and let the keys through.
            if paste_desk.waited(now) >= paste::PASTE_GIVE_UP_AFTER {
                paste_desk.give_up();
                app.paste_gave_up();
                // The Enter that was waiting behind the read sends nothing (see
                // `survives_a_lost_paste`): what the person wrote stays in the
                // box instead of leaving without the paste it was typed for.
                give_back.extend(
                    held_events
                        .drain(..)
                        .filter(|held| survives_a_lost_paste(&held.event)),
                );
                needs_redraw = true;
            }
        }
        // Windows: ENABLE_PROCESSED_INPUT is a console-global flag, not per-process.
        // Spawning children (llama.cpp/SuperShell, bash, git, clipboard helpers) can
        // re-set it, which makes Ctrl+C revert to a CTRL_C_EVENT signal instead of
        // reaching our key handler. crossterm clears it in enable_raw_mode(), so we
        // just re-assert raw mode whenever it gets flipped back. Cheap (one
        // GetConsoleMode per tick) and a no-op on other platforms.
        #[cfg(windows)]
        {
            if last_windows_raw_check.elapsed() >= WINDOWS_RAW_MODE_CHECK_INTERVAL {
                last_windows_raw_check = Instant::now();
                if !crossterm::terminal::is_raw_mode_enabled().unwrap_or(true) {
                    let _ = crossterm::terminal::enable_raw_mode();
                }
            }
        }

        // Remote control: offers the sessions `/remote all` covers, reports
        // what each one is doing, and applies the orders that arrived from the
        // web. Nothing to do — a couple of hash lookups — while it is off.
        if app.remote_all || app.remote.is_offered_any() {
            app.remote_pump().await;
        }

        // Other sessions: it registers the sessions of this window and starts
        // the turn of one that another agent woke.
        app.peer_wake_pump().await;

        // The Fenix Deck: it keeps the publisher connected when the switch is
        // on, applies what the Deck asked, and announces what changed. Off, it
        // is three comparisons.
        app.deck_pump();

        let is_currently_image_preview = matches!(app.modal, Some(AppModal::ImagePreview(_)));
        if !is_currently_image_preview && last_modal_was_image_preview {
            let mut stdout = std::io::stdout();
            let _ =
                <std::io::Stdout as std::io::Write>::write_all(&mut stdout, b"\x1b_Ga=d,d=a\x1b\\");
            let _ = <std::io::Stdout as std::io::Write>::flush(&mut stdout);
            last_modal_was_image_preview = false;
            needs_redraw = true;
        }
        if is_currently_image_preview {
            last_modal_was_image_preview = true;
        }

        // These two screens show answers that arrive on their own (fal's price
        // list, the servers' ledgers, account balances). Nothing else wakes the
        // loop for them, so without this the figure appears only after a key.
        if matches!(
            app.modal.as_ref(),
            Some(AppModal::GenerationApproval(_)) | Some(AppModal::Cost(_))
        ) {
            needs_redraw = true;
        }

        // Clear expired exit prompt
        if app.exit_prompt_until.map_or(false, |t| Instant::now() >= t) {
            app.exit_prompt_until = None;
            needs_redraw = true;
        }

        if !app.startup_complete {
            needs_redraw = true; // animation always needs to render
                                 // Wait until animation is fully done AND a minimum time has elapsed.
                                 // Hard cap at 3 s so slow machines don't get stuck.
            let elapsed = start_time.elapsed();
            // On the clock, like every other effect. As a run-loop count this
            // read "50 frames at ~50 ms" in its comment and was nothing of the
            // sort — it advanced with events, so a splash that happened to
            // catch some mouse movement reached "done" early. The 1500 ms
            // floor below hid it, which is why it was never noticed.
            let anim_done = app.anim_frame() >= SPLASH_DONE_FRAME;
            if elapsed > Duration::from_millis(3000)
                || (elapsed > Duration::from_millis(1500) && anim_done)
            {
                app.startup_complete = true;
                if app.active_session().map_or(true, |s| s.messages.is_empty()) {
                    app.add_welcome_message();
                } else {
                    app.status = match app.resolved_connection_mode_snapshot().as_str() {
                        "server" => match app.refresh_server_backend_state() {
                            Ok(_) => {
                                app.refresh_sync_folders().await;
                                // Where this folder works, for the Proyecto tab
                                // of the linked project (DA6). Not worth a
                                // message at start-up: a server that is up but
                                // refuses only costs the list.
                                if let Err(error) = app.announce_folder_link().await {
                                    tracing::debug!(%error, "could not announce the linked folder");
                                }
                                app.refresh_shared_memory_index().await;
                                // The linked project's instructions, in the
                                // prompt the way the web's chats carry them.
                                app.refresh_project_instructions().await;
                                AppStatus::Ready
                            }
                            Err(error) => AppStatus::Error(
                                i18n::t(&app.lang, "server-connect-failed", &[("error", &error)])
                                    .to_string(),
                            ),
                        },
                        "offline" => AppStatus::Ready,
                        _ => {
                            if app.llm_from_env_snapshot().is_ok() {
                                AppStatus::Ready
                            } else {
                                AppStatus::Error(
                                    i18n::t_simple(&app.lang, "create-config-hint").to_string(),
                                )
                            }
                        }
                    };
                }
            } else {
                app.startup_frame = (elapsed.as_millis() / 100) as usize;
            }
        }

        if let Some(subscription) = mailbox_wakes.as_mut() {
            while let Some(signal) = subscription.try_next() {
                let closed = matches!(signal, blazer_core::WakeSignal::Closed);
                app.handle_mailbox_signal(signal);
                if closed {
                    break;
                }
            }
        }

        if app.drain_local_mcp_events() {
            needs_redraw = true;
        }
        // A connector of the server's that asked for a sign-in: the line above
        // the input says so and names the web.
        if app.drain_server_mcp_sign_ins() {
            needs_redraw = true;
        }

        // Drain unified session events channel (all running agents)
        {
            if app.drain_session_agent_messages(&mut session_events_rx) {
                needs_redraw = true;
            }
            // Here, between frames, and never inside a draw: in kitty a
            // notice is an escape sequence written to this same terminal.
            // First take back what stopped being true (an answered ask, a
            // turn that went on, this session back in front), then show what
            // was queued.
            app.sync_desktop_notices();
        }

        // Process approval option clicked via mouse
        if app.pending_approval_click.is_some() || app.pending_modal_click.is_some() {
            needs_redraw = true;
        }
        if let Some(opt) = app.pending_approval_click.take() {
            app.approval_selected = opt;
            // The click answers the card it was aimed at: an `env_request`
            // card grants a variable, never "the tool for the session"
            // (lote 223).
            let clicked_env_request = app
                .active_session()
                .and_then(|s| s.pending_approvals.first())
                .map(|a| a.tool_name == "env_request")
                .unwrap_or(false);
            match opt {
                0 if clicked_env_request => {
                    app.approve_env_request(false);
                }
                1 if clicked_env_request => {
                    app.approve_env_request(true);
                }
                0 => {
                    app.approve_pending_tool();
                }
                1 => {
                    if let Some(s) = app.active_session() {
                        if let Some(a) = s.pending_approvals.first() {
                            let tool_name = a.tool_name.clone();
                            if let Some(sess) = app.active_session_mut() {
                                sess.session_approved.insert(tool_name);
                            }
                        }
                    }
                    app.approve_pending_tool();
                }
                _ => {
                    app.deny_input = Some(String::new());
                    app.deny_input_cursor = 0;
                }
            }
        }

        app.answer_pending_modal_click().await;

        app.process_next_targeted_wake().await;
        let queue_len_before = app.command_queue().len();
        app.process_next_queued_command().await;
        if app.command_queue().len() != queue_len_before {
            needs_redraw = true;
        }
        if app.poll_recap_inbox() {
            needs_redraw = true;
        }
        if app.poll_mention_inbox() {
            needs_redraw = true;
        }
        // A server-only attachment brought down for a Ctrl+click: what failed
        // on the way is said in the footer (lote 152).
        if app.poll_open_failures() {
            needs_redraw = true;
        }
        // `/review` writes into a session's chat from its own task, the same
        // way: the loop only ever picks the answer up.
        if app.poll_review_inbox() {
            needs_redraw = true;
        }
        if app.poll_remote_take_inbox() {
            needs_redraw = true;
        }
        // A rejected message from another machine told its sender; the answer
        // the server gave lands here.
        if app.poll_peer_reply_inbox() {
            needs_redraw = true;
        }
        // `/take` between two windows of this machine (D2): the request this
        // window left and the one it has to answer are both in the session
        // folder, so one cheap poll per frame keeps them in step.
        if app.tick_local_take() {
            needs_redraw = true;
        }
        if app.poll_probe_inbox() {
            needs_redraw = true;
        }
        // In server mode, the watch that says whether the server is still
        // there: it cuts the turn the deploy killed and asks the restarted
        // server again for what it keeps in memory.
        if app.poll_server_link() {
            needs_redraw = true;
        }
        if app.poll_models_inbox() {
            needs_redraw = true;
        }
        if app.poll_selector_inbox() {
            needs_redraw = true;
        }
        // Answers to questions a turn asked the server off the drawing thread:
        // the tool mode of a provider a child agent may be pinned to, and who
        // is queued for a llama-server slot.
        if app.poll_server_tool_modes() {
            needs_redraw = true;
        }
        // The server's pieces: what the last read answered, and a fresh read
        // every fifteen seconds while this client is on a server. `/status`
        // prints them; direct mode asks nobody and keeps none.
        if app.poll_server_pieces() {
            needs_redraw = true;
        }
        if last_pieces_refresh.elapsed() >= crate::tui::server_pieces::REFRESH_EVERY {
            last_pieces_refresh = Instant::now();
            app.warm_server_pieces();
        }
        if app.poll_server_slot_queue() {
            needs_redraw = true;
        }
        // The notices' switch lives on the server in server mode (decision 6.4):
        // read once every so often so a change made from the web reaches this
        // window without a restart.
        if app.poll_server_notify_settings() {
            needs_redraw = true;
        }
        if app.resolved_connection_mode_snapshot() == "server"
            && last_notify_settings_refresh.elapsed() >= Duration::from_secs(60)
        {
            last_notify_settings_refresh = Instant::now();
            app.refresh_server_notify_settings();
        }
        // A panic anywhere in the process, said once and quietly: the details
        // are in `tui.log`, not in the middle of the frame.
        if app.surface_panics() {
            needs_redraw = true;
        }
        if app.tick_price_refresh() {
            needs_redraw = true;
        }
        // The header's own clock (lote 135e): `[ui.bar]` and, when it asks for
        // it, the branch of the folder. Every two seconds and off the frame —
        // the read itself happens in a task; this only decides when.
        if app.tick_bar_task() {
            needs_redraw = true;
        }
        // `blazer attach`: the headless agent writes the session file from
        // another process. Re-reading it once a second is what makes an
        // attached window show what the agent is doing without inventing a
        // second event channel.
        if app.attached_agent.is_some()
            && last_attach_refresh.elapsed() >= Duration::from_secs(1)
        {
            last_attach_refresh = Instant::now();
            if app.refresh_attached_session() {
                needs_redraw = true;
            }
        }
        // The file a person edits by hand: a theme or a language saved into
        // `client.toml` reaches the screen on this tick, not on the next run.
        // Once a second, like the attach refresh above; the tick itself is one
        // `stat` and a comparison when nothing was saved.
        if last_settings_watch.elapsed() >= Duration::from_secs(1) {
            last_settings_watch = Instant::now();
            // What `set_config` wrote (lote 135c) is said first: the theme and
            // the language are the watch's own news, and saying them twice is
            // one line too many.
            if app.tick_config_applied() {
                needs_redraw = true;
            }
            if app.tick_settings_watch() {
                needs_redraw = true;
            }
            // The dictation's key and its warm process: the file says which
            // key today, and the `speech worker` of a dictation that ended a
            // while ago gives back its 500 MB of model.
            app.tick_dictation(Instant::now());
        }

        // While a turn runs in server mode, ask who is queued for a
        // llama-server slot: a queued turn is NOT working, and the footer says
        // so instead of the typing dots. Only while a turn runs, and never for
        // a provider with no slots (the answer is then an empty list).
        if matches!(app.status, AppStatus::Generating)
            && app.resolved_connection_mode_snapshot() == "server"
            && last_slot_queue_refresh.elapsed() >= Duration::from_secs(3)
        {
            last_slot_queue_refresh = Instant::now();
            app.refresh_server_slot_queue();
        }

        // Periodically retry backend state when disconnected (fixes 16k default context).
        if app.server_backend_state.is_none()
            && matches!(app.status, AppStatus::Ready | AppStatus::Error(_))
            && last_backend_retry.elapsed() >= Duration::from_secs(5)
            && app.resolved_connection_mode_snapshot() == "server"
        {
            last_backend_retry = Instant::now();
            if let Ok(state) = app.refresh_server_backend_state() {
                app.push_system_message(
                    i18n::t(
                        &app.lang,
                        "connected-to-server",
                        &[
                            ("provider", &state.active_provider_label),
                            ("model", &state.active_model.as_deref().unwrap_or("—")),
                        ],
                    )
                    .to_string(),
                );
                needs_redraw = true;
            }
        }

        // Animations (tool pulse, shimmer, smooth scroll, easter eggs) are
        // time-based: while any source is active we redraw at ~25 fps; with
        // nothing animated we keep the power-saving idle pacing below.
        app.tick_smooth_scroll();
        // A queued generation card shows when its session is in front and no
        // other window is open; one that was covered or closed without an
        // answer comes back as it was left.
        if app.pump_generation_queue() {
            needs_redraw = true;
        }
        // The prompt that appeared while somebody was typing must not keep an
        // invisible wait for a key that is never coming: the same frame tick
        // that notices it also releases it once the hands have been still for
        // PROMPT_QUIET. Cheap — one clock read and a comparison per frame, and
        // only while a prompt is actually pending.
        let prompt_id = app.pending_prompt_id();
        let was_armed = app.prompt_guard.takes_key();
        app.prompt_guard.observe(prompt_id.as_deref(), Instant::now());
        if app.prompt_guard.takes_key() != was_armed {
            needs_redraw = true;
        }
        if app.tick_selection_autoscroll() {
            needs_redraw = true;
        }
        if app.tick_scrollbar_arrow_repeat() {
            needs_redraw = true;
        }
        let frame_need = app.animation_need();

        // Arriving text is an `Animation` need (`App::text_arriving`); nothing
        // else earns a faster pace. Whether a `streaming_response` object
        // exists is deliberately NOT asked: it outlives the stream it
        // describes, and pacing by its presence is what held the interface at
        // ten frames a second after a long result with nothing arriving.
        //
        // The top bar spells out the clock. It changes once a minute, so ask the
        // clock instead of redrawing once a second to see whether it did. Twice
        // a second is enough to notice the minute: formatting it on every tick
        // would cost an allocation per event on a fast stream.
        if last_clock_check.elapsed() >= Duration::from_millis(500) {
            last_clock_check = Instant::now();
            let clock_now = chrono::Local::now().format("%H:%M").to_string();
            if last_clock.as_deref() != Some(clock_now.as_str()) {
                last_clock = Some(clock_now);
                needs_redraw = true;
            }
        }
        // A countdown on screen ("waiting for the provider: N s", the two-key
        // exit prompt) keeps the waiting budget while it runs — see
        // `App::countdown_until` — and its last frame has to be drawn when it
        // expires, or the number would stay on screen. The transition is the
        // signal.
        let countdown_live = app.countdown_is_live();
        if countdown_live != last_countdown_live {
            last_countdown_live = countdown_live;
            needs_redraw = true;
        }
        // Cursor blink: toggle phase on a ~530ms wall-clock cadence (independent of
        // redraw rate). Force a redraw on each phase flip so the input cursor
        // actually blinks instead of sitting as a static block: this is the only
        // thing a resting interface has to draw.
        let blink_on = (start_time.elapsed().as_millis() / 530) % 2 == 0;
        if blink_on != app.cursor_blink_on {
            app.cursor_blink_on = blink_on;
            needs_redraw = true;
        }
        // A staged turn forces its frame: the message is already in the
        // transcript and the build below waits for it to be on screen, so
        // skipping this draw would be skipping the paint the split exists for
        // (and, with nothing else marking the app dirty, would strand it).
        let staged_turn = app.has_pending_turn();
        let should_draw = staged_turn
            || should_draw_now(
                frame_need,
                needs_redraw,
                hover_dirty,
                last_draw_time.elapsed(),
            );
        if should_draw {
            let trace_started = trace_render.then(Instant::now);
            let was_hover_frame = hover_dirty && !needs_redraw;
            app.update_context_caches();
            // Ctrl+L — throw away what we believe is on screen and write every
            // cell again. ratatui only sends the cells that CHANGED since the
            // last frame, which is correct right up until the terminal and
            // ratatui disagree about how wide a glyph is: the row desyncs, and
            // every cell the diff considers unchanged is never rewritten, so
            // the stray characters sit there for good (reported live
            // 2026-09-14: single letters floating in empty space).
            // `Terminal::clear` marks the whole screen dirty, which resyncs
            // it whatever caused the drift.
            if app.take_full_repaint_request() {
                terminal.clear()?;
            }
            render::timed(render::SECTION_TERMINAL_DRAW, || {
                // Synchronized update (DECSET 2026): the terminal holds the frame
                // and paints it in one go, instead of showing it line by line
                // under load (VS Code). Terminals that ignore it just skip it.
                // End is sent even when the draw fails, so the terminal never
                // stays frozen waiting for it.
                let _ = crossterm::queue!(
                    terminal.backend_mut(),
                    crossterm::terminal::BeginSynchronizedUpdate
                );
                // The frame is the only part of the loop a panic may eat:
                // the End below still goes out, so the terminal is not left
                // waiting, and the next frame draws from the same state.
                let drawn =
                    catching_a_broken_frame(|| terminal.draw(|f| render::ui(f, &mut app)).map(|_| ()))
                        .unwrap_or(Ok(()));
                let _ = crossterm::execute!(
                    terminal.backend_mut(),
                    crossterm::terminal::EndSynchronizedUpdate
                );
                drawn
            })?;
            let terminal_title =
                render::timed(render::SECTION_TERMINAL_TITLE, || app.terminal_title());
            if last_terminal_title.as_deref() != Some(terminal_title.as_str()) {
                let _ = crate::tui::platform::set_terminal_title(&terminal_title);
                last_terminal_title = Some(terminal_title);
            }
            if let Some(started) = trace_started {
                trace_frame_ms.push(started.elapsed().as_millis() as u64);
                trace_hover_frames += usize::from(was_hover_frame);
                trace_needs[match frame_need {
                    animation::FrameNeed::Animation => 0,
                    animation::FrameNeed::Waiting => 1,
                    animation::FrameNeed::Idle => 2,
                }] += 1;
                if !needs_redraw && !hover_dirty && !staged_turn {
                    trace_nothing_changed_frames += 1;
                }
                if trace_window_started.elapsed() >= Duration::from_secs(5) {
                    trace_frame_ms.sort_unstable();
                    let count = trace_frame_ms.len();
                    let p50 = trace_frame_ms[(count - 1) / 2];
                    let p95 = trace_frame_ms[(count - 1) * 95 / 100];
                    let max = trace_frame_ms[count - 1];
                    let messages = app.active_session().map_or(0, |s| s.messages.len());
                    let transcript_chars: usize = app.active_session().map_or(0, |s| {
                        s.messages
                            .iter()
                            .map(|m| m.content.len() + m.thinking.as_deref().map_or(0, str::len))
                            .sum()
                    });
                    let sections = crate::tui::render::section_timings();
                    let [chat_hits, chat_misses, chat_uncacheable, line_hits, line_builds] =
                        crate::tui::render::take_chat_cache_counts();
                    tracing::info!(
                        target: "blazer::render",
                        chat_hits,
                        chat_misses,
                        chat_uncacheable,
                        line_hits,
                        line_builds,
                        ticks = trace_ticks,
                        anim_frames = trace_needs[0],
                        waiting_frames = trace_needs[1],
                        idle_frames = trace_needs[2],
                        nothing_changed_frames = trace_nothing_changed_frames,
                        text_arriving = app.text_arriving(),
                        transcript_chars,
                        frames = count,
                        hover_frames = trace_hover_frames,
                        messages,
                        p50_ms = p50,
                        p95_ms = p95,
                        max_ms = max,
                        sections = ?sections,
                        "frame timings over five seconds"
                    );
                    trace_frame_ms.clear();
                    trace_hover_frames = 0;
                    trace_ticks = 0;
                    trace_needs = [0u64; 3];
                    trace_nothing_changed_frames = 0;
                    trace_window_started = Instant::now();
                }
            }
            last_draw_time = Instant::now();
            needs_redraw = false;
            hover_dirty = false;
        }

        // A submit stages its turn and returns, so the frame just painted
        // carries the person's message. Only now is the agent built — the
        // expensive half that used to keep that message off the screen.
        while app.has_pending_turn() {
            app.start_pending_turn().await;
            // The build is on a worker thread now: the loop keeps running (and
            // drawing) until the agent lands.
            needs_redraw = true;
        }
        // A build that has landed starts its turn here, never inside the frame
        // the person is waiting on. Until then this is a flag check.
        if app.has_pending_build() {
            app.finish_pending_build().await;
            needs_redraw = true;
        }

        if app.pending_selection_copy {
            // P12d — copy the FULL content-space range (including lines
            // scrolled off the viewport); fall back to the visible-buffer
            // extraction if the transcript rebuild isn't possible.
            let text = crate::tui::render::chat::selected_transcript_text(&app)
                .filter(|t| !t.trim().is_empty())
                .unwrap_or_else(|| app.selection_text.clone());
            if !text.trim().is_empty() {
                let _ = try_copy_to_clipboard(&text);
            }
            app.pending_selection_copy = false;
        }

        // Poll SuperShell events — auto-wake agent when its own shell is
        // blocking and it is idle. The notice is routed to the session that
        // owns the shell (a sub-agent's shell is not the coordinator's to
        // answer) and the wake-up carries no user message: it already reads
        // as "You" in the transcript otherwise (15-11).
        loop {
            match supershell_event_rx.try_recv() {
                Ok(event) => {
                    needs_redraw = true;
                    if app.note_supershell_event(&event, event.owner()) {
                        app.handle_submit_kind(SubmitKind::RuntimeNote).await;
                    }
                }
                Err(tokio::sync::broadcast::error::TryRecvError::Empty) => break,
                Err(tokio::sync::broadcast::error::TryRecvError::Lagged(n)) => {
                    app.push_system_message(
                        i18n::t(&app.lang, "supershell-dropped", &[("count", &n)]).to_string(),
                    );
                    break;
                }
                Err(tokio::sync::broadcast::error::TryRecvError::Closed) => break,
            }
        }

        let mut timeout_duration = if !app.startup_complete {
            Duration::from_millis(100)
        } else {
            match frame_need {
                animation::FrameNeed::Animation => Duration::from_millis(animation::ANIM_FRAME_MS),
                animation::FrameNeed::Waiting => {
                    Duration::from_millis(animation::WAITING_FRAME_MS)
                }
                animation::FrameNeed::Idle => Duration::from_millis(250),
            }
        };
        if needs_redraw
            && matches!(
                frame_need,
                animation::FrameNeed::Idle | animation::FrameNeed::Waiting
            )
        {
            timeout_duration =
                timeout_duration.min(INPUT_REDRAW_MIN.saturating_sub(last_draw_time.elapsed()));
        }
        // A turn waiting on its agent: look again soon, so the turn starts
        // within a frame or two of the build landing instead of after the idle
        // second.
        if app.has_pending_build() {
            timeout_duration = timeout_duration.min(Duration::from_millis(25));
        }
        // A paste being read needs a frame near its 300 ms bar, or the notice
        // would arrive when the paste already has (lote 138).
        if paste_desk.in_flight() {
            timeout_duration = timeout_duration.min(Duration::from_millis(50));
        }
        // A burst waiting for its last key must not wait for the resting pace:
        // its own pause decides when it lands (lote 159).
        if let Some(deadline) = paste_burst.flush_deadline() {
            timeout_duration = timeout_duration.min(
                deadline.saturating_duration_since(Instant::now()) + Duration::from_millis(1),
            );
        }
        if hover_dirty && frame_need == animation::FrameNeed::Idle {
            timeout_duration = timeout_duration.min(
                Duration::from_millis(animation::ANIM_FRAME_MS)
                    .saturating_sub(last_draw_time.elapsed()),
            );
        }
        #[cfg(windows)]
        {
            timeout_duration = timeout_duration.min(
                WINDOWS_RAW_MODE_CHECK_INTERVAL.saturating_sub(last_windows_raw_check.elapsed()),
            );
        }

        tokio::select! {
                    res = backend_refresh_rx.recv() => {
                        if let Some(result) = res {
                            app.refreshing_backend = false;
                            match result {
                                Ok(state) => {
                                    let provider_changed = app.server_backend_state.as_ref()
                                        .map_or(true, |s| s.active_provider_id != state.active_provider_id || s.active_model != state.active_model);
                                    if provider_changed {
                                        app.push_system_message(i18n::t(&app.lang, "connected-to-server", &[
                                            ("provider", &state.active_provider_label),
                                            ("model", &state.active_model.as_deref().unwrap_or("—")),
                                        ]).to_string());
                                    }
                                    app.update_server_backend_cache(state.clone());
                                    let _ = app.remember_server_backend_selection(
                                        &state.active_provider_id,
                                        state.active_model.as_deref(),
                                    );
                                    if matches!(app.status, AppStatus::Connecting | AppStatus::Starting | AppStatus::Error(_)) {
                                        app.status = AppStatus::Ready;
                                    }
                                    needs_redraw = true;
                                }
                                Err(error) => {
                                    if app.server_backend_state.is_none() {
                                        let display = i18n::t(
                                            &app.lang,
                                            "server-connect-failed",
                                            &[("error", &error)],
                                        )
                                        .to_string();
                                        let is_new = !matches!(
                                            &app.status,
                                            AppStatus::Error(current) if current == &display
                                        );
                                        if is_new {
                                            app.toasts.push(
                                                crate::tui::toast::ToastKind::Error,
                                                i18n::t_simple(&app.lang, "server-toast-title")
                                                    .to_string(),
                                                error.clone(),
                                            );
                                        }
                                        app.status = AppStatus::Error(display);
                                        needs_redraw = true;
                                    }
                                }
                            }
                        }
                    }
                    event = dictation_events_rx.recv() => {
                        if let Some(event) = event {
                            app.dictation_event(event);
                            needs_redraw = true;
                        }
                    }
                    res = session_events_rx.recv() => {
                        if let Some((session_id, msg)) = res {
                            // The remote side gets each finished step, and the
                            // whole reply when the turn ends — never the drip.
                            app.note_session_agent_message(&session_id, msg);
                            needs_redraw = true;
                        }
                    }
                    res = supershell_event_rx.recv() => {
                        if let Ok(event) = res {
                            needs_redraw = true;
                            if app.note_supershell_event(&event, event.owner()) {
                                app.handle_submit_kind(SubmitKind::RuntimeNote).await;
                            }
                        }
                    }
                    answer = paste_answers.recv(), if paste_desk.in_flight() => {
                        if let Some((id, read)) = answer {
                            if let Some(action) = paste_desk.land(id) {
                                // The paste lands here, before every key that
                                // queued behind it: that is the whole rule of
                                // lote 138.
                                app.paste_landed();
                                let mut clipboard = read;
                                app.apply_input_action(action, &mut clipboard);
                                give_back.extend(held_events.drain(..));
                                needs_redraw = true;
                                let now = Instant::now();
                                if paste_desk.start_next(now) {
                                    app.paste_started(now);
                                }
                            }
                            // An answer with another id is one the loop gave up
                            // on: the person has already been told it failed.
                        }
                    }
                    maybe_evt = reader.next() => {
                        if let Some(stamped) = maybe_evt {
                            // A clipboard read is in flight: keys and pastes
                            // wait behind it, in their own order, exactly as
                            // they waited when the read blocked the loop (lote
                            // 138). Nothing is dropped — they come back at the
                            // front of the queue the moment the paste lands.
                            if paste_desk.in_flight()
                                && matches!(&stamped.event, Event::Key(_) | Event::Paste(_))
                            {
                                held_events.push_back(stamped);
                                continue;
                            }
                            let arrived_at = stamped.arrived_at;
                            let evt = stamped.event;
                            // Before normalize_altgr/paste_burst: the point of
                            // the dump is what the terminal sent, not what we
                            // made of it.
                            if let Some(trace) = input_trace.as_mut() {
                                trace.record(&evt);
                            }
                            // Hover has its own 25 fps budget. Marking every
                            // MouseMoved as an urgent redraw bypassed that
                            // budget, making long transcripts progressively
                            // slower under a moving pointer.
                            if !matches!(&evt, Event::Mouse(mouse) if mouse.kind == MouseEventKind::Moved) {
                                needs_redraw = true;
                            }
                            match evt {
                        Event::Key(key) if key.kind == KeyEventKind::Release => {
                            match key.code {
                                KeyCode::Up => app.last_arrow_up = None,
                                KeyCode::Down => app.last_arrow_down = None,
                                _ => {}
                            }
                        }
                        // A modifier going down on its own does nothing: it
                        // must not clear the selection before Ctrl+C lands.
                        Event::Key(key) if is_modifier_only(&key) => {}
                        Event::Key(key)
                            if key.kind == KeyEventKind::Press
                                || (key.kind == KeyEventKind::Repeat && repeat_keeps_acting(&key)) =>
                        {
                            // What the terminal actually sent, before any arm
                            // of the match below decides to swallow it.
                            //
                            // Reported live: AltGr+"+" gives "]" everywhere on
                            // this layout and something else inside the TUI.
                            // The text-input arm only accepts NONE|SHIFT, and
                            // AltGr commonly arrives as CONTROL+ALT — but that
                            // explains a LOST character, not a different one,
                            // so the raw event is the missing evidence. Its own
                            // target: one line per keystroke is noise unless
                            // you are hunting exactly this.
                            //   RUST_LOG=blazer::keys=debug blazer
                            tracing::debug!(
                                target: "blazer::keys",
                                code = ?key.code,
                                modifiers = ?key.modifiers,
                                state = ?key.state,
                                "key pressed"
                            );
                            // From here on every arm sees the key as the user meant
                            // it: AltGr punctuation is a plain character.
                            let key = normalize_altgr(key);
                            // A paste that arrived as keystrokes (no bracketed
                            // paste, e.g. Windows) is held back and lands through
                            // the paste door as one piece, so it inherits what a
                            // paste already does — a dropped video becomes
                            // `[Video 1]` instead of a path — and is never shown
                            // being typed. Judged by when the key was read, never
                            // by the clock of this iteration: under load the loop
                            // lags the terminal (`paste_burst`, lote 159).
                            let Some(key) = app.apply_burst_key(&mut paste_burst, key, arrived_at)
                            else {
                                continue;
                            };
                            // One door before any modal: what the terminal
                            // sent becomes a Blazer action. Paste and newline
                            // are applied here and never reach a modal; the
                            // rest is a canonical key the dispatcher below
                            // already knows.
                            let action = keymap::translate_key(key);
                            let Some(key) = action.as_key() else {
                                // A paste that has to read the clipboard has
                                // that read done on a worker (lote 138): the
                                // answer comes back through this very door, so
                                // where a paste lands did not change.
                                if paste_desk.ask(&action, Instant::now()) {
                                    if !app.paste_in_flight() {
                                        app.paste_started(Instant::now());
                                    }
                                    continue;
                                }
                                let mut clipboard = paste::SystemClipboard;
                                app.apply_input_action(action, &mut clipboard);
                                continue;
                            };
                            // The prompt may have appeared since the last
                            // frame, and its birth decision depends on when
                            // the previous key was — so look at it BEFORE
                            // this key becomes the last one. A prompt that
                            // shows up 3 s into silence is live for this
                            // very key; one that interrupts typing is not.
                            app.note_key_for_prompt_guard(Instant::now());
                            // The keyboard is steering now: the pointer resting over a
                            // list no longer decides the highlight.
                            app.modal_pointer = false;
                            // The generation card owns every key while it is open:
                            // a key let through would type into the chat behind it.
                            if matches!(app.modal.as_ref(), Some(AppModal::GenerationApproval(_)))
                                && app.handle_generation_approval_key(key)
                            {
                                continue;
                            }
                            // The key field too: what is typed there is a secret and
                            // must not reach the chat box or its history.
                            if matches!(app.modal.as_ref(), Some(AppModal::KeyEntry(_)))
                                && app.handle_key_entry_key(key)
                            {
                                continue;
                            }
                            // The cost screen likewise: its letters (e, r, q, 1-6)
                            // are commands, not text for the chat behind it.
                            if matches!(app.modal.as_ref(), Some(AppModal::Cost(_)))
                                && app.handle_cost_modal_key(key)
                            {
                                continue;
                            }
                            // The help answers Enter (read the sheet) and Ctrl+E
                            // (run the order it describes) before the composer,
                            // which would otherwise take Ctrl+E as its own.
                            if app.handle_help_key(key) {
                                continue;
                            }
                            // The ChatGPT tab's four letters, routed here for the
                            // same reason: what the legend announces has to be
                            // answered before the composer takes the character.
                            if app.chatgpt_takes_the_key(key) {
                                continue;
                            }
                            // Ctrl+R searches the project's history in the
                            // composer, and while it is open the letters are its
                            // query, not text for the chat behind it.
                            if app.handle_history_search_key(key) {
                                continue;
                            }
                            let is_copy_shortcut = is_ctrl_c_key(&key);
                            if !is_copy_shortcut && app.selection_anchor.is_some() {
                                app.clear_selection();
                            }
                            if is_copy_shortcut {
                                if let Some(selected_input) = app.input_selection_text() {
                                    if !selected_input.trim().is_empty() {
                                        let copied = try_copy_to_clipboard(&selected_input);
                                        crate::tui::clipboard::push_copy_toast(
                                            &mut app.toasts,
                                            &app.lang,
                                            copied,
                                        );
                                        continue;
                                    }
                                }
                                // P12d — same full-range extraction as the
                                // mouse-release copy path above.
                                let full_range =
                                    crate::tui::render::chat::selected_transcript_text(&app)
                                        .filter(|t| !t.trim().is_empty());
                                let chat_sel =
                                    full_range.unwrap_or_else(|| app.selection_text.clone());
                                if !chat_sel.trim().is_empty() {
                                    let copied = try_copy_to_clipboard(&chat_sel);
                                    crate::tui::clipboard::push_copy_toast(
                                        &mut app.toasts,
                                        &app.lang,
                                        copied,
                                    );
                                    app.pending_selection_copy = false;
                                    app.clear_selection();
                                    continue;
                                }
                                // In the margin, Ctrl+C is "go back and discard"
                                // before it is "quit": the copy is not a session
                                // to say goodbye to. Same conditions as Esc.
                                if app.margin_key_available() {
                                    app.leave_the_margin();
                                    needs_redraw = true;
                                    continue;
                                }
                                if app
                                    .exit_prompt_until
                                    .map_or(false, |t| Instant::now() < t)
                                {
                                    let last_session_id = app
                                        .active_session()
                                        .and_then(|s| s.session.as_ref())
                                        .map(|s| s.id.clone());
                                    return Ok(last_session_id);
                                }
                                app.exit_prompt_until =
                                    Some(Instant::now() + Duration::from_secs(2));
                                continue;
                            }
                            match (key.code, key.modifiers) {
                                // Ctrl+R renames the row under the cursor and
                                // Ctrl+D (twice, on the same row) deletes it.
                                // Both have to be modifiers: the picker filters
                                // as you type, so a bare letter would be
                                // swallowed by the search box before it could
                                // ever mean "rename".
                                (KeyCode::Char('r'), KeyModifiers::CONTROL)
                                    if matches!(app.modal, Some(AppModal::SessionPicker(_))) =>
                                {
                                    if let Some((kind, message)) =
                                        app.session_picker_start_rename()
                                    {
                                        app.raise_session_picker_toast(kind, message);
                                    }
                                    continue;
                                }
                                (KeyCode::Char('d'), KeyModifiers::CONTROL)
                                    if matches!(app.modal, Some(AppModal::SessionPicker(_))) =>
                                {
                                    if let Some((kind, message)) = app.session_picker_delete() {
                                        // A toast, not a chat message. This is
                                        // the state of an open modal: it must
                                        // be readable over that modal and gone
                                        // when it stops being true, neither of
                                        // which the transcript can do.
                                        app.raise_session_picker_toast(kind, message);
                                    }
                                    continue;
                                }
                                (KeyCode::Char('x'), modifiers)
                                    if modifiers.contains(KeyModifiers::CONTROL) && app.modal.is_none() =>
                                {
                                    if let Some(sel) = app.input_selection_text() {
                                        if !sel.is_empty() {
                                            let _ = try_copy_to_clipboard(&sel);
                                            app.push_undo();
                                            app.delete_input_selection();
                                        }
                                    }
                                }
                                (KeyCode::Char('z'), modifiers)
                                    if modifiers.contains(KeyModifiers::CONTROL) && app.modal.is_none() =>
                                {
                                    if modifiers.contains(KeyModifiers::SHIFT) {
                                        app.redo_input();
                                    } else {
                                        app.undo_input();
                                    }
                                }
                                (KeyCode::Char('y'), modifiers)
                                    if modifiers.contains(KeyModifiers::CONTROL) && app.modal.is_none() =>
                                {
                                    app.redo_input();
                                }
                                (KeyCode::Char('m'), modifiers)
                                    if modifiers.contains(KeyModifiers::CONTROL) && app.modal.is_none() =>
                                {
                                    app.open_mode_picker();
                                }
                                (KeyCode::Char('a'), modifiers)
                                    if modifiers.contains(KeyModifiers::CONTROL)
                                        && app.modal.is_none()
                                        && app.deny_input.is_none() =>
                                {
                                    if let Some(s) = app.active_session() {
                                        if !s.input.is_empty() {
                                            app.input_selection_anchor = Some(0);
                                            if let Some(sess) = app.active_session_mut() {
                                                sess.input_cursor = sess.input.len();
                                            }
                                        }
                                    }
                                }
                                (KeyCode::Char('s' | 'S'), modifiers)
                                    if modifiers.contains(KeyModifiers::CONTROL)
                                        && app.modal.is_none() =>
                                {
                                    // Ctrl+S parks the message (Claude Code's
                                    // `chat:stash`) and empties the box, or
                                    // brings back what it parked. A modal in
                                    // front keeps the key for its own field.
                                    app.stash_or_restore_input();
                                }
                                (code, modifiers)
                                    if is_recover_queue_shortcut(code, modifiers)
                                        && app.modal.is_none() =>
                                {
                                    // Always answer: a silent no-op on an empty
                                    // queue read as "the shortcut is broken".
                                    if app.command_queue().is_empty() {
                                        app.push_system_message(tr!(app, "queue-already-empty"));
                                    } else {
                                        let recovered = app.recover_queued_user_messages();
                                        if recovered == 0 {
                                            app.push_system_message(tr!(
                                                app,
                                                "queue-nothing-recoverable"
                                            ));
                                        } else {
                                            app.push_system_message(tr!(
                                                app,
                                                "queue-recovered-all",
                                                count = recovered
                                            ));
                                        }
                                    }
                                }
                                (KeyCode::Char('t'), modifiers)
                                    if modifiers.contains(KeyModifiers::CONTROL) && app.modal.is_none() =>
                                {
                                    if app.queue_next_command_into_input() {
                                        app.push_system_message(tr!(app, "queue-recovered"));
                                    }
                                }
                                (KeyCode::Esc, _) => {
                                    // Every Esc press spends the arm of the
                                    // double-Esc clean, whatever Esc means this
                                    // time: closing a menu must not leave the
                                    // next press one step away from eating the
                                    // message (see `App::esc_on_a_draft`).
                                    let esc_doubled = app.take_esc_clear_arm();
                                    // Writing «Otra respuesta» in the normal
                                    // box: Esc goes back to the options and
                                    // keeps the text for the next time. It
                                    // must not cancel the turn from here.
                                    if app.modal.is_none()
                                        && app.exit_pending_question_freeform()
                                    {
                                        continue;
                                    }
                                    // A modal in front takes Esc and q through the
                                    // same table (`modals::keys`), so both keys
                                    // mean exactly the same in every modal.
                                    if app.modal.is_some() {
                                        app.close_modal_from_the_key();
                                        continue;
                                    }
                                    // The warning is the only thing on
                                    // screen that says what Esc does («Esc
                                    // para cancelar»), so Esc is exactly that
                                    // while it counts down. It only exists for
                                    // two seconds after Ctrl+C, so its other
                                    // meanings wait no longer than that.
                                    if exit_warning_is_armed(app.exit_prompt_until, Instant::now())
                                    {
                                        app.exit_prompt_until = None;
                                        continue;
                                    }
                                    // A dictation is what the footer is
                                    // promising Esc will undo, so it reads this
                                    // key before the turn, the menus and the
                                    // draft do — and after the exit warning,
                                    // which is the other thing on screen that
                                    // says what Esc means right now. It never
                                    // eats what was written before it started.
                                    if app.esc_takes_the_dictation() {
                                        needs_redraw = true;
                                        continue;
                                    }

                                    // In the margin, Esc is the way back:
                                    // Codex's side conversation, where the copy
                                    // is discarded and the main is exactly as it
                                    // was. Before the turn, because a margin that
                                    // is still answering is left, not stopped in
                                    // place.
                                    if app.margin_key_available() {
                                        app.leave_the_margin();
                                        needs_redraw = true;
                                        continue;
                                    }

                                    let is_running = app
                                        .active_session()
                                        .map_or(false, |s| s.agent_host_tx.is_some() || s.is_agent_running)
                                        || app.status == AppStatus::Generating
                                        || app.status == AppStatus::WaitingApproval
                                        || app.status == AppStatus::WaitingUserInput;
                                    if is_running {
                                        // The turn runs in this process, so the stop is
                                        // local: `abandon_active_turn` cancels the agent on
                                        // this machine. Nothing is sent to the server — it
                                        // holds no generation of this session. The web
                                        // watching a session stops it the other way round,
                                        // as a `StopGeneration` order the remote link hands
                                        // to `app_remote` (see `blazer-server/src/remote.rs`).
                                        //
                                        // The shared teardown, NOT a fourth
                                        // hand-written copy. This one used to
                                        // inline every field and forgot exactly
                                        // one: `is_agent_running`. It stayed
                                        // true forever after Esc, and the swarm
                                        // wake path reads it as "busy" — so a
                                        // cancelled coordinator parked every
                                        // incoming member message in
                                        // `mailbox_wake_pending` and was drained
                                        // only by events from its own turn,
                                        // which would never come again.
                                        // Permanently deaf to its own swarm
                                        // (reported live 2026-09-12: cancelled
                                        // 20:52, messages at 20:56 and 20:58,
                                        // still idle at 20:59).
                                        //
                                        // And what the person had queued for
                                        // after the turn leaves on its own, in
                                        // its order, as if the turn had ended
                                        // by itself (lote 177): the message is
                                        // what they wanted sent, and shelving
                                        // it in the box asked for a second
                                        // Enter nobody expects. The queue is
                                        // left exactly as it was — the loop's
                                        // next pass hands the first one over —
                                        // and the draft in the box is not part
                                        // of it.
                                        let going_out =
                                            app.stop_the_turn_for_esc();
                                        app.push_system_message(tr!(app, "generation-cancelled"));
                                        if going_out {
                                            app.push_system_message(tr!(app, "queue-goes-out"));
                                        }
                                    } else {
                                        // A toast on screen takes Esc before the
                                        // popups do, and only when no modal is
                                        // open and nothing is generating: those
                                        // meanings of Esc matter more, and a
                                        // Critical toast simply waits for them.
                                        if app.toasts.dismiss_newest() {
                                            // dismissed one; nothing else this press
                                        } else if app.mention_popup_selected.is_some() {
                                            app.mention_popup_selected = None;
                                        } else if app.command_menu_selected.is_some() {
                                            // Esc closes the menu. The line
                                            // stays, arguments included.
                                            app.close_command_menu();
                                        } else if app.mode_menu_selected.is_some() {
                                            app.mode_menu_selected = None;
                                        } else if app
                                            .active_session()
                                            .map_or(false, |s| !s.pending_images.is_empty())
                                        {
                                            // LIFO, and its marker leaves with it.
                                            let last = app
                                                .active_session()
                                                .map(|s| s.pending_images.len())
                                                .unwrap_or(0);
                                            app.remove_pending_image(last.saturating_sub(1));
                                        } else if app
                                            .active_session()
                                            .map_or(false, |s| s.input.is_empty())
                                        {
                                            // The second ESC on a swarm-owned turn pauses current
                                            // work but keeps every member reusable. A graceful close
                                            // remains an explicit `swarm_close`; ESC never destroys
                                            // the team or rewrites it as ForceClosed.
                                            match app.pause_selected_swarm() {
                                                Some(n) if n > 0 => app.push_system_message(format!(
                                                    "⏸ Swarm pausado — {n} miembro(s) reutilizable(s)."
                                                )),
                                                Some(_) => {}
                                                // Nothing written, nothing to
                                                // clean.
                                                None => {}
                                            }
                                        } else {
                                            // Esc never eats what is written:
                                            // one press arms, a second one
                                            // inside the window cleans it and
                                            // leaves an undo behind.
                                            app.esc_on_a_draft(esc_doubled);
                                        }
                                    }
                                }

                                (KeyCode::Enter, modifiers)
                                    if modifiers == KeyModifiers::CONTROL
                                        && app.modal.is_none()
                                        && app.startup_complete =>
                                {
                                    // The reminder is text of its own.
                                    let text = app
                                        .active_session()
                                        .map(|session| session.input.trim().to_string())
                                        .unwrap_or_default();
                                    let has_images = app
                                        .active_session()
                                        .is_some_and(|session| !session.pending_images.is_empty());
                                    if text.is_empty() && !has_images {
                                        continue;
                                    }
                                    // Match handle_submit()'s per-session busy gate: reminders
                                    // travel out-of-band and do not interrupt the active call.
                                    let is_busy = app.is_agent_busy();
                                    let clean = strip_type_prefix(&text);
                                    // The reminder waits in the queue below, so no extra
                                    // "queued" notice. If the focused agent cannot take
                                    // it, it goes out as an ordinary message.
                                    if is_busy && app.send_active_reminder(clean.clone()) {
                                        if let Some(session) = app.active_session_mut() {
                                            session.input.clear();
                                            session.input_cursor = 0;
                                        }
                                        // The reminder has gone out: what Ctrl+S
                                        // had parked comes back to the box.
                                        app.bring_the_stash_back();
                                    } else {
                                        if let Some(session) = app.active_session_mut() {
                                            session.input = clean;
                                            session.input_cursor = session.input.len();
                                        }
                                        app.handle_submit().await;
                                    }
                                }
                                (KeyCode::Enter, modifiers)
                                    if modifiers.contains(KeyModifiers::CONTROL)
                                        && modifiers.contains(KeyModifiers::SHIFT)
                                        && app.modal.is_none()
                                        && app.startup_complete =>
                                {
                                    // The steer carries what the box holds.
                                    let text = app
                                        .active_session()
                                        .map(|s| s.input.trim().to_string())
                                        .unwrap_or_default();
                                    if text.is_empty() {
                                        continue;
                                    }
                                    let clean = strip_type_prefix(&text);
                                    let steer_msg = format!(
                                        "[User has steered the task. This is a direction change, not an error.\n\
                                         Stop the current approach. New instruction follows.]\n{}",
                                        clean
                                    );
                                    // Same fix as the Reminder handler above: must match
                                    // handle_submit()'s 3-way busy-check, or steering while
                                    // WaitingUserInput (e.g. an AskUserQuestion pending) fell
                                    // through to handle_submit(), which queued the whole
                                    // "[User has steered...]" wrapper as a plain chat message
                                    // instead of actually cancelling+redirecting.
                                    let is_busy = app.is_agent_busy();
                                    if is_busy {
                                        // The steer carries the images pasted
                                        // beside it — not left behind in the box
                                        // while the model is told "[Image N]".
                                        let images = app
                                            .active_session_mut()
                                            .map(|s| std::mem::take(&mut s.pending_images))
                                            .unwrap_or_default();
                                        app.interrupt_and_queue_steer(steer_msg, images);
                                        if let Some(s) = app.active_session_mut() {
                                            s.input.clear();
                                            s.input_cursor = 0;
                                        }
                                        app.bring_the_stash_back();
                                    } else {
                                        // Kept to tell the box's own words from
                                        // what Ctrl+S may have just put back: the
                                        // wrapper is nobody's draft.
                                        let wrapper = steer_msg.clone();
                                        if let Some(s) = app.active_session_mut() {
                                            s.input = steer_msg;
                                            s.input_cursor = s.input.len();
                                        }
                                        app.handle_submit().await;
                                        if let Some(s) = app.active_session_mut() {
                                            if s.input == wrapper {
                                                s.input.clear();
                                                s.input_cursor = 0;
                                            }
                                        }
                                    }
                                }
                                (KeyCode::Enter, KeyModifiers::NONE) => {
                                    if app.modal.is_some() && app.startup_complete {
                                        let enters = app
                                            .modal
                                            .as_ref()
                                            .map(|modal| crate::tui::modals::keys::modal_keys(modal).enter_chooses)
                                            .unwrap_or(false);
                                        if enters && app.handle_modal_enter(key).await {
                                            continue;
                                        }
                                        // Nothing in the modal consumed Enter: the key is
                                        // dropped and the text typed before the modal
                                        // opened stays in its composer — the «/new»
                                        // sighting (24-11). The guards in
                                        // `command_modal_guards` pin the invariant that
                                        // it never leaves as a message to the model,
                                        // per modal.
                                    } else if app.startup_complete {
                                        if app.mention_popup_selected.is_some() {
                                            app.accept_mention();
                                        } else if let Some(selected) = app.command_menu_selected {
                                            let filtered = app.filtered_commands();
                                            if let Some(&cmd_idx) = filtered.get(selected) {
                                                let cmd_name = COMMANDS[cmd_idx].name;
                                                let spelling = app.command_menu_spelling(cmd_name);
                                                app.execute_or_queue_command(spelling);
                                            }
                                            if let Some(s) = app.active_session_mut() {
                                                s.input.clear();
                                                s.input_cursor = 0;
                                            }
                                            app.command_menu_selected = None;
                                        } else if let Some(selected) = app.mode_menu_selected {
                                            app.apply_mode_selection(selected);
                                        } else if app.active_session().is_some_and(|s| {
                                            s.pending_user_question.is_none()
                                                && s.pending_approvals.is_empty()
                                        }) && app.active_session_mut().is_some_and(|s| {
                                            backslash_enter_to_newline(&mut s.input, &mut s.input_cursor)
                                        }) {
                                            // `\` + Enter is a line break (Claude Code's
                                            // convention). Terminals that cannot tell
                                            // Shift+Enter apart, such as VS Code's, are
                                            // set up to send exactly that.
                                        } else if !app.prompt_has_keyboard()
                                            && app.active_session().is_some_and(|s| {
                                                !s.pending_approvals.is_empty()
                                                    || s.pending_user_question.as_ref().is_some_and(
                                                        // The answer is being
                                                        // written in the box:
                                                        // Enter sends it, it
                                                        // is not the prompt
                                                        // stealing a keystroke.
                                                        |question| !question.freeform_active,
                                                    )
                                            })
                                        {
                                            // A prompt just appeared, or the person is mid-typing:
                                            // this Enter was meant for their message, not a
                                            // decision. It approves nothing and sends nothing.
                                        } else if app
                                            .active_session()
                                            .map_or(false, |s| s.pending_user_question.is_some())
                                        {
                                            app.submit_pending_user_answer();
                                        } else if app
                                            .active_session()
                                            .map_or(false, |s| !s.pending_approvals.is_empty())
                                        {
                                            if app.deny_input.is_some() {
                                                // «No, y te digo por qué»: the
                                                // reason travels with the
                                                // rejection and becomes part of
                                                // the tool's result (lote 226).
                                                // It is not queued as a user
                                                // message and the turn is not
                                                // aborted: a `sub_agent_result`
                                                // that woke a new turn used to
                                                // get there first, and the
                                                // model went on without ever
                                                // reading the reason.
                                                let reason =
                                                    app.deny_input.take().unwrap_or_default();
                                                app.deny_input_cursor = 0;
                                                app.deny_pending_tool_with_reason(Some(&reason))
                                                    .await;
                                            } else {
                                                // An `env_request` card answers
                                                // about one variable (lote 223):
                                                // the grants are recorded on the
                                                // session — plus the config,
                                                // on «Siempre» — and the generic
                                                // "remember this tool" of option
                                                // 2 is not taken.
                                                let is_env_request = app
                                                    .active_session()
                                                    .and_then(|s| {
                                                        s.pending_approvals.first()
                                                    })
                                                    .map(|a| a.tool_name == "env_request")
                                                    .unwrap_or(false);
                                                match app.approval_selected {
                                                    0 | 1 if is_env_request => {
                                                        app.approve_env_request(
                                                            app.approval_selected == 1,
                                                        );
                                                    }
                                                    0 => {
                                                        app.approve_pending_tool();
                                                    }
                                                    1 => {
                                                        let tool_name =
                                                            app.active_session().and_then(|s| {
                                                                s.pending_approvals
                                                                    .first()
                                                                    .map(|a| a.tool_name.clone())
                                                            });
                                                        if let Some(tn) = tool_name {
                                                            if let Some(sess) = app.active_session_mut() {
                                                                sess.session_approved.insert(tn);
                                                            }
                                                        }
                                                        app.approve_pending_tool();
                                                    }
                                                    _ => {
                                                        // Open deny-with-reason input box
                                                        app.deny_input = Some(String::new());
                                                        app.deny_input_cursor = 0;
                                                    }
                                                }
                                            }
                                        } else if app
                                            .active_session()
                                            .map_or(true, |s| s.pending_approvals.is_empty())
                                        {
                                            let input_preview = app
                                                .active_session()
                                                .map(|s| s.input.chars().take(60).collect::<String>())
                                                .unwrap_or_default();
                                            tracing::info!(input = %input_preview, "Enter pressed → handle_submit");
                                            app.handle_submit().await;
                                        }
                                    }
                                }
                                // Guarded on the picker being OPEN, which it was
                                // not. A `match` stops at the first arm that
                                // fits, and this one fit every bare Delete
                                // anywhere: when the function declined — which
                                // is always, with no provider picker on screen
                                // — the body simply ended, the match was over,
                                // and the arm below that deletes a character
                                // was never reached. Delete did nothing in the
                                // input box at all.
                                (KeyCode::Delete, KeyModifiers::NONE)
                                    if matches!(app.modal, Some(AppModal::ProviderPicker(_))) =>
                                {
                                    if app.disconnect_current_provider_picker_entry().await {
                                        continue;
                                    }
                                }
                                (KeyCode::F(2), _) if app.modal.is_none() => {
                                    // "Take the keyboard now": the way out for
                                    // somebody who sees the prompt waiting and
                                    // does not want to sit out the two seconds.
                                    // F2 because no message contains one.
                                    if app.prompt_guard.force_arm() {
                                        needs_redraw = true;
                                    }
                                }
                                (_, _) if is_repaint_shortcut(&key) => {
                                    // Ctrl+L — the convention every terminal
                                    // program shares: repaint. The modals that
                                    // own every other key decline this one
                                    // (`is_repaint_shortcut`, see the doc), so
                                    // it arrives here from wherever the drawing
                                    // went wrong, which is the only moment
                                    // anyone reaches for it.
                                    app.request_full_repaint();
                                    needs_redraw = true;
                                    continue;
                                }
                                (KeyCode::Char('a' | 'A'), KeyModifiers::CONTROL) => {
                                    // Ctrl+A in the model picker offers every
                                    // kind of model, or goes back to the ones
                                    // this selector serves (lote 195). A
                                    // modifier, because a bare letter types
                                    // into the filter box, and only while the
                                    // picker is open: everywhere else the key
                                    // keeps whatever it meant.
                                    if app.toggle_model_picker_kinds() {
                                        needs_redraw = true;
                                        continue;
                                    }
                                }
                                (KeyCode::Char('k' | 'K'), KeyModifiers::CONTROL) => {
                                    // Ctrl+K edits the API key of the selected provider.
                                    // Uses a modifier so bare letters stay free for the
                                    // filter field (every keystroke types into the filter).
                                    if app.toggle_api_key_visibility() {
                                        continue;
                                    }
                                    if app.begin_provider_picker_api_key_edit() {
                                        continue;
                                    }
                                }
                                (KeyCode::Char('e' | 'E'), KeyModifiers::CONTROL) => {
                                    // Ctrl+E switches the selected provider off, or
                                    // back on (lote 163). A modifier for the same
                                    // reason as Ctrl+K: bare letters belong to the
                                    // filter box. Off is not deleted — the row stays
                                    // here, marked, which is the only way back.
                                    if app.toggle_provider_enabled().await {
                                        needs_redraw = true;
                                        continue;
                                    }
                                }
                                // The dictation's key (lote 143): Ctrl+Space, or
                                // the alternative the file names for the
                                // terminals and input methods that keep it.
                                // Checked before the plain-character arm so a
                                // space with CONTROL never becomes a space.
                                (code, modifiers)
                                    if app.modal.is_none()
                                        && app.dictation_chord_is(code, modifiers) =>
                                {
                                    app.toggle_dictation();
                                    needs_redraw = true;
                                }
                                (KeyCode::Char(c), KeyModifiers::NONE | KeyModifiers::SHIFT) => {
                                    if app.startup_complete {
                                        // `q` closes the modal in front wherever
                                        // a letter is not text — the same path
                                        // Esc takes. The table says which modals
                                        // those are (`modals::keys`).
                                        if let Some(modal) = app.modal.as_ref() {
                                            if crate::tui::modals::keys::closes_modal(modal, &key) {
                                                app.close_modal_from_the_key();
                                                continue;
                                            }
                                        }
                                        if let Some(AppModal::ImagePreview(ref path)) = app.modal.clone() {
                                            if c == 'o' || c == 'O' {
                                                open_image_externally(path);
                                            }
                                            continue;
                                        }
                                        // Batch swarm-spawn approval: Space toggles the
                                        // member under the cursor; other chars are swallowed.
                                        if matches!(app.modal.as_ref(), Some(AppModal::SwarmSpawnApproval(_))) {
                                            if c == ' ' {
                                                app.toggle_swarm_spawn_selection();
                                            }
                                            continue;
                                        }
                                        // /rewind's second step is a list of two answers: arrows
                                        // and Enter choose it, and a stray character must not leak
                                        // into the input field.
                                        let in_rewind_scope = matches!(
                                            app.modal.as_ref(),
                                            Some(AppModal::RewindPicker(m)) if m.confirming.is_some()
                                        );
                                        if in_rewind_scope {
                                            continue;
                                        }
                                        // The remote control's question is a list: a
                                        // stray key must not leak into the composer behind it.
                                        if matches!(
                                            app.modal.as_ref(),
                                            Some(AppModal::RemotePrompt(_))
                                        ) {
                                            continue;
                                        }
                                        if app.update_model_picker_filter(Some(c), false) {
                                            continue;
                                        }
                                        if app.update_effort_picker_filter(Some(c), false) {
                                            continue;
                                        }
                                        if app.update_provider_picker_filter(Some(c), false) {
                                            continue;
                                        }
                                        if app.update_session_picker_filter(Some(c), false) {
                                            continue;
                                        }
                                        if app.update_mcp_picker_filter(Some(c), false) {
                                            continue;
                                        }
                                        if app.update_theme_picker_filter(Some(c), false) {
                                            continue;
                                        }
                                        if app.update_help_filter(Some(c), false) {
                                            continue;
                                        }
                                        // Swallow stray chars when the rewind picker is open.
                                        if matches!(app.modal.as_ref(), Some(AppModal::RewindPicker(_))) {
                                            continue;
                                        }
                                        // Agents delete confirmation: Y/y confirm, anything else
                                        // (Esc handled separately) cancels back to the list.
                                        if matches!(
                                            app.modal.as_ref(),
                                            Some(AppModal::AgentDeleteConfirm { .. })
                                        ) {
                                            if c == 'y' || c == 'Y' {
                                                app.agent_delete_confirm();
                                            } else if c == 'n' || c == 'N' {
                                                app.agent_delete_cancel();
                                            }
                                            continue;
                                        }
                                        // Agents list: typing filters it; the action
                                        // keys keep their meaning until a filter runs.
                                        if app.update_agents_list_filter(Some(c), false) {
                                            continue;
                                        }
                                        if matches!(app.modal.as_ref(), Some(AppModal::AgentsList(_))) {
                                            app.agents_list_action(c);
                                            continue;
                                        }
                                        // Custom provider / agents forms: route chars into focused field.
                                        if matches!(
                                            app.modal.as_ref(),
                                            Some(AppModal::ProviderCustom(_))
                                        ) {
                                            app.provider_custom_type_char(c);
                                            continue;
                                        }
                                        if matches!(app.modal.as_ref(), Some(AppModal::AgentNew(_))) {
                                            app.agent_new_type_char(c);
                                            continue;
                                        }
                                        if matches!(app.modal.as_ref(), Some(AppModal::TaskModels(_))) {
                                            app.task_models_type_char(c);
                                            continue;
                                        }
                                        if matches!(app.modal.as_ref(), Some(AppModal::GenerationTiers(_))) {
                                            app.generation_tiers_type_char(c);
                                            continue;
                                        }
                                        // Sync modal: P/p = Push, U/u = Pull, Space = toggle
                                        // session selection on the Sessions screen. Any other
                                        // printable char types into the "nuevo" slug name field
                                        // when it's the selected target (Target screen only).
                                        if matches!(app.modal.as_ref(), Some(AppModal::Sync(_))) {
                                            match c {
                                                'p' | 'P' => {
                                                    app.sync_set_action(
                                                        crate::tui::app_sync_modal::SyncAction::Push,
                                                    );
                                                }
                                                'u' | 'U' => {
                                                    app.sync_set_action(
                                                        crate::tui::app_sync_modal::SyncAction::Pull,
                                                    );
                                                }
                                                ' ' => {
                                                    app.sync_toggle_current_session();
                                                }
                                                'b' | 'B' => {
                                                    app.sync_modal_open_bind_picker().await;
                                                }
                                                _ => {
                                                    app.sync_modal_type_char(c);
                                                }
                                            }
                                            continue;
                                        }
                                    }
                                    if app.modal.is_none() && app.startup_complete {
                                        // Route characters to deny input box when active
                                        if app.deny_input.is_some() {
                                            if let Some(ref mut di) = app.deny_input {
                                                di.insert(app.deny_input_cursor, c);
                                                app.deny_input_cursor += c.len_utf8();
                                            }
                                            continue;
                                        }
                                        // Mid-typing when a prompt appears: the character
                                        // belongs to the message being written, not to the
                                        // prompt (no option jump, no free-form answer, no
                                        // 1/2/3 approval).
                                        let prompt_waiting = app.active_session().is_some_and(|s| {
                                            s.pending_user_question.is_some() || !s.pending_approvals.is_empty()
                                        });
                                        if prompt_waiting
                                            && !app.prompt_has_keyboard()
                                            && app.deny_input.is_none()
                                        {
                                            if let Some(s) = app.active_session_mut() {
                                                s.input.insert(s.input_cursor, c);
                                                s.input_cursor += c.len_utf8();
                                            }
                                            continue;
                                        }
                                        // A question on screen takes every character:
                                        // a digit is the answer, typing goes into the
                                        // free-form box (2026-11-11).
                                        if app.type_into_pending_question(c) {
                                            continue;
                                        }
                                        // While an approval is pending, block ALL chars from
                                        // reaching the main input — deny_input routing is already
                                        // handled above, so we only arrive here for non-deny chars.
                                        if app
                                            .active_session()
                                            .map_or(false, |s| !s.pending_approvals.is_empty())
                                        {
                                            match c {
                                                '1' => {
                                                    app.approval_selected = 0;
                                                    if app
                                                        .active_session()
                                                        .and_then(|s| s.pending_approvals.first())
                                                        .map(|a| a.tool_name == "env_request")
                                                        .unwrap_or(false)
                                                    {
                                                        app.approve_env_request(false);
                                                    } else {
                                                        app.approve_pending_tool();
                                                    }
                                                }
                                                '2' => {
                                                    app.approval_selected = 1;
                                                    let tool_name = app.active_session().and_then(|s| {
                                                        s.pending_approvals
                                                            .first()
                                                            .map(|a| a.tool_name.clone())
                                                    });
                                                    match tool_name.as_deref() {
                                                        Some("env_request") => {
                                                            // One variable, not the
                                                            // tool (lote 223): no
                                                            // `session_approved`
                                                            // entry is made.
                                                            app.approve_env_request(true);
                                                        }
                                                        Some(tn) => {
                                                            if let Some(sess) = app.active_session_mut() {
                                                                sess.session_approved.insert(tn.to_string());
                                                            }
                                                            app.approve_pending_tool();
                                                        }
                                                        None => {}
                                                    }
                                                }
                                                '3' => {
                                                    app.approval_selected = 2;
                                                    app.deny_input = Some(String::new());
                                                    app.deny_input_cursor = 0;
                                                }
                                                _ => {}
                                            }
                                            continue; // never fall through to main input
                                        }
                                        app.delete_input_selection();
                                        if let Some(s) = app.active_session_mut() {
                                            s.input.insert(s.input_cursor, c);
                                            s.input_cursor += c.len_utf8();
                                        }
                                        app.refresh_command_menu();
                                        // Open / update the @ menu. Only at the
                                        // start of a word, so an address typed
                                        // in passing does not open it (12-11).
                                        let at_word_start = app
                                            .active_session()
                                            .map(|s| {
                                                mentions::mention_query(&s.input, s.input_cursor)
                                                    .is_some()
                                            })
                                            .unwrap_or(false);
                                        if c == '@'
                                            && at_word_start
                                            && app.command_menu_selected.is_none()
                                        {
                                            app.open_mention_popup();
                                        } else if app.mention_popup_selected.is_some() {
                                            if !at_word_start {
                                                app.mention_popup_selected = None;
                                            } else {
                                                let mentions = app.filtered_mentions();
                                                if mentions.is_empty() {
                                                    app.mention_popup_selected = None;
                                                } else {
                                                    let sel = app.mention_popup_selected.unwrap();
                                                    if sel >= mentions.len() {
                                                        app.mention_popup_selected =
                                                            Some(mentions.len() - 1);
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                                // Ctrl+Backspace — most terminals send \x08 as KeyCode::Char('h')+CONTROL
                                // Match both forms to handle all terminals correctly.
                                (KeyCode::Backspace, modifiers)
                                    if modifiers.contains(KeyModifiers::CONTROL) =>
                                {
                                    word_delete_left(&mut app);
                                }
                                (KeyCode::Char('h'), modifiers)
                                    if modifiers.contains(KeyModifiers::CONTROL)
                                        && !modifiers.contains(KeyModifiers::SHIFT)
                                        && app.modal.is_none() =>
                                {
                                    word_delete_left(&mut app);
                                }
                                (KeyCode::Backspace, _) => {
                                    if app.handle_task_models_key(key) {
                                        continue;
                                    }
                                    if app.provider_custom_backspace() {
                                        continue;
                                    }
                                    if app.agent_new_backspace() {
                                        continue;
                                    }
                                    if app.sync_modal_backspace() {
                                        continue;
                                    }
                                    if app.update_model_picker_filter(None, true) {
                                        continue;
                                    }
                                    if app.update_effort_picker_filter(None, true) {
                                        continue;
                                    }
                                    if app.update_provider_picker_filter(None, true) {
                                        continue;
                                    }
                                    if app.update_session_picker_filter(None, true) {
                                        continue;
                                    }
                                    if app.update_mcp_picker_filter(None, true) {
                                        continue;
                                    }
                                    if app.update_theme_picker_filter(None, true) {
                                        continue;
                                    }
                                    if app.update_agents_list_filter(None, true) {
                                        continue;
                                    }
                                    if app.update_help_filter(None, true) {
                                        continue;
                                    }
                                    if app.modal.is_none() && app.deny_input.is_some() {
                                        if app.deny_input_cursor > 0 {
                                            if let Some(ref mut di) = app.deny_input {
                                                let new_cur = prev_char_boundary(di, app.deny_input_cursor);
                                                di.remove(new_cur);
                                                app.deny_input_cursor = new_cur;
                                            }
                                        }
                                        continue;
                                    }
                                    // The options view blocks composer editing.
                                    // While «Otra respuesta» is being written
                                    // in that same box, Backspace belongs to it.
                                    let question_owns_keyboard = app.modal.is_none()
                                        && app.active_session().is_some_and(|s| {
                                            s.pending_user_question
                                                .as_ref()
                                                .is_some_and(|q| !q.freeform_active)
                                        });
                                    if question_owns_keyboard {
                                        continue; // block s.input backspace while the options are up
                                    }
                                    if app.modal.is_none() && app.delete_input_selection() {
                                        continue;
                                    }
                                    let modal_none = app.modal.is_none();
                                    if let Some(s) = app.active_session_mut() {
                                        if modal_none && s.input_cursor > 0 {
                                            let new_cur = prev_char_boundary(&s.input, s.input_cursor);
                                            s.input.remove(new_cur);
                                            s.input_cursor = new_cur;
                                        }
                                    }
                                    if modal_none {
                                        app.refresh_command_menu();
                                        // Update mention popup on backspace
                                        if app.mention_popup_selected.is_some() {
                                            let input = app
                                                .active_session()
                                                .map_or(String::new(), |s| s.input.clone());
                                            if !input.contains('@') || app.filtered_mentions().is_empty() {
                                                app.mention_popup_selected = None;
                                            }
                                        }
                                    }
                                }
                                (KeyCode::Delete, modifiers)
                                    if modifiers.contains(KeyModifiers::CONTROL) && app.modal.is_none() =>
                                {
                                    if app.deny_input.is_some() {
                                        if let Some(ref mut di) = app.deny_input {
                                            let end = next_word_boundary(di, app.deny_input_cursor);
                                            delete_range(di, app.deny_input_cursor, end);
                                        }
                                        continue;
                                    }
                                    if app.delete_input_selection() {
                                        continue;
                                    }
                                    if let Some(s) = app.active_session_mut() {
                                        if s.input_cursor < s.input.len() {
                                            let end = next_word_boundary(&s.input, s.input_cursor);
                                            delete_range(&mut s.input, s.input_cursor, end);
                                        }
                                    }
                                    app.push_undo();
                                    app.refresh_command_menu();
                                }
                                (KeyCode::Delete, _) if app.modal.is_none() => {
                                    if app.deny_input.is_some() {
                                        if let Some(ref mut di) = app.deny_input {
                                            if app.deny_input_cursor < di.len() {
                                                let end = next_char_boundary(di, app.deny_input_cursor);
                                                di.drain(app.deny_input_cursor..end);
                                            }
                                        }
                                        continue;
                                    }
                                    let modal_none = app.modal.is_none();
                                    if let Some(s) = app.active_session_mut() {
                                        if modal_none && s.input_cursor < s.input.len() {
                                            let end = next_char_boundary(&s.input, s.input_cursor);
                                            s.input.drain(s.input_cursor..end);
                                        }
                                    }
                                    if modal_none {
                                        app.refresh_command_menu();
                                    }
                                }
                                (KeyCode::Char('w'), modifiers)
                                    if modifiers.contains(KeyModifiers::CONTROL) && app.modal.is_none() =>
                                {
                                    if app.delete_input_selection() {
                                        continue;
                                    }
                                    if let Some(s) = app.active_session_mut() {
                                        if s.input_cursor > 0 {
                                            let start = previous_word_boundary(&s.input, s.input_cursor);
                                            delete_range(&mut s.input, start, s.input_cursor);
                                            s.input_cursor = start;
                                        }
                                    }
                                    app.push_undo();
                                    app.refresh_command_menu();
                                }
                                // The cursor keys belong to the field being
                                // typed in. The prompt has had them forever;
                                // the forms in front of it had none, so a typo
                                // in the middle of a description could only be
                                // fixed by retyping everything after it
                                // (2026-12-03). Answered before any picker
                                // move below, and only for a field that takes
                                // text, so a selector keeps its arrows.
                                _ if app.agent_new_cursor_key(key.code, key.modifiers) => {}
                                (KeyCode::Left, modifiers)
                                    if app.modal.is_none()
                                        && app.deny_input.is_some()
                                        && modifiers.contains(KeyModifiers::CONTROL) =>
                                {
                                    if let Some(ref di) = app.deny_input {
                                        app.deny_input_cursor =
                                            previous_word_boundary(di, app.deny_input_cursor);
                                    }
                                }
                                (KeyCode::Left, KeyModifiers::NONE)
                                    if app.modal.is_none() && app.deny_input.is_some() =>
                                {
                                    if let Some(ref di) = app.deny_input {
                                        app.deny_input_cursor =
                                            prev_char_boundary(di, app.deny_input_cursor);
                                    }
                                }
                                (KeyCode::Left, modifiers)
                                    if app.modal.is_none()
                                        && app.deny_input.is_none()
                                        && modifiers.contains(KeyModifiers::CONTROL) =>
                                {
                                    let input = app
                                        .active_session()
                                        .map_or(String::new(), |s| s.input.clone());
                                    let cursor = app.active_session().map_or(0, |s| s.input_cursor);
                                    let new_cursor = previous_word_boundary(&input, cursor);
                                    app.set_input_cursor(
                                        new_cursor,
                                        modifiers.contains(KeyModifiers::SHIFT),
                                    );
                                }
                                (KeyCode::Left, modifiers)
                                    if app.modal.is_none()
                                        && app.deny_input.is_none()
                                        && modifiers.contains(KeyModifiers::SHIFT) =>
                                {
                                    let input = app
                                        .active_session()
                                        .map_or(String::new(), |s| s.input.clone());
                                    let cursor = app.active_session().map_or(0, |s| s.input_cursor);
                                    let new_cursor = prev_char_boundary(&input, cursor);
                                    app.set_input_cursor(new_cursor, true);
                                }
                                (KeyCode::Left, KeyModifiers::NONE) => {
                                    if app.handle_task_models_key(key) {
                                        continue;
                                    }
                                    if app.provider_custom_cycle_option(-1) {
                                        continue;
                                    }
                                    if app.agent_new_cycle_dropdown(-1) {
                                        continue;
                                    }
                                    if app.modal.is_none() {
                                        let input = app
                                            .active_session()
                                            .map_or(String::new(), |s| s.input.clone());
                                        let cursor = app.active_session().map_or(0, |s| s.input_cursor);
                                        let new_cursor = prev_char_boundary(&input, cursor);
                                        app.set_input_cursor(new_cursor, false);
                                    }
                                }
                                // Alt+→ and Alt+← do what Ctrl+Tab does: walk
                                // the sub-agent panels. Windows Terminal keeps
                                // Ctrl+Tab for its own tabs and many terminals
                                // never deliver it, so the panels need a chord
                                // that always arrives (07-12).
                                (KeyCode::Right, KeyModifiers::ALT)
                                    if app.modal.is_none() && app.has_subagents() =>
                                {
                                    app.cycle_sub_agent_panels(false);
                                }
                                (KeyCode::Left, KeyModifiers::ALT)
                                    if app.modal.is_none() && app.has_subagents() =>
                                {
                                    app.cycle_sub_agent_panels(true);
                                }
                                // Tab, Shift+Tab and Ctrl+Tab. The order they
                                // are answered in — a picker, a form or a list
                                // first, the mode wheel last — is the whole of
                                // it, and it lives in `handle_tab_key` so it can
                                // be read and tested in one place (07-12).
                                (KeyCode::Tab | KeyCode::BackTab, modifiers) => {
                                    let shift_tab = modifiers.contains(KeyModifiers::SHIFT)
                                        || matches!(key.code, KeyCode::BackTab);
                                    let ctrl_tab =
                                        modifiers.contains(KeyModifiers::CONTROL) && !shift_tab;
                                    app.handle_tab_key(shift_tab, ctrl_tab);
                                }
                                // P9 — Alt+digit shortcuts for direct
                                // navigation between the Coordinator
                                // (Alt+0) and the Nth live sub-agent
                                // (Alt+1..Alt+9). If the index is
                                // out of range we silently no-op (the
                                // plan suggests a brief number flash
                                // in the status bar as an optional
                                // signal; skipping it keeps the diff
                                // small).
                                (code, modifiers)
                                    if let Some(index) =
                                        alt_digit_jump_index(code, modifiers, app.modal.is_none()) =>
                                {
                                    app.jump_to_subagent_by_index(index);
                                }
                                (KeyCode::Right, modifiers)
                                    if app.modal.is_none()
                                        && app.deny_input.is_some()
                                        && modifiers.contains(KeyModifiers::CONTROL) =>
                                {
                                    if let Some(ref di) = app.deny_input {
                                        app.deny_input_cursor =
                                            next_word_boundary(di, app.deny_input_cursor);
                                    }
                                }
                                (KeyCode::Right, KeyModifiers::NONE)
                                    if app.modal.is_none() && app.deny_input.is_some() =>
                                {
                                    if let Some(ref di) = app.deny_input {
                                        app.deny_input_cursor =
                                            next_char_boundary(di, app.deny_input_cursor);
                                    }
                                }
                                (KeyCode::Right, modifiers)
                                    if app.modal.is_none()
                                        && app.deny_input.is_none()
                                        && modifiers.contains(KeyModifiers::CONTROL) =>
                                {
                                    let input = app
                                        .active_session()
                                        .map_or(String::new(), |s| s.input.clone());
                                    let cursor = app.active_session().map_or(0, |s| s.input_cursor);
                                    let new_cursor = next_word_boundary(&input, cursor);
                                    app.set_input_cursor(
                                        new_cursor,
                                        modifiers.contains(KeyModifiers::SHIFT),
                                    );
                                }
                                (KeyCode::Right, modifiers)
                                    if app.modal.is_none()
                                        && app.deny_input.is_none()
                                        && modifiers.contains(KeyModifiers::SHIFT) =>
                                {
                                    let input = app
                                        .active_session()
                                        .map_or(String::new(), |s| s.input.clone());
                                    let cursor = app.active_session().map_or(0, |s| s.input_cursor);
                                    let new_cursor = next_char_boundary(&input, cursor);
                                    app.set_input_cursor(new_cursor, true);
                                }
                                (KeyCode::Right, KeyModifiers::NONE) => {
                                    if app.handle_task_models_key(key) {
                                        continue;
                                    }
                                    if app.provider_custom_cycle_option(1) {
                                        continue;
                                    }
                                    if app.agent_new_cycle_dropdown(1) {
                                        continue;
                                    }
                                    if app.modal.is_none() {
                                        let input = app
                                            .active_session()
                                            .map_or(String::new(), |s| s.input.clone());
                                        let cursor = app.active_session().map_or(0, |s| s.input_cursor);
                                        // If command menu open and cursor is already at end → autocomplete (like Tab)
                                        if app.command_menu_selected.is_some() && cursor == input.len() {
                                            let filtered = app.filtered_commands();
                                            let sel = app.command_menu_selected.unwrap_or(0);
                                            if let Some(&cmd_idx) = filtered.get(sel) {
                                                let cmd_name = COMMANDS[cmd_idx].name;
                                                let spelling = app.command_menu_spelling(cmd_name);
                                                if let Some(s) = app.active_session_mut() {
                                                    s.input = format!("{spelling} ");
                                                    s.input_cursor = s.input.len();
                                                }
                                                app.command_menu_selected = None;
                                            }
                                        } else {
                                            let new_cursor = next_char_boundary(&input, cursor);
                                            app.set_input_cursor(new_cursor, false);
                                        }
                                    }
                                }
                                (KeyCode::Home, modifiers)
                                    if app.modal.is_none() && app.deny_input.is_none() =>
                                {
                                    app.set_input_cursor(0, modifiers.contains(KeyModifiers::SHIFT));
                                }
                                (KeyCode::End, modifiers)
                                    if app.modal.is_none() && app.deny_input.is_none() =>
                                {
                                    let input_len = app.active_session().map_or(0, |s| s.input.len());
                                    app.set_input_cursor(
                                        input_len,
                                        modifiers.contains(KeyModifiers::SHIFT),
                                    );
                                }
                                // Ctrl+↑/↓ move the SCREEN. Bare arrows never do.
                                //
                                // Three things wanted the arrow keys and only
                                // two of them are about where you are typing.
                                // The order, set then: the cursor inside the
                                // input box first, the message history second,
                                // and the transcript last — and the transcript
                                // is the one that gets a modifier, because it
                                // is the only one you ask for deliberately
                                // rather than reach for while writing.
                                //
                                // These arms MUST stay above `(KeyCode::Up, _)`:
                                // a match takes the first arm that fits, and
                                // that one fits every modifier including this
                                // one. Same shape as the Delete bug.
                                // Alt+↑, the key of the queue: the topmost
                                // message the person wrote jumps from «at the
                                // end» to «now», and the same key brings it
                                // back. It must sit above `(KeyCode::Up, _)`,
                                // which fits every modifier.
                                (KeyCode::Up, modifiers)
                                    if modifiers == KeyModifiers::ALT
                                        && app.modal.is_none()
                                        && app.startup_complete =>
                                {
                                    match app.flip_queued_message_kind() {
                                        QueuedKindFlip::Promoted => {
                                            app.push_system_message(tr!(app, "queue-promoted"))
                                        }
                                        QueuedKindFlip::Demoted => {
                                            app.push_system_message(tr!(app, "queue-demoted"))
                                        }
                                        QueuedKindFlip::NobodyListening => app
                                            .push_system_message(tr!(app, "queue-cannot-promote")),
                                        QueuedKindFlip::Nothing => {}
                                    }
                                }
                                (KeyCode::Up, KeyModifiers::CONTROL) => {
                                    app.scroll_up_by(1);
                                }
                                (KeyCode::Down, KeyModifiers::CONTROL) => {
                                    app.scroll_down_by(1);
                                }
                                (KeyCode::Up, _) => {
                                    // The profile form's selectors answer the
                                    // arrows before anything below: a filter
                                    // narrows a list, and ↑/↓ walk it.
                                    if app.agent_new_move_highlight(-1) {
                                        continue;
                                    }
                                    if app.handle_task_models_key(key) {
                                        continue;
                                    }
                                    if app.move_swarm_spawn_cursor(-1) {
                                        continue;
                                    } else if app.move_model_picker_selection(-1) {
                                        continue;
                                    } else if app.move_effort_picker_selection(-1) {
                                        continue;
                                    } else if app.move_provider_picker_selection(-1) {
                                        continue;
                                    } else if app.move_session_picker_selection(-1) {
                                        continue;
                                    } else if app.move_sync_selection(-1) {
                                        continue;
                                    } else if app.move_mcp_picker_selection(-1) {
                                        continue;
                                    } else if app.move_theme_picker_selection(-1) {
                                        continue;
                                    } else if app.move_rewind_picker_selection(-1) {
                                        continue;
                                    } else if app.move_remote_prompt(-1) {
                                        continue;
                                    } else if app.move_peer_held(-1) {
                                        continue;
                                    } else if app.move_tools_selection(-1) {
                                        continue;
                                    } else if app.move_agents_list_selection(-1) {
                                        continue;
                                    } else if app.move_help_selection(-1) {
                                        continue;
                                    } else if app.mention_popup_selected.is_some() {
                                        let mentions = app.filtered_mentions();
                                        if !mentions.is_empty() {
                                            let cur = app.mention_popup_selected.unwrap_or(0);
                                            app.mention_popup_selected = Some(if cur == 0 {
                                                mentions.len() - 1
                                            } else {
                                                cur - 1
                                            });
                                        }
                                    } else if app.command_menu_selected.is_some() {
                                        let filtered = app.filtered_commands();
                                        if !filtered.is_empty() {
                                            let cur = app.command_menu_selected.unwrap_or(0);
                                            app.command_menu_selected = Some(if cur == 0 {
                                                filtered.len() - 1
                                            } else {
                                                cur - 1
                                            });
                                        }
                                    } else if app.mode_menu_selected.is_some() {
                                        let cur = app.mode_menu_selected.unwrap_or(0);
                                        let mode_count =
                                            crate::tui::session_mode::PICKER_MODES.len();
                                        app.mode_menu_selected =
                                            Some(if cur == 0 { mode_count - 1 } else { cur - 1 });
                                    } else if app.prompt_has_keyboard() {
                                        // The prompt owns the keyboard: arrows
                                        // walk its options. While it does not —
                                        // it appeared mid-sentence and is still
                                        // waiting — they move the message's own
                                        // cursor below, like any other key.
                                        if let Some(question) = app
                                            .active_session_mut()
                                            .and_then(|s| s.pending_user_question.as_mut())
                                        {
                                            let total = question.options.len()
                                                + if question.allow_freeform { 1 } else { 0 };
                                            if total > 0 {
                                                let cur = question.selected_option.unwrap_or(0);
                                                question.selected_option =
                                                    Some(if cur == 0 { total - 1 } else { cur - 1 });
                                            }
                                        } else if app.deny_input.is_none() {
                                            // Navigate approval options
                                            app.approval_selected = if app.approval_selected == 0 {
                                                2
                                            } else {
                                                app.approval_selected - 1
                                            };
                                        }
                                    } else {
                                        app.arrow_up_fallback(key.kind);
                                    }
                                }
                                (KeyCode::PageUp, _) => {
                                    if !app.move_help_selection(-10) {
                                        let pages = app
                                            .modal
                                            .as_ref()
                                            .map(|modal| crate::tui::modals::keys::modal_keys(modal).pages)
                                            .unwrap_or(false);
                                        if pages {
                                            app.scroll_up_by(app.modal_scroll_step().saturating_mul(2));
                                        } else {
                                            app.smooth_page_up();
                                        }
                                    }
                                }
                                (KeyCode::Down, _) => {
                                    if app.agent_new_move_highlight(1) {
                                        continue;
                                    }
                                    if app.handle_task_models_key(key) {
                                        continue;
                                    }
                                    if app.move_swarm_spawn_cursor(1) {
                                        continue;
                                    } else if app.move_model_picker_selection(1) {
                                        continue;
                                    } else if app.move_effort_picker_selection(1) {
                                        continue;
                                    } else if app.move_provider_picker_selection(1) {
                                        continue;
                                    } else if app.move_session_picker_selection(1) {
                                        continue;
                                    } else if app.move_sync_selection(1) {
                                        continue;
                                    } else if app.move_mcp_picker_selection(1) {
                                        continue;
                                    } else if app.move_theme_picker_selection(1) {
                                        continue;
                                    } else if app.move_rewind_picker_selection(1) {
                                        continue;
                                    } else if app.move_peer_held(1) {
                                        continue;
                                    } else if app.move_tools_selection(1) {
                                        continue;
                                    } else if app.move_agents_list_selection(1) {
                                        continue;
                                    } else if app.move_help_selection(1) {
                                        continue;
                                    } else if app.mention_popup_selected.is_some() {
                                        let mentions = app.filtered_mentions();
                                        if !mentions.is_empty() {
                                            let cur = app.mention_popup_selected.unwrap_or(0);
                                            app.mention_popup_selected = Some((cur + 1) % mentions.len());
                                        }
                                    } else if app.command_menu_selected.is_some() {
                                        let filtered = app.filtered_commands();
                                        if !filtered.is_empty() {
                                            let cur = app.command_menu_selected.unwrap_or(0);
                                            app.command_menu_selected = Some((cur + 1) % filtered.len());
                                        }
                                    } else if app.mode_menu_selected.is_some() {
                                        let cur = app.mode_menu_selected.unwrap_or(0);
                                        let mode_count =
                                            crate::tui::session_mode::PICKER_MODES.len();
                                        app.mode_menu_selected = Some((cur + 1) % mode_count);
                                    } else if app.prompt_has_keyboard() {
                                        // Same rule as Up: the prompt walks its
                                        // options only once it owns the keyboard.
                                        if let Some(question) = app
                                            .active_session_mut()
                                            .and_then(|s| s.pending_user_question.as_mut())
                                        {
                                            let total = question.options.len()
                                                + if question.allow_freeform { 1 } else { 0 };
                                            if total > 0 {
                                                let cur = question.selected_option.unwrap_or(0);
                                                question.selected_option = Some((cur + 1) % total);
                                            }
                                        } else if app.deny_input.is_none() {
                                            // Navigate approval options
                                            app.approval_selected = (app.approval_selected + 1) % 3;
                                        }
                                    } else {
                                        app.arrow_down_fallback(key.kind);
                                    }
                                }
                                (KeyCode::PageDown, _) => {
                                    if !app.move_help_selection(10) {
                                        let pages = app
                                            .modal
                                            .as_ref()
                                            .map(|modal| crate::tui::modals::keys::modal_keys(modal).pages)
                                            .unwrap_or(false);
                                        if pages {
                                            app.scroll_down_by(app.modal_scroll_step().saturating_mul(2));
                                        } else {
                                            app.smooth_page_down();
                                        }
                                    }
                                }
                                // Ctrl+Shift+N = new session
                                (KeyCode::Char('N'), modifiers)
                                    if modifiers.contains(KeyModifiers::CONTROL)
                                        && modifiers.contains(KeyModifiers::SHIFT)
                                        && app.modal.is_none() =>
                                {
                                    app.new_session();
                                }
                                // Alt+W — toggle between Coordinator and SubAgents view
                                (KeyCode::Char('w'), modifiers)
                                    if modifiers.contains(KeyModifiers::ALT)
                                        && app.modal.is_none()
                                        && app.has_subagents() =>
                                {
                                    app.sub_agent_view = match &app.sub_agent_view {
                                        SubAgentView::Coordinator => {
                                            // The grid renders only LIVE members; entering
                                            // it with none running would show an empty view
                                            // that immediately collapses back — skip instead.
                                            let first = app.live_sub_agents_ordered().into_iter().next();
                                            match first {
                                                Some(first) => {
                                                    app.sub_agent_focus = Some(first.clone());
                                                    app.active_session_id = Some(first);
                                                    SubAgentView::SubAgents
                                                }
                                                None => SubAgentView::Coordinator,
                                            }
                                        }
                                        _ => {
                                            app.return_to_sub_agent_parent();
                                            SubAgentView::Coordinator
                                        }
                                    };
                                }
                                _ => {}
                            }
                        }
                        Event::Paste(text) => {
                            // A burst still being held landed before it: the
                            // order the person typed is the order the composer
                            // sees (lote 159).
                            if app.flush_burst_now(&mut paste_burst) {
                                needs_redraw = true;
                            }
                            // A paste is an action, not a key: it reaches the
                            // same door as Ctrl+V and never a modal directly.
                            // A paste that came with its text is applied right
                            // here; one that came empty has an image to read,
                            // and that read is the slow half (lote 138).
                            let action = keymap::InputAction::PasteText(text);
                            if paste_desk.ask(&action, Instant::now()) {
                                if !app.paste_in_flight() {
                                    app.paste_started(Instant::now());
                                }
                            } else {
                                let mut clipboard = paste::SystemClipboard;
                                app.apply_input_action(action, &mut clipboard);
                            }
                        }
                        Event::Mouse(mouse) => match mouse.kind {
                            MouseEventKind::ScrollUp => {
                                if !app.wheel_modal_list(-3) {
                                    // P7d — wheel-under-cursor dispatch.
                                    // Fall back to the active session's
                                    // smooth scroll when the cursor
                                    // isn't over a swarm panel or a
                                    // picker (those handle their own
                                    // scrolling).
                                    app.wheel_scroll_under_cursor(mouse.column, mouse.row, -3);
                                }
                            }
                            MouseEventKind::ScrollDown => {
                                if !app.wheel_modal_list(3) {
                                    app.wheel_scroll_under_cursor(mouse.column, mouse.row, 3);
                                }
                            }
                            MouseEventKind::Down(crossterm::event::MouseButton::Left) => {
                                if app.modal.is_none() {
                                    app.mouse_dragged = false;
                                    if app.begin_scrollbar_arrow_repeat(mouse.column, mouse.row) {
                                        continue;
                                    }
                                    if app.begin_scrollbar_drag(mouse.column, mouse.row) {
                                        app.drag_scrollbar_to(mouse.row);
                                        continue;
                                    }
                                    if app.selectable_chat_area.map_or(false, |area| {
                                        mouse.column >= area.x
                                            && mouse.column < area.x + area.width
                                            && mouse.row >= area.y
                                            && mouse.row < area.y + area.height
                                    }) {
                                        // P10a — store the click in
                                        // content-space so the
                                        // selection survives
                                        // scrolling. The
                                        // `content_line` is the
                                        // visual row index including
                                        // wrapping: row 0 is the
                                        // first wrapped line of the
                                        // transcript.
                                        let session_id = app
                                            .active_session_id
                                            .clone()
                                            .unwrap_or_default();
                                        let content_line = (mouse.row
                                            as usize)
                                            .saturating_sub(
                                                app.selectable_chat_area
                                                    .map_or(0, |a| a.y)
                                                    as usize,
                                            )
                                            // P12a — resolved (pin →
                                            // max_scroll), never the raw
                                            // usize::MAX sentinel.
                                            .saturating_add(
                                                app.resolved_scroll_offset()
                                            );
                                        let col = mouse.column.saturating_sub(
                                            app.selectable_chat_area
                                                .map_or(0, |a| a.x),
                                        );
                                        let p = crate::tui::models::SelectionPoint {
                                            session_id,
                                            content_line,
                                            col,
                                        };
                                        app.selection_anchor = Some(p.clone());
                                        app.selection_focus = Some(p);
                                        app.selection_text.clear();
                                        app.selection_autoscroll = None;
                                    } else {
                                        app.clear_selection();
                                    }
                                }
                            }
                            MouseEventKind::Drag(crossterm::event::MouseButton::Left) => {
                                app.hover_pos = Some((mouse.column, mouse.row));
                                // P7c — scrollbar thumb drag wins over
                                // text selection: when the user grabs
                                // the thumb we route every Drag event
                                // through the proportional mapping and
                                // never let the selection auto-scroll
                                // code touch the transcript.
                                if app.scrollbar_drag.is_some() {
                                    app.drag_scrollbar_to(mouse.row);
                                    continue;
                                }
                                if let Some(area) = app.selectable_chat_area {
                                    if app.selection_anchor.is_some() && area.width > 0 && area.height > 0 {
                                        // P10a — focus is in content-space
                                        // too: clamp the screen row,
                                        // convert to content_line, and
                                        // keep the session_id so a switch
                                        // can drop the selection.
                                        let clamped_col = mouse
                                            .column
                                            .clamp(area.x, area.x + area.width.saturating_sub(1));
                                        let clamped_row = mouse
                                            .row
                                            .clamp(area.y, area.y + area.height.saturating_sub(1));
                                        let session_id = app
                                            .active_session_id
                                            .clone()
                                            .unwrap_or_default();
                                        let content_line = (clamped_row
                                            as usize)
                                            .saturating_sub(area.y as usize)
                                            // P12a — resolved, see the
                                            // Down arm above.
                                            .saturating_add(
                                                app.resolved_scroll_offset(),
                                            );
                                        let col = clamped_col.saturating_sub(area.x);
                                        app.selection_focus = Some(
                                            crate::tui::models::SelectionPoint {
                                                session_id,
                                                content_line,
                                                col,
                                            },
                                        );
                                        app.mouse_dragged = true;

                                        // Edge-scroll: if dragging near top/bottom of chat area, scroll
                                        const EDGE_ROWS: u16 = 3;
                                        if mouse.row <= area.y + EDGE_ROWS {
                                            app.begin_selection_autoscroll(
                                                crate::tui::models::SelectionAutoscroll::Up,
                                            );
                                        } else if mouse.row
                                            >= area.y + area.height.saturating_sub(EDGE_ROWS + 1)
                                        {
                                            app.begin_selection_autoscroll(
                                                crate::tui::models::SelectionAutoscroll::Down,
                                            );
                                        } else {
                                            app.stop_selection_autoscroll();
                                        }
                                    }
                                }
                            }
                            MouseEventKind::Moved => {
                                // P7a — track the cursor globally. Modal
                                // hover (existing) still runs; we also
                                // remember the position so renderers
                                // can light up interactive elements
                                // (P7b) and the wheel arm can dispatch
                                // by position (P7d). Throttle the
                                // redraw by IDENTITY (only redraw when
                                // the target changes) — the run loop
                                // compares the last hover position to
                                // the new one and only sets
                                // `needs_redraw` if they differ.
                                let prev = app.hover_pos;
                                app.hover_pos = Some((mouse.column, mouse.row));
                                let target_changed = prev != app.hover_pos;
                                // The pointer steers a modal's highlight only once
                                // it has actually MOVED, and until a key is pressed
                                // again: a list that scrolls or refilters under a
                                // pointer at rest must not drag the highlight along.
                                if target_changed && app.modal.is_some() {
                                    app.modal_pointer = true;
                                }
                                if target_changed
                                    && app.modal.is_some()
                                    && app.modal_pointer
                                    && app.handle_modal_hover(mouse.column, mouse.row)
                                {
                                    // The highlight changed: that is the answer to
                                    // the pointer, so it is drawn at the input rate
                                    // (60/s) and not at the idle-hover rate (25/s).
                                    // It fires per ROW crossed, not per cell.
                                    needs_redraw = true;
                                }
                                // A prompt in the chat highlights the option under
                                // the pointer as well, and only once it has moved:
                                // the keyboard keeps the highlight otherwise.
                                if target_changed
                                    && app.modal.is_none()
                                    && app.handle_prompt_hover(mouse.column, mouse.row)
                                {
                                    needs_redraw = true;
                                }
                                // With a modal open nothing behind it reacts to the
                                // pointer, and its own highlight is handled above:
                                // a full frame per cell crossed would redraw the
                                // whole transcript under the modal for nothing.
                                if target_changed && app.modal.is_none() {
                                    // `hover_dirty`, not `needs_redraw`: this
                                    // fires once per cell the pointer crosses,
                                    // and asking for an immediate full redraw
                                    // each time is what made the interface
                                    // crawl under the mouse on Windows.
                                    hover_dirty = true;
                                }
                            }
                            MouseEventKind::Up(crossterm::event::MouseButton::Left) => {
                                if app.stop_scrollbar_arrow_repeat() {
                                    app.mouse_dragged = false;
                                    continue;
                                }
                                // P7c — releasing the scrollbar thumb
                                // ends the drag; don't fall through to
                                // the click handler (which would
                                // otherwise re-trigger a focus or
                                // selection).
                                if app.scrollbar_drag.take().is_some() {
                                    app.scrollbar_drag_session = None;
                                    app.mouse_dragged = false;
                                    continue;
                                }
                                if app.mouse_dragged {
                                    if app.selection_anchor != app.selection_focus {
                                        app.pending_selection_copy = true;
                                    } else {
                                        app.clear_selection();
                                    }
                                    app.stop_selection_autoscroll();
                                } else {
                                    app.clear_selection();
                                    // Ctrl+click over a marker or a chip hands
                                    // the file to the system's own program
                                    // (lote 152). A terminal that follows the
                                    // OSC 8 link itself never gets here — it
                                    // answers the click before we see it — and
                                    // one that does not gets this. Anywhere
                                    // else the click is the plain one it always
                                    // was.
                                    let ctrl = mouse.modifiers.contains(KeyModifiers::CONTROL);
                                    if ctrl && app.open_with_system_at(mouse.column, mouse.row) {
                                        // The footer may now be saying why it
                                        // did not open.
                                        needs_redraw = true;
                                    } else {
                                        app.handle_click(mouse.column, mouse.row);
                                    }
                                }
                                app.mouse_dragged = false;
                            }
                            _ => {}
                        },
                        Event::FocusGained => {
                            app.terminal_focused = true;
                        }
                        Event::FocusLost => {
                            app.terminal_focused = false;
                            // The microphone is not something to leave open in a
                            // window nobody is typing in (lote 185): the keys
                            // leave with the focus, so the ear goes too.
                            if app.stop_dictation_on_focus_lost() {
                                needs_redraw = true;
                            }
                        }
                        Event::Resize(_, _) => {
                            // Terminal::draw() calls autoresize() internally (re-reads the
                            // backend size and adjusts its buffers), so nothing else is
                            // needed here — but without this arm, Resize fell into the
                            // catch-all below and never triggered a redraw. The next frame
                            // then rendered with the PREVIOUS frame's layout/cached widths
                            // (e.g. last_input_available_width), corrupting the UI until
                            // some unrelated event happened to force a redraw.
                            needs_redraw = true;
                        }
                        _ => {}
                    }
                }
            }
            _ = tokio::time::sleep(timeout_duration) => {}
        }
    }
}
