use super::input_trace::InputTrace;
use super::*;
use crate::tr;
use crossterm::event::KeyEvent;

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

/// A key event that is only a modifier going down (Ctrl, Shift, Alt, AltGr…).
/// With REPORT_ALL_KEYS_AS_ESCAPE_CODES the terminal sends these as keys of
/// their own, and treating them as "some other key" cleared the chat selection
/// the instant Ctrl went down — so the C of Ctrl+C found nothing to copy.
fn is_modifier_only(key: &KeyEvent) -> bool {
    matches!(key.code, KeyCode::Modifier(_))
}

/// How long the hands must be off the keys before a prompt that appeared
/// mid-sentence takes the keyboard.
///
/// Was 500 ms and is not enough. A person typing a message does not pause for
/// half a second at a keystroke often enough for the prompt to catch them
/// between words, so they kept approving with a keystroke they meant for the
/// message. Two seconds is past the gap between any two words in a sentence
/// somebody is actively typing.
const PROMPT_QUIET: Duration = Duration::from_secs(2);

/// Whether a key may act on a pending approval or ask_user prompt.
///
/// Three things were wrong with this, all of them visible in daily use.
///
/// 1. It also required `now - shown_at >= QUIET`, so EVERY prompt waited —
///    including one that appeared while nobody was typing, which is the common
///    case and had no reason to wait at all.
/// 2. It was only ever evaluated when a key arrived. A prompt that appeared
///    while somebody was mid-sentence stayed unarmed after they had finished
///    typing and had sat still for a minute, so the next key was treated as
///    still-typing and thrown away. That is the "I have to press the same key
///    several times" report. Arming is now ticked from the frame loop.
/// 3. It recomputed from scratch on every key, so a prompt that had armed went
///    back to unarmed on the very next keystroke. Arrows then stopped moving
///    the selection and the second press moved it twice, which is the "the up
///    and down arrows break it" half of the same report.
///
/// So: a prompt nobody interrupted is live immediately, an interrupted one
/// waits for the quiet to be measured from the LAST KEY rather than from when
/// the prompt showed up, and arming is sticky.
fn prompt_takes_key(
    now: Instant,
    shown_at: Option<Instant>,
    previous_key: Option<Instant>,
) -> bool {
    let Some(shown_at) = shown_at else {
        return false;
    };
    // Nobody was typing when it appeared, so there is nothing to wait for.
    match previous_key {
        None => true,
        Some(k) if k < shown_at => true,
        // Interrupted: the clock runs from the last key, not from `shown_at`.
        // Waiting from `shown_at` released the prompt WHILE they were still
        // typing, because a long message outlives the delay easily.
        Some(k) => now.saturating_duration_since(k) >= PROMPT_QUIET,
    }
}

/// The arming decision, with stickiness in one place.
///
/// Kept separate from `prompt_takes_key` so both call sites — the frame loop
/// and the key handler — cannot drift apart, and so the stickiness is testable
/// on its own rather than only observable by pressing arrows at a TUI.
fn prompt_arm(
    armed: bool,
    now: Instant,
    shown_at: Option<Instant>,
    previous_key: Option<Instant>,
) -> bool {
    armed || prompt_takes_key(now, shown_at, previous_key)
}

#[cfg(test)]
mod prompt_guard_tests {
    use super::*;

    /// The two cases that produced the report: a prompt nobody interrupted is
    /// live at once, and an interrupted one needs no nudge to release.
    #[test]
    fn an_uninterrupted_prompt_is_live_immediately() {
        let t0 = Instant::now();
        let ms = |n| t0 + Duration::from_millis(n);
        // No prompt: nothing to arm.
        assert!(!prompt_takes_key(ms(5), None, None));
        // Shown, and the person's hands were already off the keys.
        assert!(
            prompt_takes_key(ms(5), Some(ms(0)), None),
            "nobody was typing: no delay to pay"
        );
        // Their last key landed BEFORE the prompt appeared.
        assert!(
            prompt_takes_key(ms(5), Some(ms(10)), Some(ms(4))),
            "typing had already stopped when it appeared"
        );
    }

    #[test]
    fn an_interrupted_prompt_waits_for_quiet_measured_from_the_last_key() {
        let t0 = Instant::now();
        let ms = |n| t0 + Duration::from_millis(n);
        // Appeared at 0 while they were typing; last key at 1950.
        let shown = Some(ms(0));
        // Still typing.
        assert!(!prompt_takes_key(ms(1000), shown, Some(ms(950))));
        assert!(!prompt_takes_key(ms(1900), shown, Some(ms(1850))));
        // Quiet for two seconds from the last key — armed, and no key needed.
        assert!(prompt_takes_key(ms(3900), shown, Some(ms(1900))));
    }

    /// The clock runs from the last key, not from when the prompt appeared.
    /// Measuring from the prompt released it in the middle of a long message,
    /// because a message being typed easily outlives the delay.
    #[test]
    fn a_long_message_does_not_release_the_prompt_halfway_through() {
        let t0 = Instant::now();
        let ms = |n| t0 + Duration::from_millis(n);
        // Prompt at 0. They type for 30 seconds. At 10s the old rule (two
        // seconds after the prompt appeared) would have released the prompt
        // mid-word.
        assert!(
            !prompt_takes_key(ms(10_000), Some(ms(0)), Some(ms(9_950))),
            "two seconds after the prompt is not two seconds after the last key"
        );
        assert!(prompt_takes_key(ms(12_000), Some(ms(0)), Some(ms(10_000))));
    }

    /// The old rule recomputed per key, so arming did not survive the next
    /// keystroke and arrows stopped moving the selection.
    #[test]
    fn arming_sticks_once_the_clock_has_been_quiet() {
        let t0 = Instant::now();
        let ms = |n| t0 + Duration::from_millis(n);
        let shown = Some(ms(0));
        // Still typing: unarmed.
        assert!(!prompt_arm(false, ms(100), shown, Some(ms(50))));
        // Quiet for two seconds from the last key (last key at 100, now 2100):
        // armed, and no key needed — this is the frame-loop tick firing alone.
        assert!(prompt_arm(false, ms(2100), shown, Some(ms(100))));
        // A hair short of it, and it is still somebody's turn to type.
        assert!(!prompt_arm(false, ms(2099), shown, Some(ms(100))));
        // The next keystroke 30 ms later must NOT disarm it. Without this,
        // one arrow press moved the selection and the second moved it again,
        // which is the "up and down arrows break it" report.
        assert!(prompt_arm(true, ms(2130), shown, Some(ms(2100))));
        // Nor does an unrelated later prompt pending a moment ago.
        assert!(prompt_arm(true, ms(60_000), shown, Some(ms(59_999))));
    }

    #[test]
    fn a_disarmed_prompt_arms_itself_with_no_key_at_all() {
        let t0 = Instant::now();
        let ms = |n| t0 + Duration::from_millis(n);
        let shown = Some(ms(0));
        // Simulate the frames the loop would have run after the person stopped
        // typing, with nobody touching the keyboard.
        let mut armed = false;
        for ms_elapsed in [500, 1000, 1500, 1999, 2000] {
            armed = prompt_arm(armed, ms(ms_elapsed), shown, Some(ms(0)));
        }
        assert!(
            armed,
            "two seconds of quiet must release the prompt with no keypress"
        );
    }

    #[test]
    fn prompt_guard_keeps_the_original_case_fixed() {
        let t0 = Instant::now();
        let ms = |n| t0 + Duration::from_millis(n);
        // The original bug: a letter typed after the prompt appeared went into
        // a free-form answer. Still must not.
        assert!(!prompt_takes_key(ms(1000), Some(ms(0)), Some(ms(950))));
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

#[cfg(test)]
mod key_repeat_tests {
    use super::repeat_keeps_acting;
    use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

    fn held(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
        let mut key = KeyEvent::new(code, modifiers);
        key.kind = KeyEventKind::Repeat;
        key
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

/// Pastes that arrive as a stream of key presses instead of one paste event.
///
/// On Windows crossterm reads the console API, which never reports bracketed
/// paste: pasted text comes in as very fast key presses and every line break
/// as Enter, so each line was sent as its own message. Nobody types three
/// characters under 8 ms apart; once that happens, an Enter inside the burst
/// (or shortly after it) is a line break, not "send". Same idea as Codex's
/// paste-burst detection, written for Blazer.
#[derive(Default)]
struct PasteBurst {
    last_char_at: Option<Instant>,
    fast_chars: u16,
    newline_until: Option<Instant>,
}

impl PasteBurst {
    const CHAR_INTERVAL: Duration = Duration::from_millis(8);
    const MIN_FAST_CHARS: u16 = 3;
    const ENTER_WINDOW: Duration = Duration::from_millis(120);

    fn classify(&mut self, key: KeyEvent, now: Instant) -> KeyEvent {
        match key.code {
            KeyCode::Char(_)
                if !key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                let fast = self
                    .last_char_at
                    .is_some_and(|last| now.saturating_duration_since(last) <= Self::CHAR_INTERVAL);
                self.fast_chars = if fast { self.fast_chars.saturating_add(1) } else { 1 };
                self.last_char_at = Some(now);
                if self.fast_chars >= Self::MIN_FAST_CHARS || self.in_window(now) {
                    self.newline_until = Some(now + Self::ENTER_WINDOW);
                }
                key
            }
            KeyCode::Enter if key.modifiers == KeyModifiers::NONE && self.in_window(now) => {
                self.newline_until = Some(now + Self::ENTER_WINDOW);
                self.last_char_at = Some(now);
                KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT)
            }
            _ => {
                self.fast_chars = 0;
                self.last_char_at = None;
                self.newline_until = None;
                key
            }
        }
    }

    fn in_window(&self, now: Instant) -> bool {
        self.newline_until.is_some_and(|until| now <= until)
    }
}

#[cfg(test)]
mod paste_burst_tests {
    use super::PasteBurst;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use std::time::{Duration, Instant};

    fn ch(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)
    }
    fn enter() -> KeyEvent {
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)
    }

    #[test]
    fn enter_inside_a_fast_burst_is_a_line_break() {
        let mut burst = PasteBurst::default();
        let t0 = Instant::now();
        for (i, c) in "hola".chars().enumerate() {
            burst.classify(ch(c), t0 + Duration::from_millis(i as u64));
        }
        let key = burst.classify(enter(), t0 + Duration::from_millis(5));
        assert_eq!(key.modifiers, KeyModifiers::SHIFT);
        // The next pasted line keeps the window open, and so does its Enter.
        for (i, c) in "adios".chars().enumerate() {
            burst.classify(ch(c), t0 + Duration::from_millis(6 + i as u64));
        }
        let key = burst.classify(enter(), t0 + Duration::from_millis(12));
        assert_eq!(key.modifiers, KeyModifiers::SHIFT);
    }

    #[test]
    fn enter_after_normal_typing_still_sends() {
        let mut burst = PasteBurst::default();
        let t0 = Instant::now();
        for (i, c) in "hola".chars().enumerate() {
            burst.classify(ch(c), t0 + Duration::from_millis(150 * i as u64));
        }
        let key = burst.classify(enter(), t0 + Duration::from_millis(700));
        assert_eq!(key.modifiers, KeyModifiers::NONE);
    }

    #[test]
    fn enter_well_after_a_paste_sends() {
        let mut burst = PasteBurst::default();
        let t0 = Instant::now();
        for (i, c) in "hola".chars().enumerate() {
            burst.classify(ch(c), t0 + Duration::from_millis(i as u64));
        }
        let key = burst.classify(enter(), t0 + Duration::from_millis(500));
        assert_eq!(key.modifiers, KeyModifiers::NONE);
    }

    #[test]
    fn two_quick_chars_are_not_a_paste() {
        let mut burst = PasteBurst::default();
        let t0 = Instant::now();
        burst.classify(ch('o'), t0);
        burst.classify(ch('k'), t0 + Duration::from_millis(3));
        let key = burst.classify(enter(), t0 + Duration::from_millis(6));
        assert_eq!(key.modifiers, KeyModifiers::NONE);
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

pub async fn run_app<B: Backend + std::io::Write>(
    terminal: &mut Terminal<B>,
    resume_session_id: Option<String>,
    // Whether the kitty keyboard enhancement protocol was actually pushed.
    // The input dump header records it: a key that never arrives as CSI-u is
    // usually explained by this being false.
    keyboard_enhancement_enabled: bool,
) -> Result<Option<String>>
where
    B::Error: Send + Sync + 'static,
{
    // One-time, idempotent: move legacy ~/.blazer/memory/skills → ~/.blazer/skills.
    migrate_legacy_global_skills();

    let mut app = App::new();
    let mut paste_burst = PasteBurst::default();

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
    let mut last_modal_was_image_preview = false;
    let mut last_terminal_title: Option<String> = None;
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

    let mut reader = crossterm::event::EventStream::new();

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

    #[cfg(windows)]
    let mut last_windows_raw_check = Instant::now();
    let mut last_backend_retry = Instant::now();

    loop {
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
                                app.fetch_memory_index().await;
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

        // Drain unified session events channel (all running agents)
        {
            let mut tagged: Vec<(String, AgentMessage)> = Vec::new();
            while let Ok(pair) = session_events_rx.try_recv() {
                tagged.push(pair);
            }
            if !tagged.is_empty() {
                needs_redraw = true;
            }
            for (session_id, msg) in tagged {
                app.handle_session_agent_message(&session_id, msg);
            }
        }

        // When an approval or ask_user prompt appears (and clears), for
        // `prompt_takes_key`.
        let prompt_pending = app
            .active_session()
            .is_some_and(|s| !s.pending_approvals.is_empty() || s.pending_user_question.is_some());
        match (prompt_pending, app.prompt_shown_at) {
            (true, None) => app.prompt_shown_at = Some(Instant::now()),
            (false, Some(_)) => app.prompt_shown_at = None,
            _ => {}
        }

        // Process approval option clicked via mouse
        if app.pending_approval_click.is_some() || app.pending_modal_click.is_some() {
            needs_redraw = true;
        }
        if let Some(opt) = app.pending_approval_click.take() {
            app.approval_selected = opt;
            match opt {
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

        if let Some(action) = app.pending_modal_click.take() {
            match action {
                ClickAction::SelectModelEntry(_) => {
                    let _ = app.confirm_model_picker().await;
                }
                ClickAction::SelectProviderEntry(_) => {
                    let _ = app.confirm_provider_picker().await;
                }
                ClickAction::SelectSessionEntry(_) => {
                    let _ = app.confirm_session_picker().await;
                }
                ClickAction::SyncSetPush => {
                    app.sync_set_action(crate::tui::app_sync_modal::SyncAction::Push);
                }
                ClickAction::SyncSetPull => {
                    app.sync_set_action(crate::tui::app_sync_modal::SyncAction::Pull);
                }
                ClickAction::SyncConfirm => {
                    app.sync_modal_advance_or_confirm().await;
                }
                _ => {}
            }
        }

        app.process_next_targeted_wake().await;
        let queue_len_before = app.command_queue.len();
        app.process_next_queued_command().await;
        if app.command_queue.len() != queue_len_before {
            needs_redraw = true;
        }
        if app.poll_recap_inbox() {
            needs_redraw = true;
        }
        if app.poll_probe_inbox() {
            needs_redraw = true;
        }
        if app.tick_price_refresh() {
            needs_redraw = true;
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
        // Arm a pending prompt from the clock, not from the next keystroke.
        //
        // This is the whole fix for "I have to press the same key several
        // times". The arm used to be computed only inside the key handler, so
        // once somebody had stopped typing the prompt was still — invisibly —
        // waiting for the next key, and that key was then treated as typing and
        // discarded. Waiting is now time-based and the prompt releases itself
        // two seconds after the hands stop, whether or not a key ever arrives.
        //
        // Cheap: one clock read and a comparison per frame, and only while a
        // prompt is actually pending.
        if prompt_arm(
            app.prompt_armed,
            Instant::now(),
            app.prompt_shown_at,
            app.last_key_at,
        ) != app.prompt_armed
        {
            app.prompt_armed = true;
            needs_redraw = true;
        }
        if app.tick_selection_autoscroll() {
            needs_redraw = true;
        }
        if app.tick_scrollbar_arrow_repeat() {
            needs_redraw = true;
        }
        let wants_anim = app.wants_animation_frame();

        // Streaming: throttle to 100ms to avoid flicker on fast token streams.
        // Idle: only redraw when something changed (input, agent msg, etc.) or
        //       once per second to keep the status-bar clock current.
        let is_streaming = app
            .active_session()
            .and_then(|s| s.streaming_response.as_ref())
            .is_some();
        // Cursor blink: toggle phase on a ~530ms wall-clock cadence (independent of
        // redraw rate). When idle, force a redraw on each phase flip so the input
        // cursor actually blinks instead of sitting as a static block.
        let blink_on = (start_time.elapsed().as_millis() / 530) % 2 == 0;
        if blink_on != app.cursor_blink_on {
            app.cursor_blink_on = blink_on;
            if !is_streaming {
                needs_redraw = true;
            }
        }
        let should_draw = if wants_anim {
            // Covers streaming too (shimmer wants frames while generating).
            last_draw_time.elapsed() >= Duration::from_millis(animation::ANIM_FRAME_MS)
        } else if is_streaming {
            last_draw_time.elapsed() >= Duration::from_millis(100)
        } else {
            // Input is capped at 60 redraws/s so a terminal that sends paste
            // as individual key events cannot force one full frame per char.
            (needs_redraw && last_draw_time.elapsed() >= INPUT_REDRAW_MIN)
                || (hover_dirty
                    && last_draw_time.elapsed() >= Duration::from_millis(animation::ANIM_FRAME_MS))
                || last_draw_time.elapsed() >= Duration::from_millis(1000)
        };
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
                let drawn = terminal.draw(|f| render::ui(f, &mut app)).map(|_| ());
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
                if trace_window_started.elapsed() >= Duration::from_secs(5) {
                    trace_frame_ms.sort_unstable();
                    let count = trace_frame_ms.len();
                    let p50 = trace_frame_ms[(count - 1) / 2];
                    let p95 = trace_frame_ms[(count - 1) * 95 / 100];
                    let max = trace_frame_ms[count - 1];
                    let messages = app.active_session().map_or(0, |s| s.messages.len());
                    let sections = crate::tui::render::section_timings();
                    let (chat_hits, chat_misses, chat_uncacheable) =
                        crate::tui::render::take_chat_cache_counts();
                    tracing::info!(
                        target: "blazer::render",
                        chat_hits,
                        chat_misses,
                        chat_uncacheable,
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
                    trace_window_started = Instant::now();
                }
            }
            last_draw_time = Instant::now();
            needs_redraw = false;
            hover_dirty = false;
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

        // Poll SuperShell events — auto-wake agent when a shell is blocking and we're idle
        loop {
            match supershell_event_rx.try_recv() {
                Ok(blazer_core::tools::SuperShellEvent::StdinBlocking {
                    shell_id,
                    prompt_hint,
                }) => {
                    needs_redraw = true;
                    app.push_system_message(
                        i18n::t(
                            &app.lang,
                            "supershell-waiting",
                            &[("id", &shell_id), ("prompt", &prompt_hint)],
                        )
                        .to_string(),
                    );
                    if matches!(app.status, AppStatus::Ready) {
                        // Set a non-empty trigger so handle_submit doesn't early-return.
                        // The agent will also see the injection from tool_injection_rx.
                        let trigger = format!(
                            "[SuperShell '{}' is waiting for input. Prompt: '{}'. Use SuperShellWrite to respond or ask the user.]",
                            shell_id, prompt_hint
                        );
                        if let Some(s) = app.active_session_mut() {
                            if s.input.trim().is_empty() {
                                s.input = trigger;
                            }
                        }
                        app.handle_submit().await;
                    }
                }
                Ok(blazer_core::tools::SuperShellEvent::WatchPatternMatched {
                    shell_id,
                    pattern,
                    matched_line,
                }) => {
                    needs_redraw = true;
                    app.push_system_message(
                        i18n::t(
                            &app.lang,
                            "shell-watch-matched",
                            &[
                                ("id", &shell_id),
                                ("pattern", &pattern),
                                ("line", &matched_line),
                            ],
                        )
                        .to_string(),
                    );
                    if matches!(app.status, AppStatus::Ready) {
                        // Active wake-up: nudge the agent so it reacts to the match.
                        let trigger = format!(
                            "[SuperShell '{}' matched watch pattern '{}'. Matched line: '{}'. React as needed (inspect output, respond, or continue).]",
                            shell_id, pattern, matched_line
                        );
                        if let Some(s) = app.active_session_mut() {
                            if s.input.trim().is_empty() {
                                s.input = trigger;
                            }
                        }
                        app.handle_submit().await;
                    }
                }
                Ok(blazer_core::tools::SuperShellEvent::Exited {
                    shell_id,
                    exit_code,
                }) => {
                    app.push_system_message(
                        i18n::t(
                            &app.lang,
                            "shell-exited",
                            &[("id", &shell_id), ("code", &exit_code)],
                        )
                        .to_string(),
                    );
                }
                Ok(blazer_core::tools::SuperShellEvent::Spawned { .. }) => {
                    // No TUI action needed on shell spawn; handled by the agent internally.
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

        let is_streaming = app
            .active_session()
            .and_then(|s| s.streaming_response.as_ref())
            .is_some();

        let mut timeout_duration = if !app.startup_complete {
            Duration::from_millis(100)
        } else if wants_anim {
            Duration::from_millis(animation::ANIM_FRAME_MS)
        } else if is_streaming {
            Duration::from_millis(100)
        } else {
            Duration::from_millis(250)
        };
        if needs_redraw && !wants_anim && !is_streaming {
            timeout_duration =
                timeout_duration.min(INPUT_REDRAW_MIN.saturating_sub(last_draw_time.elapsed()));
        }
        if hover_dirty && !wants_anim && !is_streaming {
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
                    res = session_events_rx.recv() => {
                        if let Some((session_id, msg)) = res {
                            app.handle_session_agent_message(&session_id, msg);
                            needs_redraw = true;
                        }
                    }
                    res = supershell_event_rx.recv() => {
                        if let Ok(evt) = res {
                            needs_redraw = true;
                            match evt {
                                blazer_core::tools::SuperShellEvent::StdinBlocking { shell_id, prompt_hint } => {
                                    app.push_system_message(
                                        i18n::t(&app.lang, "supershell-waiting", &[("id", &shell_id), ("prompt", &prompt_hint)]).to_string(),
                                    );
                                    if matches!(app.status, AppStatus::Ready) {
                                        let trigger = format!(
                                            "[SuperShell '{}' is waiting for input. Prompt: '{}'. Use SuperShellWrite to respond or ask the user.]",
                                            shell_id, prompt_hint
                                        );
                                        if let Some(s) = app.active_session_mut() {
                                            if s.input.trim().is_empty() {
                                                s.input = trigger;
                                            }
                                        }
                                        app.handle_submit().await;
                                    }
                                }
                                blazer_core::tools::SuperShellEvent::WatchPatternMatched { shell_id, pattern, matched_line } => {
                                    app.push_system_message(i18n::t(&app.lang, "shell-watch-matched", &[
                                        ("id", &shell_id),
                                        ("pattern", &pattern),
                                        ("line", &matched_line),
                                    ]).to_string());
                                    if matches!(app.status, AppStatus::Ready) {
                                        let trigger = format!(
                                            "[SuperShell '{}' matched watch pattern '{}'. Matched line: '{}'. React as needed (inspect output, respond, or continue).]",
                                            shell_id, pattern, matched_line
                                        );
                                        if let Some(s) = app.active_session_mut() {
                                            if s.input.trim().is_empty() {
                                                s.input = trigger;
                                            }
                                        }
                                        app.handle_submit().await;
                                    }
                                }
                                blazer_core::tools::SuperShellEvent::Exited { shell_id, exit_code } => {
                                    app.push_system_message(
                                        i18n::t(&app.lang, "shell-exited", &[("id", &shell_id), ("code", &exit_code)]).to_string(),
                                    );
                                }
                                blazer_core::tools::SuperShellEvent::Spawned { .. } => {}
                            }
                        }
                    }
                    maybe_evt = reader.next() => {
                        if let Some(Ok(evt)) = maybe_evt {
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
                            // A paste that arrived as keystrokes (no bracketed paste,
                            // e.g. Windows): its line breaks must not send the message.
                            let key = paste_burst.classify(key, Instant::now());
                            {
                                let now = Instant::now();
                                // Sticky: promotes unarmed -> armed, never back.
                                // Recomputing from scratch here is what made an
                                // armed prompt disarm on the next keystroke, so
                                // arrows stopped moving the selection.
                                app.prompt_armed = prompt_arm(
                                    app.prompt_armed,
                                    now,
                                    app.prompt_shown_at,
                                    app.last_key_at,
                                );
                                app.last_key_at = Some(now);
                            }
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
                                // Ctrl+D twice on the same row deletes a saved
                                // session, the way opencode does it. It has to
                                // be a modifier: the picker filters as you
                                // type, so a bare letter would be swallowed by
                                // the search box before it could ever mean
                                // "delete".
                                (KeyCode::Char('d'), KeyModifiers::CONTROL)
                                    if matches!(app.modal, Some(AppModal::SessionPicker(_))) =>
                                {
                                    if let Some((kind, message)) = app.session_picker_delete() {
                                        // A toast, not a chat message. This is
                                        // the state of an open modal: it must
                                        // be readable over that modal and gone
                                        // when it stops being true, neither of
                                        // which the transcript can do.
                                        app.raise_session_delete_toast(kind, message);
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
                                (KeyCode::Char('v'), modifiers)
                                    if modifiers.contains(KeyModifiers::CONTROL)
                                        && !modifiers.contains(KeyModifiers::SHIFT) =>
                                {
                                    // Route to provider picker API key step if active
                                    let in_api_key_step = matches!(
                                        app.modal.as_ref(),
                                        Some(AppModal::ProviderPicker(m)) if m.api_key_step.is_some()
                                    );
                                    if in_api_key_step {
                                        if let Some(text) = try_paste_from_clipboard() {
                                            if let Some(AppModal::ProviderPicker(modal)) =
                                                app.modal.as_mut()
                                            {
                                                if let Some(ref mut step) = modal.api_key_step {
                                                    step.input.insert_str(step.cursor, &text);
                                                    step.cursor += text.len();
                                                }
                                            }
                                        }
                                    } else if matches!(
                                        app.modal.as_ref(),
                                        Some(AppModal::ProviderCustom(_))
                                    ) {
                                        if let Some(text) = try_paste_from_clipboard() {
                                            app.provider_custom_paste_text(&text);
                                        }
                                    } else if app.modal.is_none() {
                                        // Smart paste: attach image if clipboard has image data, else paste text
                                        if clipboard_has_image() {
                                            if let Ok(path) = attach_image(None) {
                                                app.push_undo();
                                                app.attach_image_at_cursor(path);
                                            }
                                        } else if let Some(text) = try_paste_from_clipboard() {
                                            app.push_undo();
                                            app.insert_text_at_cursor(&text);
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
                                (code, modifiers)
                                    if is_recover_queue_shortcut(code, modifiers)
                                        && app.modal.is_none() =>
                                {
                                    // Always answer: a silent no-op on an empty
                                    // queue read as "the shortcut is broken".
                                    if app.command_queue.is_empty() {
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
                                    // Writing «Otra respuesta» in the normal
                                    // box: Esc goes back to the options and
                                    // keeps the text for the next time. It
                                    // must not cancel the turn from here.
                                    if app.modal.is_none()
                                        && app.exit_pending_question_freeform()
                                    {
                                        continue;
                                    }
                                    if app.modal.is_some() {
                                        // Check if ProviderPicker has api_key_step open (dismiss step only)
                                        let was_api_step =
                                            if let Some(AppModal::ProviderPicker(m)) = app.modal.as_mut() {
                                                m.api_key_step.take().is_some()
                                            } else {
                                                false
                                            };
                                        if was_api_step {
                                            // Step closed, modal stays open
                                        } else if app.cancel_revert_picker() {
                                            // Revert picker handled Esc (back out of confirm or close)
                                        } else if let Some(AppModal::SwarmSpawnApproval(m)) = app.modal.clone() {
                                            let tool_id = m.tool_id.clone();
                                            let session_id = m.session_id.clone();
                                            app.modal = None;
                                            if let Some(s) = app.sessions.get(&session_id) {
                                                if let Some(tx) = &s.agent_host_tx {
                                                    let _ = tx.send(HostMessage::RejectTool { tool_id });
                                                }
                                            }
                                        } else if app.agent_delete_cancel() {
                                            // delete-confirm Esc → back to list, modal stays open
                                        } else if app.cancel_theme_picker() {
                                            // theme picker Esc → original theme restored
                                        } else if app.sync_modal_close_bind_picker() {
                                            // Bind-memory picker Esc → back to Target screen
                                        } else if matches!(app.modal, Some(AppModal::Help(_))) {
                                            if !app.close_help_detail() {
                                                app.modal = None;
                                            }
                                        } else if app.return_to_task_models_from_picker() {
                                            // Esc on a picker borrowed by /models:
                                            // one step back, choosing nothing.
                                        } else if app.handle_task_models_key(key) {
                                            // TaskModels Esc: save and close.
                                        } else {
                                            app.close_modal();
                                        }
                                        continue;
                                    }

                                    let is_running = app
                                        .active_session()
                                        .map_or(false, |s| s.agent_host_tx.is_some() || s.is_agent_running)
                                        || app.status == AppStatus::Generating
                                        || app.status == AppStatus::WaitingApproval
                                        || app.status == AppStatus::WaitingUserInput;
                                    if is_running {
                                        // In server mode, tell the server to stop generating
                                        // (local HostMessage::Cancel only stops a local agent).
                                        if crate::tui::utils::esc_should_send_ws_stop(
                                            &app.resolved_connection_mode_snapshot(),
                                            true,
                                        ) {
                                            if let Some(ws_tx) = app.server_ws_tx.clone() {
                                                if let Ok(json) =
                                                    serde_json::to_string(&ClientMessage::StopGeneration)
                                                {
                                                    let _ = ws_tx.send(WsMessage::Text(json.into()));
                                                }
                                            }
                                        }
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
                                        app.abandon_active_turn();
                                        // If «Otra respuesta» had borrowed the
                                        // composer, the parked draft comes back
                                        // with the cancelled turn.
                                        app.cancel_pending_user_question();
                                        app.deny_input = None;
                                        app.active_goal_objective = None;
                                        app.push_system_message(tr!(app, "generation-cancelled"));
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
                                            app.command_menu_selected = None;
                                            if let Some(s) = app.active_session_mut() {
                                                s.input.clear();
                                                s.input_cursor = 0;
                                            }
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
                                                None => {
                                                    if let Some(s) = app.active_session_mut() {
                                                        s.input.clear();
                                                        s.input_cursor = 0;
                                                    }
                                                }
                                            }
                                        } else {
                                            if let Some(s) = app.active_session_mut() {
                                                s.input.clear();
                                                s.input_cursor = 0;
                                            }
                                        }
                                    }
                                }

                                (KeyCode::Enter, modifiers)
                                    if modifiers == KeyModifiers::CONTROL
                                        && app.modal.is_none()
                                        && app.startup_complete =>
                                {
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
                                    } else {
                                        if let Some(s) = app.active_session_mut() {
                                            s.input = steer_msg;
                                            s.input_cursor = s.input.len();
                                        }
                                        app.handle_submit().await;
                                    }
                                    if let Some(s) = app.active_session_mut() {
                                        s.input.clear();
                                        s.input_cursor = 0;
                                    }
                                }
                                (KeyCode::Enter, KeyModifiers::SHIFT) => {
                                    if app.modal.is_none() && app.startup_complete {
                                        if let Some(s) = app.active_session_mut() {
                                            s.input.insert(s.input_cursor, '\n');
                                            s.input_cursor += 1;
                                        }
                                    }
                                }
                                (KeyCode::Enter, KeyModifiers::NONE) => {
                                    if app.modal.is_some() && app.startup_complete {
                                        if app.handle_chatgpt_key(key) {
                                            continue;
                                        }
                                        if app.handle_task_models_key(key) {
                                            continue;
                                        }
                                        if let Some(AppModal::ImagePreview(ref path)) = app.modal.clone() {
                                            open_image_externally(path);
                                            continue;
                                        }
                                        if app.confirm_model_picker().await {
                                            continue;
                                        }
                                        if matches!(app.modal.as_ref(), Some(AppModal::Help(_))) {
                                            // The help as a launcher: Enter
                                            // runs the highlighted command or
                                            // mode; anything that only
                                            // explains falls back to its
                                            // detail (as before).
                                            if !app.launch_selected_help_entry() {
                                                app.open_help_detail();
                                            }
                                            continue;
                                        }
                                        if app.confirm_effort_picker() {
                                            continue;
                                        }
                                        if matches!(
                                            app.modal.as_ref(),
                                            Some(AppModal::ProviderCustom(_))
                                        ) {
                                            app.provider_custom_save();
                                            continue;
                                        }
                                        if app.confirm_provider_picker().await {
                                            continue;
                                        }
                                        if app.confirm_session_picker().await {
                                            continue;
                                        }
                                        if app.confirm_mcp_action_picker().await {
                                            continue;
                                        }
                                        if app.confirm_mcp_registry_picker().await {
                                            continue;
                                        }
                                        if app.confirm_theme_picker() {
                                            continue;
                                        }
                                        if app.confirm_revert_picker() {
                                            continue;
                                        }
                                        if matches!(app.modal.as_ref(), Some(AppModal::AgentDeleteConfirm { .. })) {
                                            app.agent_delete_confirm();
                                            continue;
                                        }
                                        if matches!(app.modal.as_ref(), Some(AppModal::AgentNew(_))) {
                                            app.agent_new_save();
                                            continue;
                                        }
                                        if matches!(app.modal.as_ref(), Some(AppModal::Sync(_))) {
                                            app.sync_modal_advance_or_confirm().await;
                                            continue;
                                        }
                                        if matches!(app.modal.as_ref(), Some(AppModal::AgentsList(_))) {
                                            // Enter on a selected profile opens the in-TUI editor
                                            // (V4) — same as pressing [e].
                                            app.open_agent_edit_from_list_selected();
                                            continue;
                                        }
                                        if let Some(AppModal::SwarmSpawnApproval(_)) = app.modal {
                                            app.approve_swarm_spawn_modal();
                                            continue;
                                        }
                                    } else if app.startup_complete {
                                        if app.mention_popup_selected.is_some() {
                                            app.accept_mention();
                                        } else if let Some(selected) = app.command_menu_selected {
                                            let filtered = app.filtered_commands();
                                            if let Some(&cmd_idx) = filtered.get(selected) {
                                                let cmd_name = COMMANDS[cmd_idx].0;
                                                app.execute_or_queue_command(format!("/{}", cmd_name));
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
                                        } else if !app.prompt_armed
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
                                                // Submit deny with optional reason
                                                let reason = app.deny_input.take().unwrap_or_default();
                                                app.deny_input_cursor = 0;
                                                app.deny_pending_tool().await;
                                                if !reason.is_empty() {
                                                    app.command_queue.push(
                                                        QueuedCommand::UserMessage(
                                                            i18n::t(&app.lang, "tool-rejected", &[("reason", &reason)]).to_string(),
                                                        ),
                                                        CommandPriority::High,
                                                    );
                                                }

                                                // Abort current generation immediately so the
                                                // queued rejection takes effect. Shared with
                                                // steering — see `abandon_active_turn`, which
                                                // exists because these two had drifted apart.
                                                app.abandon_active_turn();
                                                app.push_system_message(tr!(app, "tool-rejected-stop"));
                                            } else {
                                                match app.approval_selected {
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
                                (KeyCode::Char('l' | 'L'), KeyModifiers::CONTROL) => {
                                    // Ctrl+L — the convention every terminal
                                    // program shares: repaint. Handled before
                                    // any modal/filter branch so it works from
                                    // wherever the drawing went wrong, which is
                                    // the only moment anyone reaches for it.
                                    app.request_full_repaint();
                                    needs_redraw = true;
                                    continue;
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
                                (KeyCode::Char(c), KeyModifiers::NONE | KeyModifiers::SHIFT) => {
                                    if app.startup_complete {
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
                                        // /revert confirmation step: 'y'/'Y' confirms, anything else
                                        // (besides Esc handled above) is swallowed so it doesn't leak
                                        // into the input field.
                                        let in_revert_confirm = matches!(
                                            app.modal.as_ref(),
                                            Some(AppModal::RevertPicker(m)) if m.confirming.is_some()
                                        );
                                        if in_revert_confirm {
                                            if c == 'y' || c == 'Y' {
                                                app.confirm_revert_picker();
                                            }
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
                                        // Swallow stray chars when revert picker (list) is open.
                                        if matches!(app.modal.as_ref(), Some(AppModal::RevertPicker(_))) {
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
                                        // Agents list: route action keys.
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
                                        if prompt_waiting && !app.prompt_armed && app.deny_input.is_none() {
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
                                                    app.approve_pending_tool();
                                                }
                                                '2' => {
                                                    app.approval_selected = 1;
                                                    let tool_name = app.active_session().and_then(|s| {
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
                                        // Open / update @ mention popup
                                        if c == '@' && app.command_menu_selected.is_none() {
                                            app.build_file_index();
                                            let mentions = app.filtered_mentions();
                                            app.mention_popup_selected =
                                                if mentions.is_empty() { None } else { Some(0) };
                                        } else if app.mention_popup_selected.is_some() {
                                            let input = app
                                                .active_session()
                                                .map_or(String::new(), |s| s.input.clone());
                                            if !input.contains('@') {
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
                                (KeyCode::Tab | KeyCode::BackTab, modifiers) => {
                                    let shift_tab = modifiers.contains(KeyModifiers::SHIFT)
                                        || matches!(key.code, KeyCode::BackTab);
                                    // Cycle agent form fields if AgentNew modal is open.
                                    if app.provider_custom_cycle_field(shift_tab) {
                                        continue;
                                    }
                                    if app.agent_new_cycle_field(shift_tab) {
                                        continue;
                                    }
                                    if app.sync_cycle_category() {
                                        continue;
                                    }
                                    if app.sync_toggle_list_focus() {
                                        continue;
                                    }
                                    // Tab opens the help detail — Enter was
                                    // taken by the launcher (2026-10-02).
                                    if app.open_help_detail() {
                                        continue;
                                    }
                                    // Toggle show/hide API key when in api_key_step
                                    if app.toggle_api_key_visibility() {
                                        continue;
                                    }
                                    if app.move_model_picker_selection(
                                        if shift_tab {
                                            -1
                                        } else {
                                            1
                                        },
                                    ) {
                                        continue;
                                    }
                                    if app.move_effort_picker_selection(if shift_tab { -1 } else { 1 })
                                    {
                                        continue;
                                    }
                                    if app.move_provider_picker_selection(
                                        if shift_tab {
                                            -1
                                        } else {
                                            1
                                        },
                                    ) {
                                        continue;
                                    }
                                    if app.move_session_picker_selection(
                                        if shift_tab {
                                            -1
                                        } else {
                                            1
                                        },
                                    ) {
                                        continue;
                                    }
                                    if app.move_revert_picker_selection(
                                        if shift_tab {
                                            -1
                                        } else {
                                            1
                                        },
                                    ) {
                                        continue;
                                    }
                                    if app.move_mcp_picker_selection(
                                        if shift_tab {
                                            -1
                                        } else {
                                            1
                                        },
                                    ) {
                                        continue;
                                    }
                                    // Complete selected slash command into the input field (keeps args editable)
                                    if let Some(sel) = app.command_menu_selected {
                                        let filtered = app.filtered_commands();
                                        if let Some(&cmd_idx) = filtered.get(sel) {
                                            let cmd_name = COMMANDS[cmd_idx].0;
                                            if let Some(s) = app.active_session_mut() {
                                                s.input = format!("/{} ", cmd_name);
                                                s.input_cursor = s.input.len();
                                            }
                                            app.command_menu_selected = None;
                                        }
                                    }
                                    if app.has_subagents() {
                                        match &app.sub_agent_view.clone() {
                                            SubAgentView::SubAgents => {
                                                if shift_tab {
                                                    // Shift+Tab in SubAgents → enter SubAgentFull cycling
                                                    let ids = app.sub_agents_ordered();
                                                    if let Some(first) = ids.into_iter().next() {
                                                        app.sub_agent_focus = Some(first.clone());
                                                        app.active_session_id = Some(first.clone());
                                                        app.sub_agent_view = SubAgentView::SubAgentFull(first.clone());
                                                        app.reset_global_token_counters_for_session_switch();
                                                        app.snap_session_to_end_if_fresh(&first);
                                                    }
                                                } else {
                                                    // Tab → move focus to next panel in grid.
                                                    // The grid renders only LIVE members, so
                                                    // cycle the same set — focusing a hidden
                                                    // (idle/finished) panel would highlight
                                                    // nothing.
                                                    let ids = app.live_sub_agents_ordered();
                                                    if !ids.is_empty() {
                                                        let current = app.sub_agent_focus.as_deref().unwrap_or("");
                                                        let pos = ids.iter().position(|id| id == current).unwrap_or(0);
                                                        let next = (pos + 1) % ids.len();
                                                        if let Some(next_id) = ids.get(next).cloned() {
                                                            app.sub_agent_focus = Some(next_id.clone());
                                                            app.active_session_id = Some(next_id.clone());
                                                            app.reset_global_token_counters_for_session_switch();
                                                            app.snap_session_to_end_if_fresh(&next_id);
                                                        }
                                                    }
                                                }
                                            }
                                            SubAgentView::SubAgentFull(current_id) => {
                                                if shift_tab {
                                                    // Shift+Tab → cycle to next SubAgentFull, or back to SubAgents
                                                    let ids = app.sub_agents_ordered();
                                                    let current_id = current_id.clone();
                                                    let pos = ids.iter().position(|id| *id == current_id).unwrap_or(0);
                                                    let next = pos + 1;
                                                    if next >= ids.len() {
                                                        // wrapped past end → back to grid
                                                        app.sub_agent_focus = Some(current_id);
                                                        app.sub_agent_view = SubAgentView::SubAgents;
                                                    } else {
                                                        let next_id = ids[next].clone();
                                                        app.sub_agent_focus = Some(next_id.clone());
                                                        app.active_session_id = Some(next_id.clone());
                                                        app.sub_agent_view = SubAgentView::SubAgentFull(next_id.clone());
                                                        app.snap_session_to_end_if_fresh(&next_id);
                                                    }
                                                    app.reset_global_token_counters_for_session_switch();
                                                }
                                                // Tab without shift does nothing in SubAgentFull
                                            }
                                            SubAgentView::Coordinator => {
                                                // Same ordered, swarm-scoped list as SubAgents/SubAgentFull
                                                // (not every session in the app, and not HashMap order).
                                                if shift_tab {
                                                    let ids = app.sub_agents_ordered();
                                                    if let Some(first) = ids.into_iter().next() {
                                                        app.sub_agent_focus = Some(first.clone());
                                                        app.active_session_id = Some(first.clone());
                                                        app.sub_agent_view = SubAgentView::SubAgentFull(first.clone());
                                                        app.reset_global_token_counters_for_session_switch();
                                                        app.snap_session_to_end_if_fresh(&first);
                                                    }
                                                } else {
                                                    let ids = app.sub_agents_ordered();
                                                    if !ids.is_empty() {
                                                        let current =
                                                            app.sub_agent_focus.as_deref().unwrap_or("");
                                                        let pos =
                                                            ids.iter().position(|id| id == current).unwrap_or(0);
                                                        let next = (pos + 1) % ids.len();
                                                        if let Some(next_id) = ids.get(next).cloned() {
                                                            app.sub_agent_focus = Some(next_id.clone());
                                                            app.active_session_id = Some(next_id.clone());
                                                            app.reset_global_token_counters_for_session_switch();
                                                            app.snap_session_to_end_if_fresh(&next_id);
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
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
                                                let cmd_name = COMMANDS[cmd_idx].0;
                                                if let Some(s) = app.active_session_mut() {
                                                    s.input = format!("/{} ", cmd_name);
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
                                // The order Javiju set: the cursor inside the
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
                                (KeyCode::Up, KeyModifiers::CONTROL) => {
                                    app.scroll_up_by(1);
                                }
                                (KeyCode::Down, KeyModifiers::CONTROL) => {
                                    app.scroll_down_by(1);
                                }
                                (KeyCode::Up, _) => {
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
                                    } else if app.move_revert_picker_selection(-1) {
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
                                    } else if let Some(question) = app
                                        .active_session_mut()
                                        .and_then(|s| s.pending_user_question.as_mut())
                                        // While the answer is being written in
                                        // the composer, arrows move its cursor.
                                        .filter(|q| !q.freeform_active)
                                    {
                                        let total = question.options.len()
                                            + if question.allow_freeform { 1 } else { 0 };
                                        if total > 0 {
                                            let cur = question.selected_option.unwrap_or(0);
                                            question.selected_option =
                                                Some(if cur == 0 { total - 1 } else { cur - 1 });
                                        }
                                    } else if app
                                        .active_session()
                                        .map_or(false, |s| !s.pending_approvals.is_empty())
                                        && app.deny_input.is_none()
                                    {
                                        // Navigate approval options
                                        app.approval_selected = if app.approval_selected == 0 {
                                            2
                                        } else {
                                            app.approval_selected - 1
                                        };
                                    } else {
                                        let held = app.arrow_up_is_held(key.kind);
                                        if app.move_input_cursor_vertical(-1) {
                                            continue;
                                        }
                                        let at_start = app
                                            .active_session()
                                            .map_or(false, |s| s.input_cursor == 0);
                                        let has_draft = app
                                            .active_session()
                                            .map_or(false, |s| !s.input.trim().is_empty());
                                        if at_start && has_draft && held {
                                            app.hint_history_is_held(true);
                                        } else if at_start {
                                            app.history_prev();
                                        }
                                    }
                                }
                                (KeyCode::PageUp, _) => {
                                    if !app.move_help_selection(-10) {
                                        if app.modal.is_some() {
                                            app.scroll_up_by(app.modal_scroll_step().saturating_mul(2));
                                        } else {
                                            app.smooth_page_up();
                                        }
                                    }
                                }
                                (KeyCode::Down, _) => {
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
                                    } else if app.move_revert_picker_selection(1) {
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
                                    } else if let Some(question) = app
                                        .active_session_mut()
                                        .and_then(|s| s.pending_user_question.as_mut())
                                        // While the answer is being written in
                                        // the composer, arrows move its cursor.
                                        .filter(|q| !q.freeform_active)
                                    {
                                        let total = question.options.len()
                                            + if question.allow_freeform { 1 } else { 0 };
                                        if total > 0 {
                                            let cur = question.selected_option.unwrap_or(0);
                                            question.selected_option = Some((cur + 1) % total);
                                        }
                                    } else if app
                                        .active_session()
                                        .map_or(false, |s| !s.pending_approvals.is_empty())
                                        && app.deny_input.is_none()
                                    {
                                        // Navigate approval options
                                        app.approval_selected = (app.approval_selected + 1) % 3;
                                    } else {
                                        let held = app.arrow_down_is_held(key.kind);
                                        if app.move_input_cursor_vertical(1) {
                                            continue;
                                        }
                                        let (at_end, can_advance) = app.active_session().map_or(
                                            (false, false),
                                            |s| {
                                                (
                                                    s.input_cursor == s.input.len(),
                                                    s.input_history_index.is_some(),
                                                )
                                            },
                                        );
                                        if at_end {
                                            if held && can_advance {
                                                app.hint_history_is_held(false);
                                            } else {
                                                app.history_next();
                                            }
                                        }
                                    }
                                }
                                (KeyCode::PageDown, _) => {
                                    if !app.move_help_selection(10) {
                                        if app.modal.is_some() {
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
                            if app.startup_complete {
                                if app.generation_approval_paste(&text)
                                    || app.key_entry_paste(&text)
                                    || app.modal_text_paste(&text)
                                {
                                    continue;
                                }
                                let in_api_key_step = matches!(
                                    app.modal.as_ref(),
                                    Some(AppModal::ProviderPicker(m)) if m.api_key_step.is_some()
                                );
                                if in_api_key_step {
                                    if let Some(AppModal::ProviderPicker(modal)) = app.modal.as_mut() {
                                        if let Some(ref mut step) = modal.api_key_step {
                                            step.input.insert_str(step.cursor, &text);
                                            step.cursor += text.len();
                                        }
                                    }
                                } else if matches!(
                                    app.modal.as_ref(),
                                    Some(AppModal::ProviderCustom(_))
                                ) {
                                    app.provider_custom_paste_text(&text);
                                } else if app.modal.is_none() {
                                    app.paste_into_input_box(&text);
                                }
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
                                    app.handle_click(mouse.column, mouse.row);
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
